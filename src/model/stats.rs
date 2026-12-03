//! Table and column statistics models.
//!
//! Hive keeps two different kinds of statistics:
//!
//! - **Basic table and partition statistics** are ordinary key-value entries
//!   in [`Table::parameters`](crate::model::Table::parameters) or
//!   [`Partition::parameters`](crate::model::Partition::parameters), such as
//!   `numRows`, `totalSize`, `rawDataSize`, `numFiles`, and
//!   `COLUMN_STATS_ACCURATE`.
//! - **Column statistics** are the typed per-column values in this module:
//!   null counts, distinct-value counts, low/high values, and optional
//!   bit-vector or histogram payloads. They are stored separately by HMS and
//!   have their own read, update, and delete RPCs.
//!
//! The two are not interchangeable. Updating column statistics does not
//! replace the basic-statistics parameters, and changing a basic-statistics
//! parameter does not create a [`ColumnStatistics`] record. Hive does update
//! the bookkeeping parameter `COLUMN_STATS_ACCURATE` on the table or
//! partition when column statistics change; that parameter describes whether
//! the stored statistics are usable, so callers should not treat it as their
//! own basic-statistics value.
//!
//! # Hive 3.x and 4.x wire differences
//!
//! The models follow the pinned Hive 4.0.0 IDL. Hive 3.1.3 defines the same
//! column-statistics structs through field 7 of [`ColumnStatisticsData`], so
//! Hive 3 values decode without loss. Hive 4 adds:
//!
//! - [`TimestampColumnStatsData`] as union branch 8,
//! - `isStatsCompliant` field 3 and `engine` field 4 on
//!   [`ColumnStatistics`],
//! - `writeId`, `validWriteIdList`, and `engine` on
//!   [`SetPartitionsStatsRequest`],
//! - `validWriteIdList`, `engine`, and `id` on [`TableStatsRequest`],
//! - `validWriteIdList` and `engine` on [`PartitionsStatsRequest`],
//! - `isStatsCompliant` on the result structs.
//!
//! Hive 3 leaves the Hive 4-only optional fields unset. The RPC methods
//! document which Hive 4 features have a safe Hive 3 equivalent and which
//! return [`Unsupported`] instead of
//! silently dropping a precondition.
//!
//! Unknown fields and unknown [`ColumnStatisticsData`] branches are retained
//! as exact wire bytes by the generated codecs. A statistics object read from
//! a server that uses a newer branch can be written back without losing that
//! branch.
//!
//! # RPC downgrade policy
//!
//! | RPC family | Hive 2.3 / 3.x | Hive 4.x |
//! | --- | --- | --- |
//! | Legacy single-column reads | Supported. | Supported, but always reads the `hive` engine. |
//! | `get_table_statistics_req` / `get_partitions_statistics_req` | Supported without `engine` or `validWriteIdList`; a scoped request returns [`Unsupported`] instead of being sent. | Supported, including `engine` and `validWriteIdList`. |
//! | Legacy updates | Supported without an engine; an explicit engine returns [`Unsupported`]. | The inner [`ColumnStatistics::engine`] selects the row, defaulting to Hive's `hive` engine when absent. The RPC carries no write id; for a transactional table the server's outcome depends on `HIVE_TXN_STATS_ENABLED` and the current `COLUMN_STATS_ACCURATE` state. |
//! | `update_*_column_statistics_req` | Not implemented, so the client returns [`Unsupported`]; it never falls back to a legacy update that would drop the precondition. | Supported with `writeId`, `validWriteIdList`, and an engine selected by the inner statistics object or the request builder. |
//! | Deletes | Supported without an engine; an explicit engine returns [`Unsupported`]. | The `engine` argument selects a row. `None` omits the predicate, which is only unambiguous when the column has one engine row; multiple rows make Hive reject the delete. Transactional tables are rejected by HMS because the RPC has no write id. |
//!
//! The Hive 4 `writeId`/`validWriteIdList` fields are modelled and validated,
//! but the real-server behavior suite covers them only on non-transactional
//! tables. It does not claim ACID snapshot visibility or transactional stats
//! mutation coverage. A legacy update has no write id; Hive may accept it
//! while invalidating basic statistics, or reject it once transactional
//! verification requires the missing write state.

use std::collections::BTreeMap;

use crate::wire::{thrift_struct, thrift_union};

thrift_struct! {
    serde
    /// `struct BooleanColumnStatsData` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct BooleanColumnStatsData {
        1: required num_trues: i64,
        2: required num_falses: i64,
        3: required num_nulls: i64,
        4: optional_binary bit_vectors: Vec<u8>,
    }
}

impl BooleanColumnStatsData {
    /// Creates boolean column statistics without bit vectors.
    pub fn new(num_trues: i64, num_falses: i64, num_nulls: i64) -> Self {
        Self {
            num_trues,
            num_falses,
            num_nulls,
            bit_vectors: None,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct DoubleColumnStatsData` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 defines fields 1 through 5; field 6 (`histogram`) is a
    /// Hive 4 addition.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct DoubleColumnStatsData {
        1: optional low_value: f64,
        2: optional high_value: f64,
        3: required num_nulls: i64,
        4: required num_dvs: i64,
        5: optional_binary bit_vectors: Vec<u8>,
        6: optional_binary histogram: Vec<u8>,
    }
}

impl DoubleColumnStatsData {
    /// Creates double column statistics without bounds or payloads.
    pub fn new(num_nulls: i64, num_dvs: i64) -> Self {
        Self {
            num_nulls,
            num_dvs,
            ..Self::default()
        }
    }
}

thrift_struct! {
    serde
    /// `struct LongColumnStatsData` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 defines fields 1 through 5; field 6 (`histogram`) is a
    /// Hive 4 addition.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct LongColumnStatsData {
        1: optional low_value: i64,
        2: optional high_value: i64,
        3: required num_nulls: i64,
        4: required num_dvs: i64,
        5: optional_binary bit_vectors: Vec<u8>,
        6: optional_binary histogram: Vec<u8>,
    }
}

impl LongColumnStatsData {
    /// Creates long column statistics without bounds or payloads.
    pub fn new(num_nulls: i64, num_dvs: i64) -> Self {
        Self {
            num_nulls,
            num_dvs,
            ..Self::default()
        }
    }
}

thrift_struct! {
    serde
    /// `struct StringColumnStatsData` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct StringColumnStatsData {
        1: required max_col_len: i64,
        2: required avg_col_len: f64,
        3: required num_nulls: i64,
        4: required num_dvs: i64,
        5: optional_binary bit_vectors: Vec<u8>,
    }
}

impl StringColumnStatsData {
    /// Creates string column statistics without bit vectors.
    pub fn new(max_col_len: i64, avg_col_len: f64, num_nulls: i64, num_dvs: i64) -> Self {
        Self {
            max_col_len,
            avg_col_len,
            num_nulls,
            num_dvs,
            bit_vectors: None,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct BinaryColumnStatsData` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct BinaryColumnStatsData {
        1: required max_col_len: i64,
        2: required avg_col_len: f64,
        3: required num_nulls: i64,
        4: optional_binary bit_vectors: Vec<u8>,
    }
}

impl BinaryColumnStatsData {
    /// Creates binary column statistics without bit vectors.
    pub fn new(max_col_len: i64, avg_col_len: f64, num_nulls: i64) -> Self {
        Self {
            max_col_len,
            avg_col_len,
            num_nulls,
            bit_vectors: None,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct Decimal` from the Hive 4.0.0 IDL.
    ///
    /// The IDL declares field 3 (`scale`) before field 1 (`unscaled`). The
    /// wire codec keeps fields in ascending id order, so the Rust fields are
    /// declared as 1 then 3.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct Decimal {
        1: required_binary unscaled: Vec<u8>,
        3: required scale: i16,
    }
}

impl Decimal {
    /// Creates a decimal value from its unscaled big-endian bytes and scale.
    pub fn new(scale: i16, unscaled: impl Into<Vec<u8>>) -> Self {
        Self {
            unscaled: unscaled.into(),
            scale,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct DecimalColumnStatsData` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 defines fields 1 through 5; field 6 (`histogram`) is a
    /// Hive 4 addition.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct DecimalColumnStatsData {
        1: optional low_value: Decimal,
        2: optional high_value: Decimal,
        3: required num_nulls: i64,
        4: required num_dvs: i64,
        5: optional_binary bit_vectors: Vec<u8>,
        6: optional_binary histogram: Vec<u8>,
    }
}

impl DecimalColumnStatsData {
    /// Creates decimal column statistics without bounds or payloads.
    pub fn new(num_nulls: i64, num_dvs: i64) -> Self {
        Self {
            num_nulls,
            num_dvs,
            ..Self::default()
        }
    }
}

thrift_struct! {
    serde
    /// `struct Date` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct Date {
        1: required days_since_epoch: i64,
    }
}

impl Date {
    /// Creates a date value as days since the Unix epoch.
    pub fn new(days_since_epoch: i64) -> Self {
        Self {
            days_since_epoch,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct DateColumnStatsData` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 defines fields 1 through 5; field 6 (`histogram`) is a
    /// Hive 4 addition.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct DateColumnStatsData {
        1: optional low_value: Date,
        2: optional high_value: Date,
        3: required num_nulls: i64,
        4: required num_dvs: i64,
        5: optional_binary bit_vectors: Vec<u8>,
        6: optional_binary histogram: Vec<u8>,
    }
}

impl DateColumnStatsData {
    /// Creates date column statistics without bounds or payloads.
    pub fn new(num_nulls: i64, num_dvs: i64) -> Self {
        Self {
            num_nulls,
            num_dvs,
            ..Self::default()
        }
    }
}

thrift_struct! {
    serde
    /// `struct Timestamp` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct Timestamp {
        1: required seconds_since_epoch: i64,
    }
}

impl Timestamp {
    /// Creates a timestamp value as seconds since the Unix epoch.
    pub fn new(seconds_since_epoch: i64) -> Self {
        Self {
            seconds_since_epoch,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct TimestampColumnStatsData` from the Hive 4.0.0 IDL.
    ///
    /// This branch was added in Hive 4. Hive 3.1.3 has no union branch for it.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct TimestampColumnStatsData {
        1: optional low_value: Timestamp,
        2: optional high_value: Timestamp,
        3: required num_nulls: i64,
        4: required num_dvs: i64,
        5: optional_binary bit_vectors: Vec<u8>,
        6: optional_binary histogram: Vec<u8>,
    }
}

impl TimestampColumnStatsData {
    /// Creates timestamp column statistics without bounds or payloads.
    pub fn new(num_nulls: i64, num_dvs: i64) -> Self {
        Self {
            num_nulls,
            num_dvs,
            ..Self::default()
        }
    }
}

thrift_union! {
    serde
    /// `union ColumnStatisticsData` from the Hive 4.0.0 IDL.
    ///
    /// Exactly one branch is encoded. A branch written by a newer Hive release
    /// is retained as its exact wire bytes and is re-emitted when no known
    /// branch is set, so an unknown statistics type survives a read/modify/
    /// write cycle.
    #[non_exhaustive]
    #[derive(Default)]
    pub union ColumnStatisticsData {
        1: optional boolean_stats: BooleanColumnStatsData,
        2: optional long_stats: LongColumnStatsData,
        3: optional double_stats: DoubleColumnStatsData,
        4: optional string_stats: StringColumnStatsData,
        5: optional binary_stats: BinaryColumnStatsData,
        6: optional decimal_stats: DecimalColumnStatsData,
        7: optional date_stats: DateColumnStatsData,
        8: optional timestamp_stats: TimestampColumnStatsData,
    }
}

impl ColumnStatisticsData {
    /// Creates a boolean statistics branch.
    pub fn boolean(value: BooleanColumnStatsData) -> Self {
        Self {
            boolean_stats: Some(value),
            ..Self::default()
        }
    }

    /// Creates a long statistics branch.
    pub fn long(value: LongColumnStatsData) -> Self {
        Self {
            long_stats: Some(value),
            ..Self::default()
        }
    }

    /// Creates a double statistics branch.
    pub fn double(value: DoubleColumnStatsData) -> Self {
        Self {
            double_stats: Some(value),
            ..Self::default()
        }
    }

    /// Creates a string statistics branch.
    pub fn string(value: StringColumnStatsData) -> Self {
        Self {
            string_stats: Some(value),
            ..Self::default()
        }
    }

    /// Creates a binary statistics branch.
    pub fn binary(value: BinaryColumnStatsData) -> Self {
        Self {
            binary_stats: Some(value),
            ..Self::default()
        }
    }

    /// Creates a decimal statistics branch.
    pub fn decimal(value: DecimalColumnStatsData) -> Self {
        Self {
            decimal_stats: Some(value),
            ..Self::default()
        }
    }

    /// Creates a date statistics branch.
    pub fn date(value: DateColumnStatsData) -> Self {
        Self {
            date_stats: Some(value),
            ..Self::default()
        }
    }

    /// Creates a timestamp statistics branch.
    pub fn timestamp(value: TimestampColumnStatsData) -> Self {
        Self {
            timestamp_stats: Some(value),
            ..Self::default()
        }
    }
}

thrift_struct! {
    serde
    /// `struct ColumnStatisticsObj` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct ColumnStatisticsObj {
        1: required col_name: String,
        2: required col_type: String,
        3: required stats_data: ColumnStatisticsData,
    }
}

impl ColumnStatisticsObj {
    /// Creates one column's statistics.
    pub fn new(
        col_name: impl Into<String>,
        col_type: impl Into<String>,
        stats_data: ColumnStatisticsData,
    ) -> Self {
        Self {
            col_name: col_name.into(),
            col_type: col_type.into(),
            stats_data,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct ColumnStatisticsDesc` from the Hive 4.0.0 IDL.
    ///
    /// `part_name` is absent for table-level statistics and present for
    /// partition-level statistics. `cat_name` exists in Hive 2.3, 3.x, and
    /// 4.x, but Hive 2.3 does not route a non-default catalog.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct ColumnStatisticsDesc {
        1: required is_tbl_level: bool,
        2: required db_name: String,
        3: required table_name: String,
        4: optional part_name: String,
        5: optional last_analyzed: i64,
        6: optional cat_name: String,
    }
}

impl ColumnStatisticsDesc {
    /// Creates a table-level statistics descriptor.
    pub fn table(db_name: impl Into<String>, table_name: impl Into<String>) -> Self {
        Self {
            is_tbl_level: true,
            db_name: db_name.into(),
            table_name: table_name.into(),
            ..Self::default()
        }
    }

    /// Creates a partition-level statistics descriptor.
    pub fn partition(
        db_name: impl Into<String>,
        table_name: impl Into<String>,
        part_name: impl Into<String>,
    ) -> Self {
        Self {
            is_tbl_level: false,
            db_name: db_name.into(),
            table_name: table_name.into(),
            part_name: Some(part_name.into()),
            ..Self::default()
        }
    }

    /// Sets the analysis timestamp in seconds since the Unix epoch.
    pub fn last_analyzed(mut self, value: i64) -> Self {
        self.last_analyzed = Some(value);
        self
    }

    /// Sets the catalog name.
    pub fn cat_name(mut self, value: impl Into<String>) -> Self {
        self.cat_name = Some(value.into());
        self
    }
}

thrift_struct! {
    serde
    /// `struct ColumnStatistics` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 defines fields 1 and 2 only. `is_stats_compliant` and
    /// `engine` are Hive 4 additions and stay `None` after reading from Hive 3.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct ColumnStatistics {
        1: required stats_desc: ColumnStatisticsDesc,
        2: required stats_obj: Vec<ColumnStatisticsObj>,
        3: optional is_stats_compliant: bool,
        4: optional engine: String,
    }
}

impl ColumnStatistics {
    /// Creates a statistics builder for `stats_desc`.
    ///
    /// ```
    /// use hive_metastore::model::{
    ///     ColumnStatistics, ColumnStatisticsData, ColumnStatisticsDesc, ColumnStatisticsObj,
    ///     LongColumnStatsData,
    /// };
    ///
    /// let stats = ColumnStatistics::builder(ColumnStatisticsDesc::table("analytics", "events"))
    ///     .stat(ColumnStatisticsObj::new(
    ///         "id",
    ///         "bigint",
    ///         ColumnStatisticsData::long(LongColumnStatsData::new(0, 128)),
    ///     ))
    ///     .build();
    /// assert!(!stats.is_partition_level());
    /// assert_eq!(stats.stats_obj.len(), 1);
    /// ```
    pub fn builder(stats_desc: ColumnStatisticsDesc) -> ColumnStatisticsBuilder {
        ColumnStatisticsBuilder {
            value: Self {
                stats_desc,
                ..Self::default()
            },
        }
    }

    /// Returns `true` when this object describes partition-level statistics.
    pub fn is_partition_level(&self) -> bool {
        !self.stats_desc.is_tbl_level
    }
}

/// Builder for [`ColumnStatistics`].
#[derive(Clone, Debug)]
pub struct ColumnStatisticsBuilder {
    value: ColumnStatistics,
}

impl ColumnStatisticsBuilder {
    /// Returns the statistics object.
    pub fn build(self) -> ColumnStatistics {
        self.value
    }

    /// Appends one column statistics object.
    pub fn stat(mut self, value: ColumnStatisticsObj) -> Self {
        self.value.stats_obj.push(value);
        self
    }

    /// Replaces all column statistics objects.
    pub fn stats(mut self, value: impl IntoIterator<Item = ColumnStatisticsObj>) -> Self {
        self.value.stats_obj = value.into_iter().collect();
        self
    }

    /// Sets the Hive 4 statistics-compliance flag.
    pub fn is_stats_compliant(mut self, value: bool) -> Self {
        self.value.is_stats_compliant = Some(value);
        self
    }

    /// Clears the optional Hive 4 statistics-compliance flag.
    pub fn clear_is_stats_compliant(mut self) -> Self {
        self.value.is_stats_compliant = None;
        self
    }

    /// Sets the Hive 4 engine name, for example `hive` or `spark`.
    pub fn engine(mut self, value: impl Into<String>) -> Self {
        self.value.engine = Some(value.into());
        self
    }

    /// Clears the optional Hive 4 engine name.
    pub fn clear_engine(mut self) -> Self {
        self.value.engine = None;
        self
    }
}

thrift_struct! {
    serde
    /// `struct TableStatsRequest` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 defines fields 1 through 4. Fields 5 through 7 are Hive 4
    /// additions. The client rejects a Hive 3 request that sets `engine` or
    /// `valid_write_id_list` instead of sending fields the server would
    /// ignore.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct TableStatsRequest {
        1: required db_name: String,
        2: required tbl_name: String,
        3: required col_names: Vec<String>,
        4: optional cat_name: String,
        5: optional valid_write_id_list: String,
        6: optional engine: String,
        7: optional id: i64,
    }
}

impl TableStatsRequest {
    /// Creates a request for the named columns on one table.
    pub fn new(
        db_name: impl Into<String>,
        tbl_name: impl Into<String>,
        col_names: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            db_name: db_name.into(),
            tbl_name: tbl_name.into(),
            col_names: col_names.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Sets the catalog name.
    pub fn cat_name(mut self, value: impl Into<String>) -> Self {
        self.cat_name = Some(value.into());
        self
    }

    /// Sets the Hive 4 valid write id list used for snapshot filtering.
    pub fn valid_write_id_list(mut self, value: impl Into<String>) -> Self {
        self.valid_write_id_list = Some(value.into());
        self
    }

    /// Sets the Hive 4 engine name whose statistics should be read.
    pub fn engine(mut self, value: impl Into<String>) -> Self {
        self.engine = Some(value.into());
        self
    }

    /// Sets the Hive 4 table id.
    pub fn id(mut self, value: i64) -> Self {
        self.id = Some(value);
        self
    }
}

thrift_struct! {
    serde
    /// `struct TableStatsResult` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 returns only field 1. `is_stats_compliant` is a Hive 4
    /// addition.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct TableStatsResult {
        1: required table_stats: Vec<ColumnStatisticsObj>,
        2: optional is_stats_compliant: bool,
    }
}

impl TableStatsResult {
    /// Creates a result containing `table_stats`.
    pub fn new(table_stats: impl IntoIterator<Item = ColumnStatisticsObj>) -> Self {
        Self {
            table_stats: table_stats.into_iter().collect(),
            ..Self::default()
        }
    }
}

thrift_struct! {
    serde
    /// `struct PartitionsStatsRequest` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 defines fields 1 through 5. Fields 6 and 7 are Hive 4
    /// additions. The client rejects a Hive 3 request that sets `engine` or
    /// `valid_write_id_list` instead of sending fields the server would
    /// ignore.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct PartitionsStatsRequest {
        1: required db_name: String,
        2: required tbl_name: String,
        3: required col_names: Vec<String>,
        4: required part_names: Vec<String>,
        5: optional cat_name: String,
        6: optional valid_write_id_list: String,
        7: optional engine: String,
    }
}

impl PartitionsStatsRequest {
    /// Creates a request for the named columns on the named partitions.
    pub fn new(
        db_name: impl Into<String>,
        tbl_name: impl Into<String>,
        col_names: impl IntoIterator<Item = impl Into<String>>,
        part_names: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            db_name: db_name.into(),
            tbl_name: tbl_name.into(),
            col_names: col_names.into_iter().map(Into::into).collect(),
            part_names: part_names.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Sets the catalog name.
    pub fn cat_name(mut self, value: impl Into<String>) -> Self {
        self.cat_name = Some(value.into());
        self
    }

    /// Sets the Hive 4 valid write id list used for snapshot filtering.
    pub fn valid_write_id_list(mut self, value: impl Into<String>) -> Self {
        self.valid_write_id_list = Some(value.into());
        self
    }

    /// Sets the Hive 4 engine name whose statistics should be read.
    pub fn engine(mut self, value: impl Into<String>) -> Self {
        self.engine = Some(value.into());
        self
    }
}

thrift_struct! {
    serde
    /// `struct PartitionsStatsResult` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 returns only field 1. `is_stats_compliant` is a Hive 4
    /// addition.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct PartitionsStatsResult {
        1: required part_stats: BTreeMap<String, Vec<ColumnStatisticsObj>>,
        2: optional is_stats_compliant: bool,
    }
}

impl PartitionsStatsResult {
    /// Creates a result containing `part_stats`.
    ///
    /// Duplicate partition names are inserted in iteration order, so the last
    /// value wins, matching map decoding.
    pub fn new<K>(entries: impl IntoIterator<Item = (K, Vec<ColumnStatisticsObj>)>) -> Self
    where
        K: Into<String>,
    {
        let mut part_stats = BTreeMap::new();
        for (partition, stats) in entries {
            part_stats.insert(partition.into(), stats);
        }
        Self {
            part_stats,
            ..Self::default()
        }
    }
}

thrift_struct! {
    serde
    /// `struct SetPartitionsStatsRequest` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.1.3 defines fields 1 and 2 only. Fields 3 through 5 carry the
    /// Hive 4 transactional precondition and engine; sending them to Hive 3
    /// would silently drop the precondition, so the client refuses to call the
    /// Hive 4-only `update_*_column_statistics_req` RPCs on an older server.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct SetPartitionsStatsRequest {
        1: required col_stats: Vec<ColumnStatistics>,
        2: optional need_merge: bool,
        3: optional write_id: i64,
        4: optional valid_write_id_list: String,
        5: optional engine: String,
    }
}

impl SetPartitionsStatsRequest {
    /// Creates a request containing one statistics object.
    ///
    /// The Hive 4 `update_*_column_statistics_req` RPCs accept exactly one
    /// object; use [`Self::from_stats`] for the same shape from a list.
    pub fn new(stats: ColumnStatistics) -> Self {
        Self {
            col_stats: vec![stats],
            ..Self::default()
        }
    }

    /// Creates a request containing `stats`.
    pub fn from_stats(stats: impl IntoIterator<Item = ColumnStatistics>) -> Self {
        Self {
            col_stats: stats.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Sets whether Hive should merge the values with existing statistics.
    ///
    /// The non-aggregate `update_*_column_statistics_req` RPCs reject merging.
    pub fn need_merge(mut self, value: bool) -> Self {
        self.need_merge = Some(value);
        self
    }

    /// Sets the Hive 4 transactional write id.
    pub fn write_id(mut self, value: i64) -> Self {
        self.write_id = Some(value);
        self
    }

    /// Sets the Hive 4 valid write id list.
    pub fn valid_write_id_list(mut self, value: impl Into<String>) -> Self {
        self.valid_write_id_list = Some(value.into());
        self
    }

    /// Sets the Hive 4 engine name whose statistics should be written.
    ///
    /// Hive's update handler stores the engine from each inner
    /// [`ColumnStatistics::engine`]. The update methods apply this request
    /// value to inner objects that omit an engine, and reject a request whose
    /// outer and inner engines disagree.
    pub fn engine(mut self, value: impl Into<String>) -> Self {
        self.engine = Some(value.into());
        self
    }
}

thrift_struct! {
    serde
    /// `struct SetPartitionsStatsResponse` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct SetPartitionsStatsResponse {
        1: required result: bool,
    }
}

impl SetPartitionsStatsResponse {
    /// Creates a response carrying the server's result flag.
    pub fn new(result: bool) -> Self {
        Self {
            result,
            unknown_fields: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests;
