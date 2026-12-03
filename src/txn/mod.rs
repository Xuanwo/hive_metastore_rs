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
//! - `open_txns`: the server may have allocated transaction IDs whose reply
//!   was lost. Replaying opens additional transactions, consumes the
//!   open-transaction budget, and emits another `OPEN_TXN` listener event for
//!   every new transaction. It does not recover the lost IDs.
//!   `get_open_txns_info` exposes user, hostname, and start time, but those
//!   fields are not unique: concurrent `open_txns` calls can have the same
//!   values. Use a unique
//!   `agent_info` per request or an application-side ledger to correlate a
//!   lost call, and abort only transaction IDs positively identified as
//!   allocated by that request. Do not abort every ID matching user, host, and
//!   time, because that can abort another caller's transaction. If attribution
//!   cannot be established, leave the extra transactions to
//!   `hive.txn.timeout`; they hold no locks. Never reuse an ID that was not
//!   returned.
//! - `commit_txn` without replication fields: the final transaction state is
//!   authoritative. Hive 4 keeps the transaction row and treats a replay as a
//!   no-op success when the transaction is already committed. Hive 2.3 and
//!   3.1.3 delete the transaction row on commit, so a replay can return
//!   [`NoSuchTxnException`](crate::error::ServerError::NoSuchTxnException)
//!   even when the original commit succeeded. This is especially
//!   visible for an empty transaction that wrote no completed components. Avoid
//!   automatic replay; reconcile the application data and the released locks
//!   ([`Client::show_locks`]) before deciding whether to replay or start new
//!   work.
//! - `commit_txn` with
//!   [`repl_last_id_info`](CommitTxnRequest::repl_last_id_info): Hive 4 applies
//!   the replication marker before checking whether the transaction is already
//!   committed. Replaying a stale request can move a database, table, or
//!   partition `repl.last.id` backwards even though the transaction commit is
//!   otherwise a no-op. Reading the marker alone cannot protect the replay: a
//!   concurrent writer can advance it after the read and before the replayed
//!   commit writes the old value. Replay a replication commit only when every
//!   writer of that marker is serialized, and reconcile and verify the marker
//!   under that same serialization; otherwise do not replay. The
//!   `repl_policy`/`txn_type` replication mapping makes the transaction commit
//!   itself idempotent, but it does not protect `repl_last_id_info`.
//! - `abort_txn`: the final transaction state is authoritative. Hive retains
//!   an aborted transaction row until its cleaner removes it and treats a
//!   replay while it is retained as success. A
//!   [`NoSuchTxnException`](crate::error::ServerError::NoSuchTxnException)
//!   after an uncertain abort means the transaction was committed, expired and
//!   was cleaned, or never existed, so reconcile before acting on the result.
//!
//! Listener delivery is separate from the final state. `ABORT_TXN` on Hive
//! 3.1.3/4 and `COMMIT_TXN` on Hive 4 may be delivered more than once across
//! attempts. Consumers must key callbacks by transaction ID and make the
//! handler idempotent. Duplicate callbacks are safe only when repeated
//! handling does not repeat non-idempotent external effects; the final
//! transaction state and application data decide whether the transaction
//! committed or aborted, not the callback count.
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
    /// event for each one; it does not recover the lost IDs. See the
    /// [module documentation](self#retry-and-uncertain-outcomes) for
    /// reconciliation options. User, hostname, and start time from
    /// `get_open_txns_info` can match several concurrent calls; abort only IDs
    /// positively attributed to the lost request, or allow timeout.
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
    /// successful no-op. Hive 2.3 and 3.1.3 delete the transaction row on
    /// commit, so a replay can return `NoSuchTxnException` even after the
    /// original commit succeeded. With
    /// [`repl_last_id_info`](CommitTxnRequest::repl_last_id_info), Hive 4
    /// applies the replication marker before its already-committed check, so a
    /// stale replay can move `repl.last.id` backwards.
    ///
    /// Hive 3.1.3 uses only `transaction_id` and `repl_policy`. The write event,
    /// replication last-ID, key/value, exclusive-write, and transaction type
    /// fields are Hive 4 additions and are omitted when unset.
    ///
    /// This RPC is mutating and is never retried automatically after request
    /// bytes may have reached the server. After an
    /// [`UncertainOutcome`](crate::error::UncertainOutcome), the final
    /// transaction state is authoritative. Avoid automatic replay and
    /// reconcile the application data, released locks, and any replication
    /// marker first. Listener callbacks are separate and at-least-once:
    /// `COMMIT_TXN` on Hive 4 may be observed more than once across attempts,
    /// so make consumers idempotent. A replication marker read alone cannot
    /// protect a replay from a concurrent writer; serialize all writers or do
    /// not replay. See the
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
    /// [`UncertainOutcome`](crate::error::UncertainOutcome), the final
    /// transaction state is authoritative. Replaying while it is still open
    /// aborts it and can emit `ABORT_TXN` on Hive 3.1.3/4; callbacks are
    /// at-least-once and must be idempotent. See the
    /// [module documentation](self#retry-and-uncertain-outcomes) for what a
    /// `NoSuchTxnException` means after an uncertain abort.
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
    /// database, table, or partition filter is also ignored; Hive 4 applies it
    /// as a literal filter. Leave a filter unset to mean no restriction.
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
