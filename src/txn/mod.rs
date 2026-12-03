//! Transaction lifecycle and lock inspection RPCs.
//!
//! Hive serializes transactional metadata changes through explicit
//! transactions. A caller opens one or more transactions with
//! [`Client::open_txns`], attaches locks to a transaction through
//! [`LockRequest::transaction_id`](crate::lock::LockRequest), performs the
//! protected work, and then commits with [`Client::commit_txn`] or aborts with
//! [`Client::abort_txn`]. Both operations release the transaction's acquired
//! locks. [`Client::show_locks`] reads the server lock table, for example to
//! inspect locks associated with one transaction while recovering from an
//! uncertain outcome.
//!
//! Keep a transaction alive with [`Client::heartbeat`] using its transaction
//! ID before `hive.txn.timeout`; the [lock module](crate::lock) documents the
//! renewal and expiry rules shared with transactional locks. The client does
//! not run a background heartbeat task.
//!
//! # Hive versions
//!
//! Hive 2.3 and 3.1.3 implement `open_txns`, `commit_txn`, `abort_txn`, and
//! `show_locks`. The request models follow the Hive 4.0.0 IDL; Hive 4-only
//! fields are optional and are not encoded when unset, so the same request
//! works against all three versions. [`ShowLocksRequest::transaction_id`] is a
//! Hive 4 filter; Hive 3.1.3 ignores the unknown field and returns locks
//! matching the other filters.
//!
//! # Catalog scope
//!
//! Transaction and lock inspection RPCs are cluster-level, not
//! catalog-scoped. Their IDL requests carry raw database, table, and partition
//! names and no catalog field, and Hive's transaction and lock managers store
//! and filter those raw names. [`Client::catalog`] is therefore not offered for
//! these RPCs: a `@catalog#database` filter would name a database Hive never
//! stores in the lock table. Pass the unqualified database name to
//! [`Client::show_locks`].
//!
//! # Retry and uncertain outcomes
//!
//! `show_locks` is read-only, so the client may fail over and retry it after a
//! failure that happened before a complete reply.
//!
//! `open_txns`, `commit_txn`, and `abort_txn` mutate server state and are never
//! retried automatically after request bytes may have reached a server. A
//! post-send disconnect or timeout returns
//! [`UncertainOutcome`](crate::error::UncertainOutcome). Replaying one of these
//! requests is not a harmless probe: reconcile the server state first, and do
//! not wrap them in an automatic replay loop.
//!
//! - `open_txns`: a send-only ledger cannot identify the IDs Hive assigned,
//!   and `get_open_txns_info` does not return `agent_info`. User, hostname, and
//!   start time only narrow candidates, and concurrent calls can share them.
//!   Abort only IDs independently linked to the exact lost request; if that
//!   evidence is absent, do not abort. Ordinary transactions can be left to
//!   `hive.txn.timeout`. For `REPL_CREATED`, use replication mapping
//!   reconciliation: Hive 3.1.3 skips these in ordinary timeout cleanup, and
//!   Hive 4 applies a separate replication timeout.
//! - `open_txns` with a replication replay
//!   ([`OpenTxnRequest::repl_policy`] and
//!   [`OpenTxnRequest::repl_src_txn_ids`]; Hive 4 additionally requires
//!   [`TxnType::REPL_CREATED`]): Hive 3.1.3 and 4.x read the persisted
//!   `REPL_TXN_MAP` before allocating new IDs. Replaying the same source
//!   transaction IDs returns the existing target transaction IDs instead of
//!   opening new transactions, so the replay is idempotent only while that
//!   mapping is retained. A non-empty mapping is returned even when its length
//!   differs from the source list (the server logs a warning), so do not
//!   assume a complete one-to-one replay. A successful replication commit
//!   removes the mapping on Hive 3.1.3 and on Hive 4's `REPL_CREATED` path;
//!   after that, replaying `open_txns` can open new transactions. If the
//!   mapping is missing, reconcile the target transaction, write IDs, and
//!   `repl.last.id` state instead of recreating the mapping or blindly
//!   replaying.
//! - `commit_txn`: Hive 4 keeps the transaction row and treats a plain replay
//!   of an already committed transaction as a no-op while that row exists.
//!   Hive 2.3 and 3.1.3 delete the row on commit, so a replay can return
//!   [`NoSuchTxnException`](crate::error::ServerError::NoSuchTxnException) even
//!   after a successful empty commit. Hive 4's cleaner can remove an old
//!   committed row too. After cleanup, Hive 4's txn-state lookup also checks
//!   `COMPLETED_TXN_COMPONENTS`: if a committed write transaction still has a
//!   completed-components row, the replay can look already committed and
//!   become a no-op; if both rows are gone, it returns `NoSuchTxnException`.
//!   Neither result proves the original commit outcome or identifies a safe
//!   abort, and `repl_last_id_info` is applied before that lookup, so a stale
//!   replay can regress `repl.last.id`. Reconcile application data and
//!   external effects; do not use the exception or callback as proof.
//! - `commit_txn` with a replication policy (`TxnType::REPL_CREATED` on Hive
//!   4): Hive resolves the target through `REPL_TXN_MAP` before the commit or
//!   already-committed check. If the mapping is absent, Hive 3.1.3 returns
//!   without committing and Hive 4 aborts the lookup instead of treating the
//!   source ID as a target. A successful replication commit removes the
//!   mapping, so a later replay is not idempotent. Reconcile the target and
//!   replication state; do not recreate the mapping or blindly replay.
//! - `commit_txn` with
//!   [`repl_last_id_info`](CommitTxnRequest::repl_last_id_info): do not replay
//!   automatically. Hive 4 applies the marker before the mapping lookup and
//!   before the already-committed check, so a stale replay can move a database,
//!   table, or partition `repl.last.id` backwards even when the TXNS row was
//!   cleaned and the commit becomes a no-op. A manual replay requires
//!   continuous coordination of every relevant marker writer across the read,
//!   decision, replay, and verification. If any affected marker exceeds the
//!   requested value, skip the replay; equality does not prove the transaction
//!   outcome. The `repl_policy`/`txn_type` mapping does not protect the marker.
//! - `abort_txn`: an absent lock or
//!   [`NoSuchTxnException`](crate::error::ServerError::NoSuchTxnException)
//!   alone does not distinguish abort from commit, expiry, or a missing
//!   transaction. Reconcile the final state and application effects.
//!
//! Transaction-store listeners and request-level HMS listeners are different
//! delivery paths. The transaction store invokes transactional listeners
//! inside the open/commit/abort path; the HMS request handler invokes its own
//! listeners after that path returns. They can disagree:
//!
//! - A replication `open_txns` mapping hit returns before the transaction
//!   store emits its `OPEN_TXN`, but the request-level listener can still emit
//!   `OPEN_TXN` for the existing IDs. Hive 4 does this for `REPL_CREATED`;
//!   Hive 3.1.3 does it for replication opens generally.
//! - An already-committed commit can skip the transaction-store
//!   `COMMIT_TXN` and still produce a request-level `COMMIT_TXN`.
//! - Hive 4 suppresses both callbacks for a default-type replication
//!   transaction; Hive 3.1.3 has no equivalent suppression on these paths.
//!
//! Neither callback is transaction state. A callback can be missing or
//! duplicated, and its presence does not prove that a new transaction was
//! opened or committed. Reconcile server state and external effects
//! independently.
//!
//! A declared server exception is a complete reply, not an uncertain outcome.
//! Hive declares `NoSuchTxnException` for `commit_txn` and `abort_txn`,
//! `TxnAbortedException` for `commit_txn`, and `TxnOpenException` for
//! [`Client::unlock`]; `MetaException` is declared by the catalog, database,
//! table, partition, statistics, and lock RPCs. All of them map to
//! [`Error::Server`](crate::Error::server_error) with the matching
//! [`ServerError`](crate::error::ServerError) variant. `open_txns` and
//! `show_locks` declare no exceptions in the IDL, so Hive reports an internal
//! failure there as a Thrift application exception rather than a typed
//! declared-exception result.

mod model;

pub use model::{
    AbortTxnRequest, AbortTxnRequestBuilder, CommitTxnKeyValue, CommitTxnKeyValueBuilder,
    CommitTxnRequest, CommitTxnRequestBuilder, OpenTxnRequest, OpenTxnRequestBuilder,
    OpenTxnsResponse, ReplLastIdInfo, ReplLastIdInfoBuilder, ShowLocksRequest,
    ShowLocksRequestBuilder, ShowLocksResponse, ShowLocksResponseElement, TxnType, WriteEventInfo,
    WriteEventInfoBuilder,
};

use crate::client::{Client, RpcSemantics};
use crate::error::{Error, Result};
use crate::lock::{NoSuchTxnException, TxnAbortedException, map_no_such_txn, map_txn_aborted};
use crate::wire::{Reply, thrift_result, thrift_struct};

thrift_struct! {
    /// Arguments of the `open_txns` RPC.
    struct OpenTxnsArgs {
        1: required request: OpenTxnRequest,
    }
}

// Hive declares no exception for `open_txns`. The empty throws list leaves
// an exception-shaped field in unknown fields instead of mislabeling it as a
// typed transaction error.
thrift_result! {
    /// Result of `open_txns`.
    struct OpenTxnsResult {
        success: OpenTxnsResponse,
        throws OpenTxnsError {}
    }
}

thrift_struct! {
    /// Arguments of the `commit_txn` RPC.
    struct CommitTxnArgs {
        1: required request: CommitTxnRequest,
    }
}

thrift_result! {
    /// Result of `commit_txn`.
    struct CommitTxnResult {
        void,
        throws CommitTxnError {
            1: NoSuchTxn(NoSuchTxnException),
            2: TxnAborted(TxnAbortedException),
        }
    }
}

thrift_struct! {
    /// Arguments of the `abort_txn` RPC.
    struct AbortTxnArgs {
        1: required request: AbortTxnRequest,
    }
}

thrift_result! {
    /// Result of `abort_txn`.
    struct AbortTxnResult {
        void,
        throws AbortTxnError {
            1: NoSuchTxn(NoSuchTxnException),
        }
    }
}

thrift_struct! {
    /// Arguments of the `show_locks` RPC.
    struct ShowLocksArgs {
        1: required request: ShowLocksRequest,
    }
}

// Hive declares no exception for `show_locks` either.
thrift_result! {
    /// Result of `show_locks`.
    struct ShowLocksResult {
        success: ShowLocksResponse,
        throws ShowLocksError {}
    }
}

fn map_commit_txn_error(error: CommitTxnError) -> Error {
    match error {
        CommitTxnError::NoSuchTxn(error) => map_no_such_txn(error),
        CommitTxnError::TxnAborted(error) => map_txn_aborted(error),
    }
}

fn map_abort_txn_error(error: AbortTxnError) -> Error {
    match error {
        AbortTxnError::NoSuchTxn(error) => map_no_such_txn(error),
    }
}

impl Client {
    /// Opens one or more transactions.
    ///
    /// Hive allocates the requested number of transaction IDs atomically and
    /// returns them in [`OpenTxnsResponse::txn_ids`]. Each transaction belongs
    /// to the caller: attach locks with
    /// [`LockRequest::transaction_id`](crate::lock::LockRequest), heartbeat it
    /// with [`Client::heartbeat`], and finish it with [`Client::commit_txn`] or
    /// [`Client::abort_txn`].
    ///
    /// `num_txns` must be positive; Hive rejects a non-positive value. The
    /// `repl_policy` and `repl_src_txn_ids` fields are for replication, and
    /// `txn_type` is a Hive 4 field. Leave them unset for ordinary use.
    ///
    /// This RPC is mutating and is never retried after request bytes may have
    /// reached the server. If it returns
    /// [`UncertainOutcome`](crate::error::UncertainOutcome), the server may
    /// have opened transactions whose IDs the caller never received. Retrying
    /// opens additional transactions and emits another `OPEN_TXN` listener
    /// event for each one; it does not recover the lost IDs. A send-only
    /// ledger cannot identify the assigned IDs, and user, hostname, and start
    /// time only narrow candidates. Abort only IDs independently linked to the
    /// exact lost request; otherwise leave ordinary transactions to
    /// `hive.txn.timeout`, and reconcile `REPL_CREATED` through replication
    /// mapping. A replication replay (`repl_policy` plus `repl_src_txn_ids`,
    /// with `TxnType::REPL_CREATED` additionally required on Hive 4) returns
    /// the existing `REPL_TXN_MAP` targets instead of opening new transactions
    /// on Hive 3.1.3 and 4.x while the mapping is retained; the returned list
    /// may be shorter than the requested source list. A successful replication
    /// commit removes the mapping, after which a replay can open new
    /// transactions. On a mapping hit the transaction-store `OPEN_TXN` is
    /// skipped, but a request-level HMS listener can still report the existing
    /// IDs. Reconcile a missing mapping instead of recreating it. See the
    /// [module documentation](self#retry-and-uncertain-outcomes) for the
    /// constraints.
    pub async fn open_txns(&self, request: &OpenTxnRequest) -> Result<OpenTxnsResponse> {
        let args = OpenTxnsArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<OpenTxnsArgs, OpenTxnsResult>("open_txns", &args, RpcSemantics::Mutating)
            .await?;

        match reply {
            Reply::Success(response) => Ok(response),
            // `open_txns` declares no exception in the IDL.
            Reply::Declared(error) => match error {},
        }
    }

    /// Commits an open transaction.
    ///
    /// A successful commit releases every lock acquired by the transaction.
    /// Committing an aborted transaction returns
    /// [`crate::error::ServerError::TxnAbortedException`]; committing an unknown
    /// or expired transaction returns
    /// [`crate::error::ServerError::NoSuchTxnException`].
    ///
    /// Hive 4 treats a replay of an already committed plain transaction as a
    /// successful no-op while its transaction row still exists. Hive 2.3 and
    /// 3.1.3 delete the row on commit, so a replay can return
    /// `NoSuchTxnException` even after the original commit succeeded.
    /// Hive 4's cleaner removes old committed rows too. After cleanup, Hive 4
    /// also checks `COMPLETED_TXN_COMPONENTS`: a retained completed-components
    /// row can make the replay look already committed and become a no-op,
    /// while missing both rows returns `NoSuchTxnException`. Neither result
    /// proves the commit outcome. A commit with a replication policy (and
    /// `REPL_CREATED` on Hive 4) resolves its target through `REPL_TXN_MAP`:
    /// Hive 3.1.3 returns without committing when the mapping is absent, and
    /// Hive 4 aborts that lookup instead of treating the source ID as a
    /// target. A successful replication commit removes the mapping, so a
    /// later replay is not idempotent; reconcile replication state instead of
    /// recreating it. With
    /// [`repl_last_id_info`](CommitTxnRequest::repl_last_id_info), Hive 4
    /// applies the replication marker before the mapping and already-committed
    /// checks, so a stale replay can move `repl.last.id` backwards even when
    /// the transaction row was cleaned and the commit itself becomes a no-op.
    ///
    /// Hive 3.1.3 uses only `transaction_id` and `repl_policy`. The write event,
    /// replication last-ID, key/value, exclusive-write, and transaction type
    /// fields are Hive 4 additions and are omitted when unset.
    ///
    /// This RPC is mutating and is never retried automatically after request
    /// bytes may have reached the server. After an
    /// [`UncertainOutcome`](crate::error::UncertainOutcome), avoid automatic
    /// replay and reconcile application data, locks, and external effects.
    /// An absent lock or `NoSuchTxnException` alone cannot distinguish commit
    /// from abort. Transaction-store and request-level listener callbacks can
    /// be missing or duplicated and can disagree; an already-committed replay
    /// can skip the transaction-store `COMMIT_TXN` while still emitting a
    /// request-level one. Do not use a callback as proof. Reconcile external
    /// side effects independently. A manual replication-marker replay requires
    /// continuous coordination of all marker writers across read, decision,
    /// replay, and verification; if any marker exceeds the requested value,
    /// skip it. Equality does not prove the transaction outcome. See the
    /// [module documentation](self#retry-and-uncertain-outcomes) for the
    /// version and request constraints.
    pub async fn commit_txn(&self, request: &CommitTxnRequest) -> Result<()> {
        let args = CommitTxnArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<CommitTxnArgs, CommitTxnResult>("commit_txn", &args, RpcSemantics::Mutating)
            .await?;

        match reply {
            Reply::Success(()) => Ok(()),
            Reply::Declared(error) => Err(map_commit_txn_error(error)),
        }
    }

    /// Aborts an open transaction and releases its locks.
    ///
    /// Hive treats an abort of an already aborted transaction as a successful
    /// no-op. Aborting a committed or unknown transaction returns
    /// [`crate::error::ServerError::NoSuchTxnException`].
    ///
    /// Hive 3.1.3 uses only `transaction_id` and `repl_policy`. `txn_type` and
    /// `error_code` are Hive 4 additions used by replication and are omitted
    /// when unset.
    ///
    /// This RPC is mutating and is never retried automatically after request
    /// bytes may have reached the server. After an
    /// [`UncertainOutcome`](crate::error::UncertainOutcome), an absent lock or
    /// `NoSuchTxnException` alone does not distinguish abort from commit,
    /// expiry, or a missing transaction. Reconcile the final state and
    /// external effects. Listener callbacks can be missing or duplicated;
    /// reconcile external side effects independently. See the
    /// [module documentation](self#retry-and-uncertain-outcomes) for the
    /// constraints.
    pub async fn abort_txn(&self, request: &AbortTxnRequest) -> Result<()> {
        let args = AbortTxnArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<AbortTxnArgs, AbortTxnResult>("abort_txn", &args, RpcSemantics::Mutating)
            .await?;

        match reply {
            Reply::Success(()) => Ok(()),
            Reply::Declared(error) => Err(map_abort_txn_error(error)),
        }
    }

    /// Lists locks known to the server.
    ///
    /// `db_name`, `table_name`, and `partition_name` are exact filters; an
    /// unset filter does not restrict the result. Set one or more to avoid
    /// reading locks owned by unrelated work. `transaction_id` filters only on
    /// Hive 4; Hive 2.3 and 3.1.3 ignore that unknown field and return the locks
    /// matching the other filters. On Hive 2.3.7 and 3.1.3, an empty-string
    /// database, table, or partition filter is also skipped; Hive 4 passes it
    /// to the database. Omission gives no restriction.
    /// `is_extended` is not a filter: Hive 2.3.7, 3.1.3, and 4.0.0 ignore it
    /// and already populate the extended response fields.
    ///
    /// This RPC is read-only, so automatic failover and retry are safe. The
    /// request is not catalog-scoped: pass the raw database name, not a
    /// `@catalog#database` value.
    pub async fn show_locks(&self, request: &ShowLocksRequest) -> Result<ShowLocksResponse> {
        let args = ShowLocksArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<ShowLocksArgs, ShowLocksResult>("show_locks", &args, RpcSemantics::ReadOnly)
            .await?;

        match reply {
            Reply::Success(response) => Ok(response),
            // `show_locks` declares no exception in the IDL.
            Reply::Declared(error) => match error {},
        }
    }
}

#[cfg(test)]
mod tests;
