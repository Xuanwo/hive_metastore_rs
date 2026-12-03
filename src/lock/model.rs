//! Models for the Hive Metastore lock and transaction-heartbeat RPCs.
//!
//! The wire definitions come from `hive_metastore.thrift`:
//!
//! - `LockComponent`, `LockRequest`, `LockResponse`, `CheckLockRequest`,
//!   `UnlockRequest`, and `HeartbeatRequest`;
//! - `LockState`, `LockType`, `LockLevel`, and `DataOperationType`.
//!
//! Hive 3.1.3 names field 7 of `LockComponent` `isTransactional`, while Hive
//! 2.3 calls the same field `isAcid`. This model uses the Hive 3/4 name.
//!
//! Hive 4 adds optional `LockResponse.errorMessage` and optional
//! `LockRequest` fields 6 through 8. They are represented here as `Option`
//! fields and are simply absent on the wire when unset, which keeps a request
//! valid for Hive 2.3 and 3.x.
//!
//! All models expose their fields for in-place read/modify/write use. Unknown
//! fields and unknown enum values survive a decode/encode cycle privately, so
//! a value received from a newer server can be sent back without losing data
//! this client does not model yet.
//!
//! With the `serde` feature, these types implement `Serialize` and
//! `Deserialize`. The representation covers modelled fields and enum values
//! only: retained unknown struct fields are skipped. Unknown enum values stay
//! visible as the generated `Unknown(i32)` variant.

use crate::wire::{thrift_enum, thrift_struct};

thrift_enum! {
    /// The state of a lock returned by `lock` or `check_lock`.
    #[cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize))]
    #[non_exhaustive]
    #[derive(Default)]
    pub enum LockState {
        /// The requester owns the lock.
        #[default]
        ACQUIRED = 1,
        /// The lock is queued behind another requester. Poll `check_lock`.
        ///
        /// A Hive 4 zero-wait request does not queue; it returns
        /// [`LockState::NOT_ACQUIRED`] instead.
        WAITING = 2,
        /// The lock was aborted, usually because its heartbeat expired.
        ABORT = 3,
        /// The lock was not available and was not queued.
        ///
        /// Hive 4 returns this for a blocked `zero_wait_read_enabled` request
        /// (a [`LockType::SHARED_READ`] component with a valid transaction) or
        /// a blocked `exclusive_ctas` request. The server deletes the pending
        /// lock row, so no lock exists to pass to `check_lock`; retry `lock`
        /// later or stop. Older servers produce this state only for lock
        /// requests made with `lockNoWait`.
        NOT_ACQUIRED = 4,
    }
}

thrift_enum! {
    /// The access mode requested by a [`LockComponent`].
    #[cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize))]
    #[non_exhaustive]
    #[derive(Default)]
    pub enum LockType {
        /// A read lock that may coexist with other shared read locks.
        #[default]
        SHARED_READ = 1,
        /// A write lock that may coexist with shared read locks.
        SHARED_WRITE = 2,
        /// An exclusive lock that conflicts with every other lock type.
        EXCLUSIVE = 3,
        /// Hive 4 `EXCL_WRITE`, an exclusive write lock.
        ///
        /// Hive 2.3 and 3.x do not define this value; callers that need those
        /// versions must not select it.
        EXCL_WRITE = 4,
    }
}

thrift_enum! {
    /// The object level a lock protects.
    #[cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize))]
    #[non_exhaustive]
    #[derive(Default)]
    pub enum LockLevel {
        /// A whole database (`DB` in the IDL).
        #[default]
        DB = 1,
        /// A table, identified together with the database name.
        TABLE = 2,
        /// A partition, identified together with the database and table names.
        PARTITION = 3,
    }
}

thrift_enum! {
    /// The operation a transaction intends to perform under a lock.
    ///
    /// The server uses this to decide whether a shared lock is sufficient.
    #[cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize))]
    #[non_exhaustive]
    #[derive(Default)]
    pub enum DataOperationType {
        /// A read operation.
        #[default]
        SELECT = 1,
        /// An insert.
        INSERT = 2,
        /// An update.
        UPDATE = 3,
        /// A delete.
        DELETE = 4,
        /// No operation type was supplied; Hive treats this as the default.
        UNSET = 5,
        /// A non-transactional operation such as drop or insert overwrite.
        ///
        /// Hive 2.3 does not define this value.
        NO_TXN = 6,
    }
}

thrift_struct! {
    serde
    /// One object covered by a [`LockRequest`].
    ///
    /// `db_name` is always required. `table_name` is required for
    /// [`LockLevel::TABLE`] and [`LockLevel::PARTITION`]; `partition_name` is
    /// required for [`LockLevel::PARTITION`]. [`crate::Client::lock`] rejects an
    /// incomplete component with
    /// [`crate::error::ConfigError::InvalidLockRequest`] before opening a
    /// connection, because Hive derives the actual scope from the level and
    /// these names.
    ///
    /// A component attached to a transaction must set `operation_type` to a
    /// value other than [`DataOperationType::UNSET`]. Hive 3.1.3 and 4.0.0 use
    /// it to record and validate the transactional write set and raise an
    /// internal error for an unset operation type.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct LockComponent {
        1: required lock_type: LockType,
        2: required level: LockLevel,
        3: required db_name: String,
        4: optional table_name: String,
        5: optional partition_name: String,
        6: optional operation_type: DataOperationType,
        7: optional is_transactional: bool,
        8: optional is_dynamic_partition_write: bool,
    }
}

thrift_struct! {
    serde
    /// Arguments of the `lock` RPC.
    ///
    /// `transaction_id` is caller-supplied. Pass the ID returned by
    /// [`Client::open_txns`](crate::Client::open_txns) when the lock belongs to
    /// a transaction, or leave it unset for a standalone lock.
    ///
    /// A transactional lock is governed by the transaction timeout. Heartbeat
    /// the transaction ID to keep it alive, and release the transaction with
    /// [`Client::commit_txn`](crate::Client::commit_txn) or
    /// [`Client::abort_txn`](crate::Client::abort_txn). `unlock` on an acquired
    /// transactional lock while the transaction is open returns
    /// `TxnOpenException`; it can only withdraw a waiting transactional lock.
    ///
    /// Fields 6 through 8 exist only in Hive 4. Leave them unset when talking
    /// to Hive 2.3 or 3.x; absent optional fields are not encoded.
    /// `zero_wait_read_enabled` and `exclusive_ctas` can return
    /// [`LockState::NOT_ACQUIRED`] without queueing a lock.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct LockRequest {
        1: required components: Vec<LockComponent>,
        2: optional transaction_id: i64,
        3: required user: String,
        4: required hostname: String,
        5: optional agent_info: String,
        6: optional zero_wait_read_enabled: bool,
        7: optional exclusive_ctas: bool,
        8: optional lockless_reads_enabled: bool,
    }
}

thrift_struct! {
    serde
    /// Result of `lock` and `check_lock`.
    ///
    /// `error_message` is populated by Hive 4, including when a zero-wait
    /// request returns [`LockState::NOT_ACQUIRED`]. A Hive 2.3 or 3.x server
    /// leaves it unset.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct LockResponse {
        1: required lock_id: i64,
        2: required state: LockState,
        3: optional error_message: String,
    }
}

thrift_struct! {
    serde
    /// Arguments of the `check_lock` RPC.
    ///
    /// `transaction_id` is optional and caller-supplied. `elapsed_ms` is the
    /// time the caller has already waited; Hive uses it for lock-wait
    /// accounting and may use it to abort a request that exceeded its timeout.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct CheckLockRequest {
        1: required lock_id: i64,
        2: optional transaction_id: i64,
        3: optional elapsed_ms: i64,
    }
}

thrift_struct! {
    serde
    /// Arguments of the `unlock` RPC.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct UnlockRequest {
        1: required lock_id: i64,
    }
}

impl UnlockRequest {
    /// Creates a request that releases `lock_id`.
    pub fn new(lock_id: i64) -> Self {
        Self {
            lock_id,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// Arguments of the `heartbeat` RPC.
    ///
    /// A heartbeat may renew a lock, a transaction, or both. At least one of
    /// `lock_id` and `transaction_id` should be set; sending neither is a
    /// no-op on the server.
    ///
    /// For a lock associated with a transaction, the transaction timeout
    /// governs expiry: heartbeat `transaction_id` (and `lock_id` while it is
    /// tracked). A standalone lock only needs `lock_id`.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct HeartbeatRequest {
        1: optional lock_id: i64,
        2: optional transaction_id: i64,
    }
}

/// Builds a [`LockComponent`].
#[derive(Clone, Debug)]
pub struct LockComponentBuilder {
    component: LockComponent,
}

impl LockComponent {
    /// Starts a component for `level` in `db_name`.
    ///
    /// ```
    /// use hive_metastore::lock::{DataOperationType, LockComponent, LockLevel, LockType};
    ///
    /// let component = LockComponent::builder(LockType::EXCLUSIVE, LockLevel::TABLE, "analytics")
    ///     .table_name("events")
    ///     .operation_type(DataOperationType::INSERT)
    ///     .is_transactional(true)
    ///     .build();
    /// assert_eq!(component.db_name, "analytics");
    /// assert_eq!(component.table_name.as_deref(), Some("events"));
    /// ```
    pub fn builder(
        lock_type: LockType,
        level: LockLevel,
        db_name: impl Into<String>,
    ) -> LockComponentBuilder {
        LockComponentBuilder {
            component: LockComponent {
                lock_type,
                level,
                db_name: db_name.into(),
                table_name: None,
                partition_name: None,
                operation_type: None,
                is_transactional: None,
                is_dynamic_partition_write: None,
                unknown_fields: Default::default(),
            },
        }
    }
}

impl LockComponentBuilder {
    /// Sets the table name.
    pub fn table_name(mut self, table_name: impl Into<String>) -> Self {
        self.component.table_name = Some(table_name.into());
        self
    }

    /// Clears the optional table name field.
    pub fn clear_table_name(mut self) -> Self {
        self.component.table_name = None;
        self
    }

    /// Sets the partition name.
    pub fn partition_name(mut self, partition_name: impl Into<String>) -> Self {
        self.component.partition_name = Some(partition_name.into());
        self
    }

    /// Clears the optional partition name field.
    pub fn clear_partition_name(mut self) -> Self {
        self.component.partition_name = None;
        self
    }

    /// Sets the operation type used for shared-lock compatibility.
    pub fn operation_type(mut self, operation_type: DataOperationType) -> Self {
        self.component.operation_type = Some(operation_type);
        self
    }

    /// Clears the optional operation type field.
    pub fn clear_operation_type(mut self) -> Self {
        self.component.operation_type = None;
        self
    }

    /// Marks the component as transactional.
    ///
    /// When the request carries a `transaction_id`, also set
    /// [`Self::operation_type`] to a value other than
    /// [`DataOperationType::UNSET`].
    pub fn is_transactional(mut self, is_transactional: bool) -> Self {
        self.component.is_transactional = Some(is_transactional);
        self
    }

    /// Clears the optional transactional field.
    pub fn clear_is_transactional(mut self) -> Self {
        self.component.is_transactional = None;
        self
    }

    /// Marks the component as a dynamic-partition write.
    pub fn is_dynamic_partition_write(mut self, is_dynamic_partition_write: bool) -> Self {
        self.component.is_dynamic_partition_write = Some(is_dynamic_partition_write);
        self
    }

    /// Clears the optional dynamic-partition-write field.
    pub fn clear_is_dynamic_partition_write(mut self) -> Self {
        self.component.is_dynamic_partition_write = None;
        self
    }

    /// Returns the completed component.
    pub fn build(self) -> LockComponent {
        self.component
    }
}

/// Builds a [`LockRequest`].
#[derive(Clone, Debug)]
pub struct LockRequestBuilder {
    request: LockRequest,
}

impl LockRequest {
    /// Starts a request for `components` on behalf of `user` at `hostname`.
    ///
    /// ```
    /// use hive_metastore::lock::{LockComponent, LockLevel, LockRequest, LockType};
    ///
    /// let component = LockComponent::builder(LockType::SHARED_READ, LockLevel::DB, "analytics")
    ///     .build();
    /// let request = LockRequest::builder([component], "alice", "worker-1")
    ///     .transaction_id(42)
    ///     .build();
    /// assert_eq!(request.transaction_id, Some(42));
    /// assert_eq!(request.components.len(), 1);
    /// ```
    pub fn builder(
        components: impl IntoIterator<Item = LockComponent>,
        user: impl Into<String>,
        hostname: impl Into<String>,
    ) -> LockRequestBuilder {
        LockRequestBuilder {
            request: LockRequest {
                components: components.into_iter().collect(),
                transaction_id: None,
                user: user.into(),
                hostname: hostname.into(),
                agent_info: None,
                zero_wait_read_enabled: None,
                exclusive_ctas: None,
                lockless_reads_enabled: None,
                unknown_fields: Default::default(),
            },
        }
    }
}

impl LockRequestBuilder {
    /// Associates the lock with an already-open transaction.
    pub fn transaction_id(mut self, transaction_id: i64) -> Self {
        self.request.transaction_id = Some(transaction_id);
        self
    }

    /// Clears the optional transaction id field.
    pub fn clear_transaction_id(mut self) -> Self {
        self.request.transaction_id = None;
        self
    }

    /// Sets the optional agent description reported by `show_locks`.
    pub fn agent_info(mut self, agent_info: impl Into<String>) -> Self {
        self.request.agent_info = Some(agent_info.into());
        self
    }

    /// Clears the optional agent description field.
    pub fn clear_agent_info(mut self) -> Self {
        self.request.agent_info = None;
        self
    }

    /// Sets the Hive 4 `zeroWaitReadEnabled` field.
    ///
    /// With a [`LockType::SHARED_READ`] component and a valid transaction, a
    /// blocked request returns [`LockState::NOT_ACQUIRED`] without queueing.
    /// Do not call `check_lock` for that response.
    pub fn zero_wait_read_enabled(mut self, enabled: bool) -> Self {
        self.request.zero_wait_read_enabled = Some(enabled);
        self
    }

    /// Clears the optional `zeroWaitReadEnabled` field.
    pub fn clear_zero_wait_read_enabled(mut self) -> Self {
        self.request.zero_wait_read_enabled = None;
        self
    }

    /// Sets the Hive 4 `exclusiveCTAS` field.
    ///
    /// With a valid transaction, a blocked request returns
    /// [`LockState::NOT_ACQUIRED`] without queueing. Do not call `check_lock`
    /// for that response.
    pub fn exclusive_ctas(mut self, enabled: bool) -> Self {
        self.request.exclusive_ctas = Some(enabled);
        self
    }

    /// Clears the optional `exclusiveCTAS` field.
    pub fn clear_exclusive_ctas(mut self) -> Self {
        self.request.exclusive_ctas = None;
        self
    }

    /// Sets the Hive 4 `locklessReadsEnabled` field.
    pub fn lockless_reads_enabled(mut self, enabled: bool) -> Self {
        self.request.lockless_reads_enabled = Some(enabled);
        self
    }

    /// Clears the optional `locklessReadsEnabled` field.
    pub fn clear_lockless_reads_enabled(mut self) -> Self {
        self.request.lockless_reads_enabled = None;
        self
    }

    /// Returns the completed request.
    pub fn build(self) -> LockRequest {
        self.request
    }
}

/// Builds a [`CheckLockRequest`].
#[derive(Clone, Debug)]
pub struct CheckLockRequestBuilder {
    request: CheckLockRequest,
}

impl CheckLockRequest {
    /// Starts a poll for `lock_id`.
    pub fn builder(lock_id: i64) -> CheckLockRequestBuilder {
        CheckLockRequestBuilder {
            request: CheckLockRequest {
                lock_id,
                transaction_id: None,
                elapsed_ms: None,
                unknown_fields: Default::default(),
            },
        }
    }
}

impl CheckLockRequestBuilder {
    /// Associates the poll with the lock's transaction.
    pub fn transaction_id(mut self, transaction_id: i64) -> Self {
        self.request.transaction_id = Some(transaction_id);
        self
    }

    /// Clears the optional transaction id field.
    pub fn clear_transaction_id(mut self) -> Self {
        self.request.transaction_id = None;
        self
    }

    /// Reports how long the caller has already waited for the lock.
    pub fn elapsed_ms(mut self, elapsed_ms: i64) -> Self {
        self.request.elapsed_ms = Some(elapsed_ms);
        self
    }

    /// Clears the optional elapsed-time field.
    pub fn clear_elapsed_ms(mut self) -> Self {
        self.request.elapsed_ms = None;
        self
    }

    /// Returns the completed request.
    pub fn build(self) -> CheckLockRequest {
        self.request
    }
}

/// Builds a [`HeartbeatRequest`].
#[derive(Clone, Debug, Default)]
pub struct HeartbeatRequestBuilder {
    request: HeartbeatRequest,
}

impl HeartbeatRequest {
    /// Starts a heartbeat request.
    pub fn builder() -> HeartbeatRequestBuilder {
        HeartbeatRequestBuilder::default()
    }

    /// Creates a heartbeat for `lock_id`.
    pub fn for_lock(lock_id: i64) -> Self {
        Self {
            lock_id: Some(lock_id),
            transaction_id: None,
            unknown_fields: Default::default(),
        }
    }

    /// Creates a heartbeat for `transaction_id`.
    pub fn for_transaction(transaction_id: i64) -> Self {
        Self {
            lock_id: None,
            transaction_id: Some(transaction_id),
            unknown_fields: Default::default(),
        }
    }

    /// Creates one heartbeat that renews `lock_id` and `transaction_id`.
    pub fn for_lock_and_transaction(lock_id: i64, transaction_id: i64) -> Self {
        Self {
            lock_id: Some(lock_id),
            transaction_id: Some(transaction_id),
            unknown_fields: Default::default(),
        }
    }
}

impl HeartbeatRequestBuilder {
    /// Renews `lock_id`.
    pub fn lock_id(mut self, lock_id: i64) -> Self {
        self.request.lock_id = Some(lock_id);
        self
    }

    /// Clears the optional lock id field.
    pub fn clear_lock_id(mut self) -> Self {
        self.request.lock_id = None;
        self
    }

    /// Renews `transaction_id`.
    pub fn transaction_id(mut self, transaction_id: i64) -> Self {
        self.request.transaction_id = Some(transaction_id);
        self
    }

    /// Clears the optional transaction id field.
    pub fn clear_transaction_id(mut self) -> Self {
        self.request.transaction_id = None;
        self
    }

    /// Returns the completed request.
    pub fn build(self) -> HeartbeatRequest {
        self.request
    }
}
