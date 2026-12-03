//! Models for the Hive Metastore transaction lifecycle and lock inspection RPCs.
//!
//! The wire definitions come from `hive_metastore.thrift` in the pinned Hive
//! 4.0.0 IDL:
//!
//! - `OpenTxnRequest`, `OpenTxnsResponse`, `CommitTxnRequest`,
//!   `AbortTxnRequest`, and their nested replication/write-event structs;
//! - `ShowLocksRequest`, `ShowLocksResponse`, and
//!   `ShowLocksResponseElement`;
//! - `TxnType`.
//!
//! Hive 3.1.3 implements the transaction and lock-inspection RPCs with fewer
//! request fields: it has no `TxnType`, no `OpenTxnRequest.txn_type`, no
//! `AbortTxnRequest.txn_type`/`error_code`, and no `CommitTxnRequest` fields
//! after `replPolicy`. Those fields are optional here and are not encoded when
//! unset, so the same models work against Hive 2.3, 3.1.3, and 4.0.0.
//!
//! Models are `#[non_exhaustive]`, expose their fields for in-place mutation,
//! and preserve fields this client does not model as exact wire bytes across a
//! decode/encode cycle. Builder helpers construct a value with the required
//! fields and set the optional fields one at a time.
//!
//! With the `serde` feature, these types implement `Serialize` and
//! `Deserialize`. The representation covers modelled fields and enum values
//! only: retained unknown struct fields are skipped. Unknown enum values stay
//! visible as the generated `Unknown(i32)` variant.

use crate::lock::{LockState, LockType};
use crate::wire::{thrift_enum, thrift_struct};

thrift_enum! {
    /// The type of a Hive transaction.
    ///
    /// Hive 2.3 and 3.1.3 do not define `TxnType`; their transaction requests
    /// use Hive's default transaction type. Hive 4 added this field to
    /// `OpenTxnRequest`, `CommitTxnRequest`, and `AbortTxnRequest`.
    #[cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize))]
    #[non_exhaustive]
    #[derive(Default)]
    pub enum TxnType {
        /// A normal read/write transaction.
        #[default]
        DEFAULT = 0,
        /// A transaction created by replication.
        REPL_CREATED = 1,
        /// A read-only transaction.
        READ_ONLY = 2,
        /// A compaction transaction.
        COMPACTION = 3,
        /// A materialized-view rebuild transaction.
        MATER_VIEW_REBUILD = 4,
        /// A soft-delete transaction.
        SOFT_DELETE = 5,
        /// A rebalance-compaction transaction.
        REBALANCE_COMPACTION = 6,
    }
}

thrift_struct! {
    serde
    /// `struct OpenTxnRequest` from the Hive 4.0.0 IDL.
    ///
    /// `num_txns` transactions are opened atomically. Hive rejects a
    /// non-positive value. `repl_policy` and `repl_src_txn_ids` are used by
    /// replication; leave them unset for ordinary transactions. A replication
    /// replay returns the existing source-to-target mapping only while the
    /// server retains it. Hive 3.1.3 and Hive 4's `REPL_CREATED` path remove
    /// the mapping on a successful commit, after which a later replay can open
    /// new transactions. Reconcile a missing mapping instead of recreating it.
    /// `txn_type` is a Hive 4 addition and is not
    /// encoded when unset. Hive 2.3.7, 3.1.3, and 4.0.0 do not persist
    /// `agent_info` with the transaction or return it from open transaction
    /// info.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct OpenTxnRequest {
        1: required num_txns: i32,
        2: required user: String,
        3: required hostname: String,
        4: optional agent_info: String,
        5: optional repl_policy: String,
        6: optional repl_src_txn_ids: Vec<i64>,
        7: optional txn_type: TxnType,
    }
}

impl OpenTxnRequest {
    /// Starts a request that opens `num_txns` transactions for `user` at
    /// `hostname`.
    ///
    /// ```
    /// use hive_metastore::txn::OpenTxnRequest;
    ///
    /// let request = OpenTxnRequest::builder(2, "alice", "worker-1")
    ///     .agent_info("example")
    ///     .build();
    /// assert_eq!(request.num_txns, 2);
    /// assert_eq!(request.user, "alice");
    /// assert!(request.txn_type.is_none());
    /// ```
    pub fn builder(
        num_txns: i32,
        user: impl Into<String>,
        hostname: impl Into<String>,
    ) -> OpenTxnRequestBuilder {
        OpenTxnRequestBuilder {
            request: OpenTxnRequest {
                num_txns,
                user: user.into(),
                hostname: hostname.into(),
                agent_info: None,
                repl_policy: None,
                repl_src_txn_ids: None,
                txn_type: None,
                unknown_fields: Default::default(),
            },
        }
    }
}

/// Builds an [`OpenTxnRequest`].
#[derive(Clone, Debug)]
pub struct OpenTxnRequestBuilder {
    request: OpenTxnRequest,
}

impl OpenTxnRequestBuilder {
    /// Sets the number of transactions to open.
    pub fn num_txns(mut self, num_txns: i32) -> Self {
        self.request.num_txns = num_txns;
        self
    }

    /// Sets the user recorded on every opened transaction.
    pub fn user(mut self, user: impl Into<String>) -> Self {
        self.request.user = user.into();
        self
    }

    /// Sets the host recorded on every opened transaction.
    pub fn hostname(mut self, hostname: impl Into<String>) -> Self {
        self.request.hostname = hostname.into();
        self
    }

    /// Sets the optional agent description.
    ///
    /// Hive 2.3.7, 3.1.3, and 4.0.0 do not persist this field with the opened
    /// transactions or return it from open transaction info, so it cannot
    /// identify the IDs assigned by a lost `open_txns` response.
    pub fn agent_info(mut self, agent_info: impl Into<String>) -> Self {
        self.request.agent_info = Some(agent_info.into());
        self
    }

    /// Clears the optional agent description.
    pub fn clear_agent_info(mut self) -> Self {
        self.request.agent_info = None;
        self
    }

    /// Sets the optional replication policy.
    pub fn repl_policy(mut self, repl_policy: impl Into<String>) -> Self {
        self.request.repl_policy = Some(repl_policy.into());
        self
    }

    /// Clears the optional replication policy.
    pub fn clear_repl_policy(mut self) -> Self {
        self.request.repl_policy = None;
        self
    }

    /// Sets the source transaction IDs for replication.
    pub fn repl_src_txn_ids(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.request.repl_src_txn_ids = Some(ids.into_iter().collect());
        self
    }

    /// Clears the optional source transaction IDs.
    pub fn clear_repl_src_txn_ids(mut self) -> Self {
        self.request.repl_src_txn_ids = None;
        self
    }

    /// Sets the Hive 4 transaction type.
    pub fn txn_type(mut self, txn_type: TxnType) -> Self {
        self.request.txn_type = Some(txn_type);
        self
    }

    /// Clears the optional Hive 4 transaction type.
    pub fn clear_txn_type(mut self) -> Self {
        self.request.txn_type = None;
        self
    }

    /// Returns the completed request.
    pub fn build(self) -> OpenTxnRequest {
        self.request
    }
}

thrift_struct! {
    serde
    /// `struct OpenTxnsResponse` from the Hive 4.0.0 IDL.
    ///
    /// `txn_ids` is in the order Hive allocated the transactions. Each ID
    /// belongs to the caller and must be committed or aborted.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct OpenTxnsResponse {
        1: required txn_ids: Vec<i64>,
    }
}

thrift_struct! {
    serde
    /// `struct WriteEventInfo` from the Hive 4.0.0 IDL.
    ///
    /// A Hive 4 `commit_txn` request can carry one entry per write performed
    /// in the transaction so Hive records the write set atomically with the
    /// commit. `files` is the comma-separated file list Hive expects.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct WriteEventInfo {
        1: required write_id: i64,
        2: required database: String,
        3: required table: String,
        4: required files: String,
        5: optional partition: String,
        6: optional table_obj: String,
        7: optional partition_obj: String,
    }
}

impl WriteEventInfo {
    /// Starts a write event for `write_id` on `database.table` with `files`.
    pub fn builder(
        write_id: i64,
        database: impl Into<String>,
        table: impl Into<String>,
        files: impl Into<String>,
    ) -> WriteEventInfoBuilder {
        WriteEventInfoBuilder {
            info: WriteEventInfo {
                write_id,
                database: database.into(),
                table: table.into(),
                files: files.into(),
                partition: None,
                table_obj: None,
                partition_obj: None,
                unknown_fields: Default::default(),
            },
        }
    }
}

/// Builds a [`WriteEventInfo`].
#[derive(Clone, Debug)]
pub struct WriteEventInfoBuilder {
    info: WriteEventInfo,
}

impl WriteEventInfoBuilder {
    /// Sets the written partition.
    pub fn partition(mut self, partition: impl Into<String>) -> Self {
        self.info.partition = Some(partition.into());
        self
    }

    /// Clears the optional partition.
    pub fn clear_partition(mut self) -> Self {
        self.info.partition = None;
        self
    }

    /// Sets the serialized table object.
    pub fn table_obj(mut self, table_obj: impl Into<String>) -> Self {
        self.info.table_obj = Some(table_obj.into());
        self
    }

    /// Clears the optional serialized table object.
    pub fn clear_table_obj(mut self) -> Self {
        self.info.table_obj = None;
        self
    }

    /// Sets the serialized partition object.
    pub fn partition_obj(mut self, partition_obj: impl Into<String>) -> Self {
        self.info.partition_obj = Some(partition_obj.into());
        self
    }

    /// Clears the optional serialized partition object.
    pub fn clear_partition_obj(mut self) -> Self {
        self.info.partition_obj = None;
        self
    }

    /// Returns the completed write event.
    pub fn build(self) -> WriteEventInfo {
        self.info
    }
}

thrift_struct! {
    serde
    /// `struct ReplLastIdInfo` from the Hive 4.0.0 IDL.
    ///
    /// Hive 4 `commit_txn` can update the replication last-ID marker for a
    /// database, table, or partition in the same database transaction as the
    /// commit. `catalog` is the catalog that contains the database. Hive 4
    /// applies this marker before the mapping and already-committed checks, so
    /// replaying an old commit can regress the marker even when the commit
    /// itself becomes a no-op.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct ReplLastIdInfo {
        1: required database: String,
        2: required last_repl_id: i64,
        3: optional table: String,
        4: optional catalog: String,
        5: optional partition_list: Vec<String>,
    }
}

impl ReplLastIdInfo {
    /// Starts a last-ID update for `database` to `last_repl_id`.
    pub fn builder(database: impl Into<String>, last_repl_id: i64) -> ReplLastIdInfoBuilder {
        ReplLastIdInfoBuilder {
            info: ReplLastIdInfo {
                database: database.into(),
                last_repl_id,
                table: None,
                catalog: None,
                partition_list: None,
                unknown_fields: Default::default(),
            },
        }
    }
}

/// Builds a [`ReplLastIdInfo`].
#[derive(Clone, Debug)]
pub struct ReplLastIdInfoBuilder {
    info: ReplLastIdInfo,
}

impl ReplLastIdInfoBuilder {
    /// Restricts the update to one table.
    pub fn table(mut self, table: impl Into<String>) -> Self {
        self.info.table = Some(table.into());
        self
    }

    /// Clears the optional table.
    pub fn clear_table(mut self) -> Self {
        self.info.table = None;
        self
    }

    /// Sets the catalog that contains the database.
    pub fn catalog(mut self, catalog: impl Into<String>) -> Self {
        self.info.catalog = Some(catalog.into());
        self
    }

    /// Clears the optional catalog.
    pub fn clear_catalog(mut self) -> Self {
        self.info.catalog = None;
        self
    }

    /// Sets the partitions whose last-ID markers are updated.
    pub fn partition_list(
        mut self,
        partitions: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.info.partition_list = Some(partitions.into_iter().map(Into::into).collect());
        self
    }

    /// Clears the optional partition list.
    pub fn clear_partition_list(mut self) -> Self {
        self.info.partition_list = None;
        self
    }

    /// Returns the completed last-ID update.
    pub fn build(self) -> ReplLastIdInfo {
        self.info
    }
}

thrift_struct! {
    serde
    /// `struct CommitTxnKeyValue` from the Hive 4.0.0 IDL.
    ///
    /// Hive stores this key/value atomically with a Hive 4 commit.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct CommitTxnKeyValue {
        1: required table_id: i64,
        2: required key: String,
        3: required value: String,
    }
}

impl CommitTxnKeyValue {
    /// Starts a key/value entry for `table_id`.
    pub fn builder(
        table_id: i64,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> CommitTxnKeyValueBuilder {
        CommitTxnKeyValueBuilder {
            key_value: CommitTxnKeyValue {
                table_id,
                key: key.into(),
                value: value.into(),
                unknown_fields: Default::default(),
            },
        }
    }
}

/// Builds a [`CommitTxnKeyValue`].
#[derive(Clone, Debug)]
pub struct CommitTxnKeyValueBuilder {
    key_value: CommitTxnKeyValue,
}

impl CommitTxnKeyValueBuilder {
    /// Sets the table id.
    pub fn table_id(mut self, table_id: i64) -> Self {
        self.key_value.table_id = table_id;
        self
    }

    /// Sets the key.
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key_value.key = key.into();
        self
    }

    /// Sets the value.
    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.key_value.value = value.into();
        self
    }

    /// Returns the completed key/value entry.
    pub fn build(self) -> CommitTxnKeyValue {
        self.key_value
    }
}

thrift_struct! {
    serde
    /// `struct CommitTxnRequest` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 accepts only `transaction_id` and `repl_policy`; the write
    /// event, replication-last-ID, key/value, exclusive-write, and transaction
    /// type fields are Hive 4 additions. Optional fields left unset are not
    /// encoded, so the same request works against Hive 2.3 and 3.1.3.
    ///
    /// A commit with a replication policy resolves the source-to-target
    /// mapping. Hive 3.1.3 and Hive 4's `REPL_CREATED` path remove it on a
    /// successful commit. If the mapping is missing, Hive does not commit the
    /// source ID as a target: Hive 3.1.3 returns without committing, and Hive 4
    /// aborts the lookup. Do not recreate the mapping or blindly replay;
    /// reconcile the target and replication state first.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct CommitTxnRequest {
        1: required transaction_id: i64,
        2: optional repl_policy: String,
        3: optional write_event_infos: Vec<WriteEventInfo>,
        4: optional repl_last_id_info: ReplLastIdInfo,
        5: optional key_value: CommitTxnKeyValue,
        6: optional excl_write_enabled: bool,
        7: optional txn_type: TxnType,
    }
}

impl CommitTxnRequest {
    /// Starts a request that commits `transaction_id`.
    pub fn builder(transaction_id: i64) -> CommitTxnRequestBuilder {
        CommitTxnRequestBuilder {
            request: CommitTxnRequest {
                transaction_id,
                repl_policy: None,
                write_event_infos: None,
                repl_last_id_info: None,
                key_value: None,
                excl_write_enabled: None,
                txn_type: None,
                unknown_fields: Default::default(),
            },
        }
    }

    /// Creates a request that commits `transaction_id`.
    pub fn new(transaction_id: i64) -> Self {
        Self::builder(transaction_id).build()
    }
}

/// Builds a [`CommitTxnRequest`].
#[derive(Clone, Debug)]
pub struct CommitTxnRequestBuilder {
    request: CommitTxnRequest,
}

impl CommitTxnRequestBuilder {
    /// Sets the transaction id.
    pub fn transaction_id(mut self, transaction_id: i64) -> Self {
        self.request.transaction_id = transaction_id;
        self
    }

    /// Sets the optional replication policy.
    pub fn repl_policy(mut self, repl_policy: impl Into<String>) -> Self {
        self.request.repl_policy = Some(repl_policy.into());
        self
    }

    /// Clears the optional replication policy.
    pub fn clear_repl_policy(mut self) -> Self {
        self.request.repl_policy = None;
        self
    }

    /// Sets the Hive 4 write events committed with the transaction.
    pub fn write_event_infos(mut self, infos: impl IntoIterator<Item = WriteEventInfo>) -> Self {
        self.request.write_event_infos = Some(infos.into_iter().collect());
        self
    }

    /// Clears the optional write events.
    pub fn clear_write_event_infos(mut self) -> Self {
        self.request.write_event_infos = None;
        self
    }

    /// Sets the Hive 4 replication last-ID update.
    pub fn repl_last_id_info(mut self, info: ReplLastIdInfo) -> Self {
        self.request.repl_last_id_info = Some(info);
        self
    }

    /// Clears the optional replication last-ID update.
    pub fn clear_repl_last_id_info(mut self) -> Self {
        self.request.repl_last_id_info = None;
        self
    }

    /// Sets the Hive 4 key/value stored with the commit.
    pub fn key_value(mut self, key_value: CommitTxnKeyValue) -> Self {
        self.request.key_value = Some(key_value);
        self
    }

    /// Clears the optional key/value entry.
    pub fn clear_key_value(mut self) -> Self {
        self.request.key_value = None;
        self
    }

    /// Sets the Hive 4 exclusive-write flag.
    ///
    /// Leave this unset to use the server default. Hive's IDL default is
    /// `true`; setting `false` explicitly is different from leaving it absent.
    pub fn excl_write_enabled(mut self, enabled: bool) -> Self {
        self.request.excl_write_enabled = Some(enabled);
        self
    }

    /// Clears the optional exclusive-write flag.
    pub fn clear_excl_write_enabled(mut self) -> Self {
        self.request.excl_write_enabled = None;
        self
    }

    /// Sets the Hive 4 transaction type.
    pub fn txn_type(mut self, txn_type: TxnType) -> Self {
        self.request.txn_type = Some(txn_type);
        self
    }

    /// Clears the optional Hive 4 transaction type.
    pub fn clear_txn_type(mut self) -> Self {
        self.request.txn_type = None;
        self
    }

    /// Returns the completed request.
    pub fn build(self) -> CommitTxnRequest {
        self.request
    }
}

thrift_struct! {
    serde
    /// `struct AbortTxnRequest` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 accepts `transaction_id` and `repl_policy`. `txn_type` and
    /// `error_code` are Hive 4 additions used by replication and are not
    /// encoded when unset.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct AbortTxnRequest {
        1: required transaction_id: i64,
        2: optional repl_policy: String,
        3: optional txn_type: TxnType,
        4: optional error_code: i64,
    }
}

impl AbortTxnRequest {
    /// Starts a request that aborts `transaction_id`.
    pub fn builder(transaction_id: i64) -> AbortTxnRequestBuilder {
        AbortTxnRequestBuilder {
            request: AbortTxnRequest {
                transaction_id,
                repl_policy: None,
                txn_type: None,
                error_code: None,
                unknown_fields: Default::default(),
            },
        }
    }

    /// Creates a request that aborts `transaction_id`.
    pub fn new(transaction_id: i64) -> Self {
        Self::builder(transaction_id).build()
    }
}

/// Builds an [`AbortTxnRequest`].
#[derive(Clone, Debug)]
pub struct AbortTxnRequestBuilder {
    request: AbortTxnRequest,
}

impl AbortTxnRequestBuilder {
    /// Sets the transaction id.
    pub fn transaction_id(mut self, transaction_id: i64) -> Self {
        self.request.transaction_id = transaction_id;
        self
    }

    /// Sets the optional replication policy.
    pub fn repl_policy(mut self, repl_policy: impl Into<String>) -> Self {
        self.request.repl_policy = Some(repl_policy.into());
        self
    }

    /// Clears the optional replication policy.
    pub fn clear_repl_policy(mut self) -> Self {
        self.request.repl_policy = None;
        self
    }

    /// Sets the Hive 4 transaction type.
    pub fn txn_type(mut self, txn_type: TxnType) -> Self {
        self.request.txn_type = Some(txn_type);
        self
    }

    /// Clears the optional Hive 4 transaction type.
    pub fn clear_txn_type(mut self) -> Self {
        self.request.txn_type = None;
        self
    }

    /// Sets the Hive 4 abort error code.
    pub fn error_code(mut self, error_code: i64) -> Self {
        self.request.error_code = Some(error_code);
        self
    }

    /// Clears the optional abort error code.
    pub fn clear_error_code(mut self) -> Self {
        self.request.error_code = None;
        self
    }

    /// Returns the completed request.
    pub fn build(self) -> AbortTxnRequest {
        self.request
    }
}

thrift_struct! {
    serde
    /// `struct ShowLocksRequest` from the Hive 4.0.0 IDL.
    ///
    /// `db_name`, `table_name`, and `partition_name` are exact filters; an
    /// unset filter does not restrict the result. Hive 2.3.7 and 3.1.3 skip
    /// empty-string database, table, and partition filters; Hive 4 passes them
    /// to the database. Omission gives no restriction. `transaction_id` is a
    /// Hive 4 filter; Hive 2.3.7 and 3.1.3 do not define that field, ignore it
    /// on the wire, and return the locks matching the other filters. `is_extended` is a request flag rather than
    /// a filter: Hive 2.3.7, 3.1.3, and 4.0.0 ignore it and already populate
    /// the extended response fields.
    ///
    /// The request is not catalog-scoped: Hive stores and filters the raw
    /// `dbname` value, and the IDL has no catalog field. Pass the database name
    /// without a `@catalog#` prefix.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct ShowLocksRequest {
        1: optional db_name: String,
        2: optional table_name: String,
        3: optional partition_name: String,
        4: optional is_extended: bool,
        5: optional transaction_id: i64,
    }
}

impl ShowLocksRequest {
    /// Starts a request with no filters.
    ///
    /// ```
    /// use hive_metastore::txn::ShowLocksRequest;
    ///
    /// let request = ShowLocksRequest::builder()
    ///     .db_name("analytics")
    ///     .transaction_id(42)
    ///     .build();
    /// assert_eq!(request.db_name.as_deref(), Some("analytics"));
    /// assert_eq!(request.transaction_id, Some(42));
    /// ```
    pub fn builder() -> ShowLocksRequestBuilder {
        ShowLocksRequestBuilder {
            request: ShowLocksRequest::default(),
        }
    }
}

/// Builds a [`ShowLocksRequest`].
#[derive(Clone, Debug, Default)]
pub struct ShowLocksRequestBuilder {
    request: ShowLocksRequest,
}

impl ShowLocksRequestBuilder {
    /// Restricts the result to one database.
    pub fn db_name(mut self, db_name: impl Into<String>) -> Self {
        self.request.db_name = Some(db_name.into());
        self
    }

    /// Clears the optional database filter.
    pub fn clear_db_name(mut self) -> Self {
        self.request.db_name = None;
        self
    }

    /// Restricts the result to one table.
    pub fn table_name(mut self, table_name: impl Into<String>) -> Self {
        self.request.table_name = Some(table_name.into());
        self
    }

    /// Clears the optional table filter.
    pub fn clear_table_name(mut self) -> Self {
        self.request.table_name = None;
        self
    }

    /// Restricts the result to one partition.
    pub fn partition_name(mut self, partition_name: impl Into<String>) -> Self {
        self.request.partition_name = Some(partition_name.into());
        self
    }

    /// Clears the optional partition filter.
    pub fn clear_partition_name(mut self) -> Self {
        self.request.partition_name = None;
        self
    }

    /// Sets the IDL's `isExtended` request flag.
    ///
    /// Hive 2.3.7, 3.1.3, and 4.0.0 ignore this flag and always return the
    /// extended response fields. The field is exposed for wire fidelity; do not
    /// use it to change or filter the response.
    pub fn is_extended(mut self, is_extended: bool) -> Self {
        self.request.is_extended = Some(is_extended);
        self
    }

    /// Clears the optional extended-fields flag.
    pub fn clear_is_extended(mut self) -> Self {
        self.request.is_extended = None;
        self
    }

    /// Restricts the result to one transaction (Hive 4).
    pub fn transaction_id(mut self, transaction_id: i64) -> Self {
        self.request.transaction_id = Some(transaction_id);
        self
    }

    /// Clears the optional transaction filter.
    pub fn clear_transaction_id(mut self) -> Self {
        self.request.transaction_id = None;
        self
    }

    /// Returns the completed request.
    pub fn build(self) -> ShowLocksRequest {
        self.request
    }
}

thrift_struct! {
    serde
    /// `struct ShowLocksResponseElement` from the Hive 4.0.0 IDL.
    ///
    /// Hive 2.3.7, 3.1.3, and 4.0.0 populate the extended field
    /// `lock_id_internal` regardless of `ShowLocksRequest::is_extended`. The
    /// wire field named `type` is exposed as `lock_type`, matching
    /// [`LockType`] elsewhere in this crate.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct ShowLocksResponseElement {
        1: required lock_id: i64,
        2: required db_name: String,
        3: optional table_name: String,
        4: optional partition_name: String,
        5: required state: LockState,
        6: required lock_type: LockType,
        7: optional transaction_id: i64,
        8: required last_heartbeat: i64,
        9: optional acquired_at: i64,
        10: required user: String,
        11: required hostname: String,
        12: optional heartbeat_count: i32,
        13: optional agent_info: String,
        14: optional blocked_by_ext_id: i64,
        15: optional blocked_by_int_id: i64,
        16: optional lock_id_internal: i64,
    }
}

thrift_struct! {
    serde
    /// `struct ShowLocksResponse` from the Hive 4.0.0 IDL.
    ///
    /// Hive sorts entries so locks blocking another request appear before the
    /// requests they block.
    #[derive(Default)]
    #[non_exhaustive]
    pub struct ShowLocksResponse {
        1: default locks: Vec<ShowLocksResponseElement>,
    }
}
