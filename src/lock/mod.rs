//! Lock and transaction-heartbeat RPCs.
//!
//! Hive serializes conflicting metadata changes through its lock table. A
//! client asks for one or more [`LockComponent`]s with [`Client::lock`]. The
//! server returns [`LockState::ACQUIRED`] when the lock is ready, or
//! [`LockState::WAITING`] when another client holds a conflicting lock. A
//! waiting lock does not advance by itself: the caller must poll
//! [`Client::check_lock`] until it becomes [`LockState::ACQUIRED`] or
//! [`LockState::ABORT`].
//!
//! # Heartbeat renewal
//!
//! Locks and transactions expire when Hive's configured transaction timeout
//! (`hive.txn.timeout`, 300 seconds by default) elapses without a heartbeat.
//! The timeout applies while a lock is still [`LockState::WAITING`] and after
//! it is [`LockState::ACQUIRED`]. The caller owns renewal; this client does not
//! run a background heartbeat task.
//!
//! For every waiting or acquired lock, call [`Client::heartbeat`] at an
//! interval comfortably below the server timeout, for example one third of
//! `hive.txn.timeout`, and include the lock ID. If the lock belongs to a
//! transaction, also include the transaction ID so the transaction is renewed
//! in the same request. Do not wait until the deadline to send the first
//! heartbeat: the server measures expiry from the last heartbeat it actually
//! received.
//!
//! If a heartbeat fails with [`Error::Server`] containing
//! [`crate::error::ServerError::NoSuchLockException`], the lock has already
//! expired or been aborted. The caller must not commit work that depended on
//! that lock; abort or restart the transaction and acquire the lock again.
//! [`Error::Server`] with `TxnAbortedException` or `NoSuchTxnException` means
//! the transaction is no longer usable in the same way.
//!
//! Explicitly call [`Client::unlock`] when the protected work is finished.
//! Releasing a lock through expiry leaves the transaction unusable and makes
//! other writers wait for the timeout.
//!
//! # Retry and uncertain outcomes
//!
//! These RPCs mutate server state and are never retried automatically after
//! request bytes may have reached a server. A post-send disconnect or timeout
//! returns [`Error::UncertainOutcome`]:
//!
//! - `lock`: the server may have created a lock whose ID the caller never
//!   received. Do not blindly retry; that can create a second lock. Prefer
//!   attaching the request to a transaction so the transaction can be aborted,
//!   and inspect locks owned by the caller's user and hostname before deciding
//!   how to recover. An orphaned lock otherwise remains until HMS expires it.
//! - `check_lock`: the reply may have been lost after the server moved a
//!   waiting lock to acquired. Calling `check_lock` again with the same lock
//!   ID reports the current state, so a caller-directed retry is safe.
//! - `heartbeat`: the server may or may not have renewed the lock. Retrying is
//!   safe, but a caller must not assume the lock is alive merely because a
//!   previous heartbeat was attempted.
//! - `unlock`: the lock may already be released. Retrying is safe; a
//!   subsequent `NoSuchLockException` means the release already took effect.
//!
//! A declared server exception is a complete reply, not an uncertain outcome.
//! For example, a `NoSuchLockException` from `unlock` is definitive.

#![allow(dead_code)]

mod model;

pub use model::{
    CheckLockRequest, CheckLockRequestBuilder, DataOperationType, HeartbeatRequest,
    HeartbeatRequestBuilder, LockComponent, LockComponentBuilder, LockLevel, LockRequest,
    LockRequestBuilder, LockResponse, LockState, LockType, UnlockRequest,
};

use crate::client::{Client, RpcSemantics};
use crate::error::{Error, Result, ServerError};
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

thrift_struct! {
    /// `NoSuchTxnException` from `hive_metastore.thrift`.
    struct NoSuchTxnException {
        1: required message: String,
    }
}

thrift_struct! {
    /// `TxnAbortedException` from `hive_metastore.thrift`.
    struct TxnAbortedException {
        1: required message: String,
    }
}

thrift_struct! {
    /// `NoSuchLockException` from `hive_metastore.thrift`.
    struct NoSuchLockException {
        1: required message: String,
    }
}

thrift_struct! {
    /// `TxnOpenException` from `hive_metastore.thrift`.
    struct TxnOpenException {
        1: required message: String,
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

impl Client {
    /// Acquires a lock for the requested components.
    ///
    /// A return value of [`LockState::ACQUIRED`] means the caller owns the
    /// lock. [`LockState::WAITING`] means the request is queued; poll
    /// [`Client::check_lock`] with the returned lock ID until the state changes.
    /// [`LockState::ABORT`] means Hive aborted the queued request.
    ///
    /// The caller must heartbeat a waiting or acquired lock before the server
    /// timeout; see the [module documentation](self#heartbeat-renewal).
    ///
    /// This RPC is mutating and is never retried after request bytes may have
    /// reached the server. A timeout or disconnect after that point returns
    /// [`Error::UncertainOutcome`], because the server may have created the
    /// lock even though the caller never saw its ID.
    pub async fn lock(&self, request: &LockRequest) -> Result<LockResponse> {
        let args = LockArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        let reply = self
            .execute::<LockArgs, LockResult>("lock", &args, RpcSemantics::Mutating)
            .await?;

        match reply {
            Reply::Success(response) => Ok(response),
            Reply::Declared(LockError::NoSuchTxn(error)) => {
                Err(Error::Server(ServerError::NoSuchTxnException {
                    message: error.message,
                }))
            }
            Reply::Declared(LockError::TxnAborted(error)) => {
                Err(Error::Server(ServerError::TxnAbortedException {
                    message: error.message,
                }))
            }
        }
    }

    /// Polls a lock previously returned by [`Client::lock`].
    ///
    /// Call this after a `Waiting` result. The server may move the lock to
    /// acquired, keep it waiting, or report that it was aborted.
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
            Reply::Declared(CheckLockError::NoSuchTxn(error)) => {
                Err(Error::Server(ServerError::NoSuchTxnException {
                    message: error.message,
                }))
            }
            Reply::Declared(CheckLockError::TxnAborted(error)) => {
                Err(Error::Server(ServerError::TxnAbortedException {
                    message: error.message,
                }))
            }
            Reply::Declared(CheckLockError::NoSuchLock(error)) => {
                Err(Error::Server(ServerError::NoSuchLockException {
                    message: error.message,
                }))
            }
        }
    }

    /// Releases a lock.
    ///
    /// Call this when the protected metadata work is complete. Releasing a
    /// transaction's last lock is not the same as committing the transaction.
    ///
    /// This RPC is mutating and is never retried automatically after a send.
    /// If it returns [`Error::UncertainOutcome`], the lock may already be
    /// released; retrying is safe, and a subsequent
    /// `NoSuchLockException` means the release already took effect.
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
            Reply::Declared(UnlockError::NoSuchLock(error)) => {
                Err(Error::Server(ServerError::NoSuchLockException {
                    message: error.message,
                }))
            }
            Reply::Declared(UnlockError::TxnOpen(error)) => {
                Err(Error::Server(ServerError::TxnOpenException {
                    message: error.message,
                }))
            }
        }
    }

    /// Renews a lock, a transaction, or both.
    ///
    /// The caller is responsible for scheduling heartbeats before the Hive
    /// transaction timeout; see the [module documentation](self#heartbeat-renewal).
    /// A heartbeat that is not sent, or whose reply is lost, does not extend
    /// the lease from the caller's point of view.
    ///
    /// This RPC is mutating and is never retried automatically after a send.
    /// If it returns [`Error::UncertainOutcome`], retrying is safe, but the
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
            Reply::Declared(HeartbeatError::NoSuchLock(error)) => {
                Err(Error::Server(ServerError::NoSuchLockException {
                    message: error.message,
                }))
            }
            Reply::Declared(HeartbeatError::NoSuchTxn(error)) => {
                Err(Error::Server(ServerError::NoSuchTxnException {
                    message: error.message,
                }))
            }
            Reply::Declared(HeartbeatError::TxnAborted(error)) => {
                Err(Error::Server(ServerError::TxnAbortedException {
                    message: error.message,
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests;
