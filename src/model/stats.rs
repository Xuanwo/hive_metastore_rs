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
//! branch: re-encoding scans the retained value against the active wire
//! budgets, and the serde `unknown` representation scans it against the
//! default budgets when it is read.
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

use crate::wire::{UnknownFields, thrift_struct, thrift_union};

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
    /// `union ColumnStatisticsData` from the Hive 4.0.0 IDL.
    ///
    /// A value holds exactly one branch. The branch fields are private:
    /// constructors ([`Self::boolean`], [`Self::long`], [`Self::double`],
    /// [`Self::string`], [`Self::binary`], [`Self::decimal`], [`Self::date`],
    /// [`Self::timestamp`]), read accessors ([`Self::as_boolean`] and the
    /// other `as_*` getters, plus the borrowed view [`Self::view`]), and
    /// branch-replacing write accessors ([`Self::set_boolean`] and the other
    /// `set_*` methods) enforce the single-branch invariant. There is no
    /// `Default` value: a union without a branch cannot be constructed and is
    /// rejected by the Thrift and serde decoders.
    ///
    /// A branch written by a newer Hive release is retained as its exact wire
    /// bytes and is re-emitted when no known branch is set, so an unknown
    /// statistics type survives a read/modify/write cycle. A value carrying an
    /// unknown branch has no known branch: every `as_*` accessor returns
    /// `None`, [`Self::view`] returns [`ColumnStatisticsDataRef::Unknown`],
    /// and the serde representation carries the retained branch under the
    /// `unknown` key after validating its declared wire type and payload
    /// against the default wire budgets.
    #[non_exhaustive]
    pub private union ColumnStatisticsData {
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

/// One column-statistics branch borrowed from a [`ColumnStatisticsData`].
///
/// [`ColumnStatisticsData::view`] returns the set known branch, or
/// [`Unknown`](Self::Unknown) when the value carries a branch this Hive 4.0.0
/// model does not know. The enum is `#[non_exhaustive]`; match it with a
/// wildcard arm so future branches stay non-breaking.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnStatisticsDataRef<'a> {
    /// Boolean statistics.
    Boolean(&'a BooleanColumnStatsData),
    /// Long (integer) statistics.
    Long(&'a LongColumnStatsData),
    /// Double (floating-point) statistics.
    Double(&'a DoubleColumnStatsData),
    /// String statistics.
    String(&'a StringColumnStatsData),
    /// Binary statistics.
    Binary(&'a BinaryColumnStatsData),
    /// Decimal statistics.
    Decimal(&'a DecimalColumnStatsData),
    /// Date statistics.
    Date(&'a DateColumnStatsData),
    /// Timestamp statistics.
    Timestamp(&'a TimestampColumnStatsData),
    /// A branch this Hive 4.0.0 model does not know.
    ///
    /// The exact wire bytes are retained and re-emitted by the Thrift codec.
    /// The serde representation carries them under the `unknown` key after
    /// validating the declared wire type and payload against the default wire
    /// budgets.
    Unknown,
}

impl ColumnStatisticsData {
    /// Creates a boolean statistics branch.
    pub fn boolean(value: BooleanColumnStatsData) -> Self {
        Self {
            boolean_stats: Some(value),
            ..Self::empty()
        }
    }

    /// Creates a long statistics branch.
    pub fn long(value: LongColumnStatsData) -> Self {
        Self {
            long_stats: Some(value),
            ..Self::empty()
        }
    }

    /// Creates a double statistics branch.
    pub fn double(value: DoubleColumnStatsData) -> Self {
        Self {
            double_stats: Some(value),
            ..Self::empty()
        }
    }

    /// Creates a string statistics branch.
    pub fn string(value: StringColumnStatsData) -> Self {
        Self {
            string_stats: Some(value),
            ..Self::empty()
        }
    }

    /// Creates a binary statistics branch.
    pub fn binary(value: BinaryColumnStatsData) -> Self {
        Self {
            binary_stats: Some(value),
            ..Self::empty()
        }
    }

    /// Creates a decimal statistics branch.
    pub fn decimal(value: DecimalColumnStatsData) -> Self {
        Self {
            decimal_stats: Some(value),
            ..Self::empty()
        }
    }

    /// Creates a date statistics branch.
    pub fn date(value: DateColumnStatsData) -> Self {
        Self {
            date_stats: Some(value),
            ..Self::empty()
        }
    }

    /// Creates a timestamp statistics branch.
    pub fn timestamp(value: TimestampColumnStatsData) -> Self {
        Self {
            timestamp_stats: Some(value),
            ..Self::empty()
        }
    }

    /// Returns the boolean statistics branch, if this value holds one.
    pub fn as_boolean(&self) -> Option<&BooleanColumnStatsData> {
        self.boolean_stats.as_ref()
    }

    /// Returns the long statistics branch, if this value holds one.
    pub fn as_long(&self) -> Option<&LongColumnStatsData> {
        self.long_stats.as_ref()
    }

    /// Returns the double statistics branch, if this value holds one.
    pub fn as_double(&self) -> Option<&DoubleColumnStatsData> {
        self.double_stats.as_ref()
    }

    /// Returns the string statistics branch, if this value holds one.
    pub fn as_string(&self) -> Option<&StringColumnStatsData> {
        self.string_stats.as_ref()
    }

    /// Returns the binary statistics branch, if this value holds one.
    pub fn as_binary(&self) -> Option<&BinaryColumnStatsData> {
        self.binary_stats.as_ref()
    }

    /// Returns the decimal statistics branch, if this value holds one.
    pub fn as_decimal(&self) -> Option<&DecimalColumnStatsData> {
        self.decimal_stats.as_ref()
    }

    /// Returns the date statistics branch, if this value holds one.
    pub fn as_date(&self) -> Option<&DateColumnStatsData> {
        self.date_stats.as_ref()
    }

    /// Returns the timestamp statistics branch, if this value holds one.
    pub fn as_timestamp(&self) -> Option<&TimestampColumnStatsData> {
        self.timestamp_stats.as_ref()
    }

    /// Returns a borrowed view of the single branch.
    ///
    /// A value carrying a retained unknown wire branch views as
    /// [`ColumnStatisticsDataRef::Unknown`].
    pub fn view(&self) -> ColumnStatisticsDataRef<'_> {
        if let Some(value) = &self.boolean_stats {
            return ColumnStatisticsDataRef::Boolean(value);
        }
        if let Some(value) = &self.long_stats {
            return ColumnStatisticsDataRef::Long(value);
        }
        if let Some(value) = &self.double_stats {
            return ColumnStatisticsDataRef::Double(value);
        }
        if let Some(value) = &self.string_stats {
            return ColumnStatisticsDataRef::String(value);
        }
        if let Some(value) = &self.binary_stats {
            return ColumnStatisticsDataRef::Binary(value);
        }
        if let Some(value) = &self.decimal_stats {
            return ColumnStatisticsDataRef::Decimal(value);
        }
        if let Some(value) = &self.date_stats {
            return ColumnStatisticsDataRef::Date(value);
        }
        if let Some(value) = &self.timestamp_stats {
            return ColumnStatisticsDataRef::Timestamp(value);
        }
        ColumnStatisticsDataRef::Unknown
    }

    /// Replaces the branch with boolean statistics.
    ///
    /// Drops any earlier known branch and any retained unknown wire branch,
    /// so the value holds exactly one branch afterwards.
    pub fn set_boolean(&mut self, value: BooleanColumnStatsData) {
        self.clear_known();
        self.boolean_stats = Some(value);
        self.unknown_fields.clear();
    }

    /// Replaces the branch with long statistics.
    ///
    /// Drops any earlier known branch and any retained unknown wire branch,
    /// so the value holds exactly one branch afterwards.
    pub fn set_long(&mut self, value: LongColumnStatsData) {
        self.clear_known();
        self.long_stats = Some(value);
        self.unknown_fields.clear();
    }

    /// Replaces the branch with double statistics.
    ///
    /// Drops any earlier known branch and any retained unknown wire branch,
    /// so the value holds exactly one branch afterwards.
    pub fn set_double(&mut self, value: DoubleColumnStatsData) {
        self.clear_known();
        self.double_stats = Some(value);
        self.unknown_fields.clear();
    }

    /// Replaces the branch with string statistics.
    ///
    /// Drops any earlier known branch and any retained unknown wire branch,
    /// so the value holds exactly one branch afterwards.
    pub fn set_string(&mut self, value: StringColumnStatsData) {
        self.clear_known();
        self.string_stats = Some(value);
        self.unknown_fields.clear();
    }

    /// Replaces the branch with binary statistics.
    ///
    /// Drops any earlier known branch and any retained unknown wire branch,
    /// so the value holds exactly one branch afterwards.
    pub fn set_binary(&mut self, value: BinaryColumnStatsData) {
        self.clear_known();
        self.binary_stats = Some(value);
        self.unknown_fields.clear();
    }

    /// Replaces the branch with decimal statistics.
    ///
    /// Drops any earlier known branch and any retained unknown wire branch,
    /// so the value holds exactly one branch afterwards.
    pub fn set_decimal(&mut self, value: DecimalColumnStatsData) {
        self.clear_known();
        self.decimal_stats = Some(value);
        self.unknown_fields.clear();
    }

    /// Replaces the branch with date statistics.
    ///
    /// Drops any earlier known branch and any retained unknown wire branch,
    /// so the value holds exactly one branch afterwards.
    pub fn set_date(&mut self, value: DateColumnStatsData) {
        self.clear_known();
        self.date_stats = Some(value);
        self.unknown_fields.clear();
    }

    /// Replaces the branch with timestamp statistics.
    ///
    /// Drops any earlier known branch and any retained unknown wire branch,
    /// so the value holds exactly one branch afterwards.
    pub fn set_timestamp(&mut self, value: TimestampColumnStatsData) {
        self.clear_known();
        self.timestamp_stats = Some(value);
        self.unknown_fields.clear();
    }

    fn empty() -> Self {
        Self {
            boolean_stats: None,
            long_stats: None,
            double_stats: None,
            string_stats: None,
            binary_stats: None,
            decimal_stats: None,
            date_stats: None,
            timestamp_stats: None,
            unknown_fields: UnknownFields::default(),
        }
    }

    #[cfg_attr(not(feature = "serde"), allow(dead_code))]
    fn from_unknown(unknown_fields: UnknownFields) -> Self {
        Self {
            boolean_stats: None,
            long_stats: None,
            double_stats: None,
            string_stats: None,
            binary_stats: None,
            decimal_stats: None,
            date_stats: None,
            timestamp_stats: None,
            unknown_fields,
        }
    }
}

thrift_struct! {
    /// `struct ColumnStatisticsObj` from the Hive 4.0.0 IDL.
    ///
    /// `stats_data` is always present: the Thrift decoder requires it, and the
    /// serde representation rejects a JSON/RON map that omits it, because no
    /// default union value exists.
    #[non_exhaustive]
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

/// Borrowed retained unknown branch for the `serde` representation.
///
/// `ColumnStatisticsData` is a single-branch union, so the unknown wire
/// branch is serialized as exactly one map entry under the `unknown` key,
/// with the retained field id, wire type name, and value bytes. The value
/// bytes are the payload captured by the Thrift decoder, without the field
/// header. Deserialization validates the declared wire type and payload with
/// the same scan applied when a retained value is re-encoded; the scan uses
/// the default wire budgets because serde carries no client configuration.
#[cfg(feature = "serde")]
#[derive(::serde::Serialize)]
struct UnknownUnionBranch<'a> {
    id: i16,
    #[serde(rename = "type")]
    ty: &'a str,
    value: &'a [u8],
}

/// Owned retained unknown branch read from the `serde` representation.
///
/// Shares the `serde` struct name with [`UnknownUnionBranch`] so named formats
/// such as RON can read back what the borrowed helper writes.
#[cfg(feature = "serde")]
#[derive(::serde::Deserialize)]
#[serde(rename = "UnknownUnionBranch")]
struct UnknownUnionBranchOwned {
    id: i16,
    #[serde(rename = "type")]
    ty: String,
    value: Vec<u8>,
}

#[cfg(feature = "serde")]
impl ::serde::Serialize for ColumnStatisticsData {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: ::serde::Serializer,
    {
        use ::serde::ser::SerializeMap;

        match self.view() {
            ColumnStatisticsDataRef::Boolean(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("boolean_stats", value)?;
                map.end()
            }
            ColumnStatisticsDataRef::Long(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("long_stats", value)?;
                map.end()
            }
            ColumnStatisticsDataRef::Double(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("double_stats", value)?;
                map.end()
            }
            ColumnStatisticsDataRef::String(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("string_stats", value)?;
                map.end()
            }
            ColumnStatisticsDataRef::Binary(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("binary_stats", value)?;
                map.end()
            }
            ColumnStatisticsDataRef::Decimal(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("decimal_stats", value)?;
                map.end()
            }
            ColumnStatisticsDataRef::Date(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("date_stats", value)?;
                map.end()
            }
            ColumnStatisticsDataRef::Timestamp(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("timestamp_stats", value)?;
                map.end()
            }
            ColumnStatisticsDataRef::Unknown => {
                let Some((id, ty, bytes)) = self.unknown_fields().single() else {
                    return Err(::serde::ser::Error::custom(
                        "a column-statistics union without a branch has no serde representation",
                    ));
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(
                    "unknown",
                    &UnknownUnionBranch {
                        id,
                        ty: ty.name(),
                        value: bytes,
                    },
                )?;
                map.end()
            }
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> ::serde::Deserialize<'de> for ColumnStatisticsData {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: ::serde::Deserializer<'de>,
    {
        struct ColumnStatisticsDataVisitor;

        impl<'de> ::serde::de::Visitor<'de> for ColumnStatisticsDataVisitor {
            type Value = ColumnStatisticsData;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(
                    "a map with exactly one column-statistics branch (a known \
                     branch name or `unknown`)",
                )
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: ::serde::de::MapAccess<'de>,
            {
                let mut branch = None;
                while let Some(key) = map.next_key::<String>()? {
                    if branch.is_some() {
                        return Err(::serde::de::Error::custom(
                            "ColumnStatisticsData must contain exactly one branch",
                        ));
                    }
                    branch = Some(match key.as_str() {
                        "boolean_stats" => ColumnStatisticsData::boolean(map.next_value()?),
                        "long_stats" => ColumnStatisticsData::long(map.next_value()?),
                        "double_stats" => ColumnStatisticsData::double(map.next_value()?),
                        "string_stats" => ColumnStatisticsData::string(map.next_value()?),
                        "binary_stats" => ColumnStatisticsData::binary(map.next_value()?),
                        "decimal_stats" => ColumnStatisticsData::decimal(map.next_value()?),
                        "date_stats" => ColumnStatisticsData::date(map.next_value()?),
                        "timestamp_stats" => ColumnStatisticsData::timestamp(map.next_value()?),
                        "unknown" => {
                            let wire: UnknownUnionBranchOwned = map.next_value()?;
                            let ty =
                                crate::wire::WireType::from_name(&wire.ty).ok_or_else(|| {
                                    ::serde::de::Error::custom(format_args!(
                                        "unknown column-statistics wire type {:?}",
                                        wire.ty
                                    ))
                                })?;
                            // An unknown branch must stay unknown after a wire round
                            // trip. A known branch id with its declared wire type
                            // would read back as that known branch (or fail when the
                            // payload does not decode as it), so reject it here.
                            if ColumnStatisticsData::is_known_branch(wire.id, ty) {
                                return Err(::serde::de::Error::custom(format_args!(
                                    "unknown column-statistics branch uses field id {} with \
                                     wire type {}, which reads back as a known branch",
                                    wire.id, ty
                                )));
                            }
                            // Validate the captured payload with the same wire scan
                            // applied when a retained value is re-encoded: the value
                            // must be complete, fit the default budgets, and contain
                            // no trailing bytes. It is a field value inside the
                            // union struct, so the scan starts at depth 1.
                            crate::wire::check_preserved_value(
                                ty,
                                &wire.value,
                                crate::wire::WireConfig::default(),
                                1,
                            )
                            .map_err(::serde::de::Error::custom)?;
                            let mut unknown = UnknownFields::default();
                            unknown
                                .insert(wire.id, ty, wire.value)
                                .map_err(::serde::de::Error::custom)?;
                            ColumnStatisticsData::from_unknown(unknown)
                        }
                        other => {
                            return Err(::serde::de::Error::unknown_field(
                                other,
                                &[
                                    "boolean_stats",
                                    "long_stats",
                                    "double_stats",
                                    "string_stats",
                                    "binary_stats",
                                    "decimal_stats",
                                    "date_stats",
                                    "timestamp_stats",
                                    "unknown",
                                ],
                            ));
                        }
                    });
                }
                branch.ok_or_else(|| {
                    ::serde::de::Error::custom(
                        "ColumnStatisticsData must contain exactly one branch",
                    )
                })
            }
        }

        deserializer.deserialize_map(ColumnStatisticsDataVisitor)
    }
}

#[cfg(feature = "serde")]
impl ::serde::Serialize for ColumnStatisticsObj {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: ::serde::Serializer,
    {
        use ::serde::ser::SerializeStruct;

        let mut obj = serializer.serialize_struct("ColumnStatisticsObj", 3)?;
        obj.serialize_field("col_name", &self.col_name)?;
        obj.serialize_field("col_type", &self.col_type)?;
        obj.serialize_field("stats_data", &self.stats_data)?;
        obj.end()
    }
}

#[cfg(feature = "serde")]
impl<'de> ::serde::Deserialize<'de> for ColumnStatisticsObj {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: ::serde::Deserializer<'de>,
    {
        struct ColumnStatisticsObjVisitor;

        impl<'de> ::serde::de::Visitor<'de> for ColumnStatisticsObjVisitor {
            type Value = ColumnStatisticsObj;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter
                    .write_str("a column statistics object with col_name, col_type, and stats_data")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: ::serde::de::MapAccess<'de>,
            {
                let mut col_name = None;
                let mut col_type = None;
                let mut stats_data = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "col_name" => col_name = Some(map.next_value()?),
                        "col_type" => col_type = Some(map.next_value()?),
                        "stats_data" => stats_data = Some(map.next_value()?),
                        // The derived representation defaults absent fields but
                        // ignores unknown keys; keep that behavior here.
                        _ => {
                            map.next_value::<::serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(ColumnStatisticsObj {
                    col_name: col_name.unwrap_or_default(),
                    col_type: col_type.unwrap_or_default(),
                    stats_data: stats_data
                        .ok_or_else(|| ::serde::de::Error::missing_field("stats_data"))?,
                    unknown_fields: UnknownFields::default(),
                })
            }
        }

        deserializer.deserialize_struct(
            "ColumnStatisticsObj",
            &["col_name", "col_type", "stats_data"],
            ColumnStatisticsObjVisitor,
        )
    }
}

#[cfg(test)]
mod tests;
