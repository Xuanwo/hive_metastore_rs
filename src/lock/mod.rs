//! Lock and transaction-heartbeat RPCs.
//!
//! Hive serializes conflicting metadata changes through its lock table. A
//! client asks for one or more [`LockComponent`]s with [`Client::lock`]. The
//! server returns [`LockState::ACQUIRED`] when the lock is ready or
//! [`LockState::WAITING`] when another client holds a conflicting lock.
//!
//! A waiting lock does not advance by itself: poll [`Client::check_lock`]
//! until it becomes [`LockState::ACQUIRED`] or [`LockState::ABORT`]. Hive 4
//! zero-wait requests can instead return [`LockState::NOT_ACQUIRED`]; in that
//! case the server removes the queued lock, so there is nothing to poll.
//!
//! The client rejects a [`LockLevel::TABLE`] component without a table name
//! and a [`LockLevel::PARTITION`] component without both table and partition
//! names before opening a connection. Hive derives the actual scope from the
//! level plus the supplied names, so an incomplete component could otherwise
//! lock a wider object or fail only after consuming a connection.
//!
//! # Standalone locks
//!
//! A lock without `transaction_id` is standalone. Call [`Client::unlock`] when
//! the protected work is finished. Unlock is idempotent in Hive 3.1.3 and
//! 4.0.0: repeating it for an already released standalone lock succeeds. A
//! server may instead return [`crate::error::ServerError::NoSuchLockException`]
//! as declared by the IDL; treat that as already released.
//!
//! # Transactional locks
//!
//! A request with `transaction_id` attaches its locks to that open
//! transaction. Hive's transaction timeout, not the standalone lock reaper,
//! governs these locks. Keep the transaction alive with
//! [`Client::heartbeat`] using the transaction ID before `hive.txn.timeout`;
//! include the lock ID as well while the lock is still tracked. Polling a
//! waiting transactional lock with [`Client::check_lock`] also heartbeats its
//! transaction, but do not rely on polling as the renewal mechanism.
//!
//! To finish transactional work, commit or abort the transaction with
//! [`Client::commit_txn`](crate::Client::commit_txn) or
//! [`Client::abort_txn`](crate::Client::abort_txn); both release its acquired
//! locks. Do not call [`Client::unlock`] on an acquired
//! transactional lock while the transaction is open: Hive permits unlock only
//! to withdraw a [`LockState::WAITING`] transactional lock and returns
//! [`crate::error::ServerError::TxnOpenException`] for an acquired one. After
//! commit or abort the lock is already gone, so no separate unlock is needed.
//!
//! If a heartbeat or check reports
//! [`crate::error::ServerError::TxnAbortedException`] or
//! [`crate::error::ServerError::NoSuchTxnException`], the transaction is no
//! longer usable. Abort or restart it and acquire the lock again. The
//! [`crate::txn`] module documents transaction opening, commit, abort, and
//! their uncertain-outcome recovery.
//!
//! # Heartbeat renewal
//!
//! Locks and transactions expire when Hive's configured transaction timeout
//! (`hive.txn.timeout`, 300 seconds by default) elapses without a heartbeat.
//! The timeout applies while a lock is still [`LockState::WAITING`] and after
//! it is [`LockState::ACQUIRED`]. The caller owns renewal; this client does not
//! run a background heartbeat task.
//!
//! Schedule heartbeats comfortably below the server timeout, for example one
//! third of `hive.txn.timeout`. Heartbeat a standalone lock by lock ID; for a
//! transactional lock, heartbeat the transaction ID (and the lock ID while it
//! is tracked). Do not wait until the deadline to send the first heartbeat:
//! the server measures expiry from the last heartbeat it actually received.
//!
//! If a heartbeat fails with
//! [`crate::error::ServerError::NoSuchLockException`], the lock has already
//! expired or been released. The caller must not commit work that depended on
//! that lock; abort or restart the transaction and acquire the lock again.
//!
//! # Zero-wait requests
//!
//! Hive 4 can avoid queueing with `zero_wait_read_enabled` (for a
//! [`LockType::SHARED_READ`] component with a valid transaction) or
//! `exclusive_ctas` (with a valid transaction). When such a request is
//! blocked, Hive deletes the pending lock row and returns
//! [`LockState::NOT_ACQUIRED`] with `errorMessage`. No lock is queued and the
//! returned lock ID must not be passed to [`Client::check_lock`]; retry
//! [`Client::lock`] later or stop. Older servers produce this state only for
//! lock requests made with `lockNoWait`.
//!
//! # Retry and uncertain outcomes
//!
//! These RPCs mutate server state and are never retried automatically after
//! request bytes may have reached a server. A post-send disconnect or timeout
//! returns [`UncertainOutcome`](crate::error::UncertainOutcome):
//!
//! - `lock`: the server may have created a lock whose ID the caller never
//!   received. Do not blindly retry; that can create a second lock. Prefer
//!   attaching the request to a transaction so the transaction can be aborted,
//!   and inspect locks owned by the caller's user and hostname before deciding
//!   how to recover. An orphaned lock otherwise remains until HMS expires it.
//! - `check_lock`: the reply may have been lost after the server moved a
//!   waiting lock to acquired. Calling `check_lock` again with the same lock
//!   ID reports the current state, so a caller-directed retry is safe.
//! - `heartbeat`: the server may or may not have renewed the lock or
//!   transaction. Retrying is safe, but a caller must not assume the lease is
//!   alive merely because a previous heartbeat was attempted.
//! - `unlock`: the lock may already be released. Retrying is safe; a repeated
//!   unlock succeeds on Hive 3.1.3/4.0.0, and a `NoSuchLockException` from
//!   another server means the release already took effect.
//!
//! Transactional work is opened with
//! [`Client::open_txns`](crate::Client::open_txns) and finished with
//! [`Client::commit_txn`](crate::Client::commit_txn) or
//! [`Client::abort_txn`](crate::Client::abort_txn). The [`crate::txn`] module
//! documents their `UncertainOutcome` recovery semantics.
//!
//! A declared server exception is a complete reply, not an uncertain outcome.
//! For example, a `NoSuchLockException` from `unlock` is definitive.

mod model;

pub use model::{
    CheckLockRequest, CheckLockRequestBuilder, DataOperationType, HeartbeatRequest,
    HeartbeatRequestBuilder, LockComponent, LockComponentBuilder, LockLevel, LockRequest,
    LockRequestBuilder, LockResponse, LockState, LockType, UnlockRequest,
};

use crate::client::{Client, RpcSemantics};
use crate::error::{ConfigError, Error, Result, ServerError};
use crate::wire::{Reply, thrift_result, thrift_struct};

thrift_struct! {
    /// Arguments of the `lock` RPC.
    struct LockArgs {
        1: required request: LockRequest,
    }
}

thrift_struct! {
    /// Arguments of the `check_lock` RPC.
    struct CheckLockArgs {
        1: required request: CheckLockRequest,
    }
}

thrift_struct! {
    /// Arguments of the `unlock` RPC.
    struct UnlockArgs {
        1: required request: UnlockRequest,
    }
}

thrift_struct! {
    /// Arguments of the `heartbeat` RPC.
    struct HeartbeatArgs {
        1: required request: HeartbeatRequest,
    }
}

// Exception `message` fields use Thrift default requiredness in the IDL.
// They are optional on the wire in practice, so decode them as `Option` and
// map an absent message to an empty typed server error.
thrift_struct! {
    /// `NoSuchTxnException` from `hive_metastore.thrift`.
    pub(crate) struct NoSuchTxnException {
        1: optional message: String,
    }
}

thrift_struct! {
    /// `TxnAbortedException` from `hive_metastore.thrift`.
    pub(crate) struct TxnAbortedException {
        1: optional message: String,
    }
}

thrift_struct! {
    /// `NoSuchLockException` from `hive_metastore.thrift`.
    struct NoSuchLockException {
        1: optional message: String,
    }
}

thrift_struct! {
    /// `TxnOpenException` from `hive_metastore.thrift`.
    struct TxnOpenException {
        1: optional message: String,
    }
}

thrift_result! {
    /// Result of `lock`.
    struct LockResult {
        success: LockResponse,
        throws LockError {
            1: NoSuchTxn(NoSuchTxnException),
            2: TxnAborted(TxnAbortedException),
        }
    }
}

thrift_result! {
    /// Result of `check_lock`.
    struct CheckLockResult {
        success: LockResponse,
        throws CheckLockError {
            1: NoSuchTxn(NoSuchTxnException),
            2: TxnAborted(TxnAbortedException),
            3: NoSuchLock(NoSuchLockException),
        }
    }
}

thrift_result! {
    /// Result of `unlock`.
    struct UnlockResult {
        void,
        throws UnlockError {
            1: NoSuchLock(NoSuchLockException),
            2: TxnOpen(TxnOpenException),
        }
    }
}

thrift_result! {
    /// Result of `heartbeat`.
    struct HeartbeatResult {
        void,
        throws HeartbeatError {
            1: NoSuchLock(NoSuchLockException),
            2: NoSuchTxn(NoSuchTxnException),
            3: TxnAborted(TxnAbortedException),
        }
    }
}

// The exception `message` fields have Thrift default requiredness. A peer may
// omit the message while still declaring the exception; preserve the typed
// error with an empty message instead of turning it into a protocol error.
pub(crate) fn map_no_such_txn(error: NoSuchTxnException) -> Error {
    Error::from(ServerError::NoSuchTxnException {
        message: error.message.unwrap_or_default(),
    })
}

pub(crate) fn map_txn_aborted(error: TxnAbortedException) -> Error {
    Error::from(ServerError::TxnAbortedException {
        message: error.message.unwrap_or_default(),
    })
}

fn map_lock_error(error: LockError) -> Error {
    match error {
        LockError::NoSuchTxn(error) => map_no_such_txn(error),
        LockError::TxnAborted(error) => map_txn_aborted(error),
    }
}

fn map_check_lock_error(error: CheckLockError) -> Error {
    match error {
        CheckLockError::NoSuchTxn(error) => map_no_such_txn(error),
        CheckLockError::TxnAborted(error) => map_txn_aborted(error),
        CheckLockError::NoSuchLock(error) => Error::from(ServerError::NoSuchLockException {
            message: error.message.unwrap_or_default(),
        }),
    }
}

fn map_unlock_error(error: UnlockError) -> Error {
    match error {
        UnlockError::NoSuchLock(error) => Error::from(ServerError::NoSuchLockException {
            message: error.message.unwrap_or_default(),
        }),
        UnlockError::TxnOpen(error) => Error::from(ServerError::TxnOpenException {
            message: error.message.unwrap_or_default(),
        }),
    }
}

fn map_heartbeat_error(error: HeartbeatError) -> Error {
    match error {
        HeartbeatError::NoSuchLock(error) => Error::from(ServerError::NoSuchLockException {
            message: error.message.unwrap_or_default(),
        }),
        HeartbeatError::NoSuchTxn(error) => map_no_such_txn(error),
        HeartbeatError::TxnAborted(error) => map_txn_aborted(error),
    }
}

/// Rejects components whose required object names would let Hive widen the
/// lock scope or send a request the server cannot validate consistently.
fn validate_lock_request(request: &LockRequest) -> Result<(), Error> {
    for (index, component) in request.components.iter().enumerate() {
        let missing = match component.level {
            LockLevel::TABLE if component.table_name.as_deref().is_none_or(str::is_empty) => {
                Some("table_name")
            }
            LockLevel::PARTITION if component.table_name.as_deref().is_none_or(str::is_empty) => {
                Some("table_name")
            }
            LockLevel::PARTITION
                if component
                    .partition_name
                    .as_deref()
                    .is_none_or(str::is_empty) =>
            {
                Some("partition_name")
            }
            _ => None,
        };
        if let Some(field) = missing {
            return Err(Error::from(ConfigError::InvalidLockRequest {
                reason: format!(
                    "lock component {index} at level {:?} requires a non-empty {field}",
                    component.level
                ),
            }));
        }
    }
    Ok(())
}

impl Client {
    /// Acquires a lock for the requested components.
    ///
    /// A return value of [`LockState::ACQUIRED`] means the caller owns the
    /// lock. [`LockState::WAITING`] means the request is queued; poll
    /// [`Client::check_lock`] with the returned lock ID until the state changes.
    /// [`LockState::ABORT`] means Hive aborted the queued request.
    /// [`LockState::NOT_ACQUIRED`] means a Hive 4 zero-wait request was
    /// rejected; Hive removed the queued lock, so do not call `check_lock` for
    /// that ID. Retry the request later or stop.
    ///
    /// A [`LockLevel::TABLE`] component must carry a table name and a
    /// [`LockLevel::PARTITION`] component must carry both table and partition
    /// names. An incomplete component is rejected with
    /// [`crate::error::ConfigError::InvalidLockRequest`] before any connection
    /// is opened, so the caller cannot accidentally widen the lock scope.
    ///
    /// The caller must renew a waiting or acquired lock before the server
    /// timeout; see the [module documentation](self#heartbeat-renewal). When
    /// `transaction_id` is set, the lock belongs to that transaction: heartbeat
    /// the transaction, and commit or abort it to release acquired locks rather
    /// than calling `unlock` while it is open.
    ///
    /// This RPC is mutating and is never retried after request bytes may have
    /// reached the server. A timeout or disconnect after that point returns
    /// [`UncertainOutcome`](crate::error::UncertainOutcome), because the server may have created the
    /// lock even though the caller never saw its ID.
    pub async fn lock(&self, request: &LockRequest) -> Result<LockResponse> {
        validate_lock_request(request)?;
        let args = LockArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<LockArgs, LockResult>("lock", &args, RpcSemantics::Mutating)
            .await?;

        match reply {
            Reply::Success(response) => Ok(response),
            Reply::Declared(error) => Err(map_lock_error(error)),
        }
    }

    /// Polls a lock previously returned by [`Client::lock`].
    ///
    /// Call this after a `Waiting` result. The server may move the lock to
    /// acquired, keep it waiting, or report that it was aborted. Do not call
    /// this after [`LockState::NOT_ACQUIRED`]: a zero-wait request removed the
    /// queued lock, so the returned ID no longer identifies anything to check.
    ///
    /// This RPC changes the lock state when a waiting lock becomes available,
    /// so it is treated as mutating and is not retried automatically after a
    /// send. A caller-directed retry with the same lock ID is safe and reports
    /// the current state.
    pub async fn check_lock(&self, request: &CheckLockRequest) -> Result<LockResponse> {
        let args = CheckLockArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<CheckLockArgs, CheckLockResult>("check_lock", &args, RpcSemantics::Mutating)
            .await?;

        match reply {
            Reply::Success(response) => Ok(response),
            Reply::Declared(error) => Err(map_check_lock_error(error)),
        }
    }

    /// Releases a standalone lock or withdraws a waiting transactional lock.
    ///
    /// For a standalone lock, call this when the protected work is complete.
    /// Hive 3.1.3 and 4.0.0 make this operation idempotent: repeating it for an
    /// already released lock succeeds. A server may instead return
    /// [`crate::error::ServerError::NoSuchLockException`] as declared by the
    /// IDL; treat that as already released.
    ///
    /// For a lock associated with an open transaction, Hive only allows
    /// `unlock` to withdraw a [`LockState::WAITING`] lock. An acquired lock
    /// returns [`crate::error::ServerError::TxnOpenException`]; commit or abort
    /// the transaction instead. Both operations release its acquired locks,
    /// after which no separate unlock is needed.
    ///
    /// This RPC is mutating and is never retried automatically after a send.
    /// If it returns [`UncertainOutcome`](crate::error::UncertainOutcome), the release may already have
    /// taken effect. Retrying is safe: the repeated unlock succeeds on Hive
    /// 3.1.3/4.0.0, and a `NoSuchLockException` from another server is
    /// definitive evidence that the lock is gone.
    pub async fn unlock(&self, request: &UnlockRequest) -> Result<()> {
        let args = UnlockArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<UnlockArgs, UnlockResult>("unlock", &args, RpcSemantics::Mutating)
            .await?;

        match reply {
            Reply::Success(()) => Ok(()),
            Reply::Declared(error) => Err(map_unlock_error(error)),
        }
    }

    /// Renews a lock, a transaction, or both.
    ///
    /// The caller is responsible for scheduling heartbeats before the Hive
    /// transaction timeout; see the [module documentation](self#heartbeat-renewal).
    /// A standalone lock is renewed by lock ID. A lock associated with a
    /// transaction is governed by the transaction timeout, so heartbeat the
    /// transaction ID (and the lock ID while it is still tracked). Polling with
    /// [`Client::check_lock`] also heartbeats a transactional lock's
    /// transaction, but is not a substitute for a renewal schedule.
    ///
    /// A heartbeat that is not sent, or whose reply is lost, does not extend
    /// the lease from the caller's point of view. If it returns
    /// [`crate::error::ServerError::NoSuchLockException`], the lock has already
    /// expired or been released. `TxnAbortedException` or
    /// `NoSuchTxnException` means the transaction is unusable.
    ///
    /// This RPC is mutating and is never retried automatically after a send.
    /// If it returns [`UncertainOutcome`](crate::error::UncertainOutcome), retrying is safe, but the
    /// caller must treat the lock as potentially lost until a later heartbeat
    /// or [`Client::check_lock`] confirms it.
    pub async fn heartbeat(&self, request: &HeartbeatRequest) -> Result<()> {
        let args = HeartbeatArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<HeartbeatArgs, HeartbeatResult>("heartbeat", &args, RpcSemantics::Mutating)
            .await?;

        match reply {
            Reply::Success(()) => Ok(()),
            Reply::Declared(error) => Err(map_heartbeat_error(error)),
        }
    }
}

#[cfg(test)]
mod tests;
