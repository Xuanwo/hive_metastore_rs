//! Public Hive Metastore domain models.
//!
//! The models in this module map to `hive_metastore.thrift` from Apache Hive
//! 4.0.0 (`rel/release-4.0.0`). Field ids and names follow that IDL so objects
//! read from Hive 3.x and Hive 4.x can be written back without renumbering.
//! [`Catalog`] is available from Hive 3.1.3 and uses the Hive 4 optional
//! `create_time` field.
//!
//! # Field preservation
//!
//! Model structs derive `Clone`, `Debug`, `PartialEq` and `Default`, except
//! the column-statistics pair [`ColumnStatisticsData`] and
//! [`ColumnStatisticsObj`]: the union holds exactly one branch and has no valid
//! default value, its branch fields are private, and the object's required
//! `stats_data` field therefore has no default either. The union is built and
//! inspected through constructors and accessors instead. Other models keep
//! public fields so a caller can mutate an object read from HMS in place:
//!
//! ```no_run
//! # async fn example(client: &hive_metastore::Client) -> Result<(), hive_metastore::Error> {
//! let mut database = client.get_database("analytics").await?;
//! database.parameters.insert("owner".to_owned(), "data-platform".to_owned());
//! client.alter_database("analytics", &database).await?;
//! # Ok(())
//! # }
//! ```
//!
//! Fields defined by the pinned IDL but not modelled here are retained as
//! exact wire bytes and re-emitted on the next encode. This keeps fields added
//! by a different Hive release intact across a read/modify/write cycle. Known
//! optional fields retain `None` (absent) versus `Some(default)` (explicitly
//! encoded) across the same cycle.
//!
//! [`Partition`] follows the same rule. Its Hive 4 column-statistics and
//! file-metadata fields are owned by the statistics API rather than by a
//! partition edit, so they stay as unknown bytes and a partition edit cannot
//! drop statistics written by another client.
//!
//! Some IDL fields use Thrift's default requiredness but are omitted by Hive
//! in practice: [`Database::description`], [`FieldSchema::comment`], and
//! [`Table::view_original_text`]/[`Table::view_expanded_text`]. They are
//! exposed as `Option` so an absent value is not rewritten as an empty string
//! during a parameter-only edit. Fields that HMS always populates and requires
//! semantically still decode to their default value when absent.
//!
//! [`Database::location_uri`], [`StorageDescriptor::location`], and
//! [`SerDeInfo::name`] are also `Option` although the IDL gives them default
//! requiredness, because callers and servers omit them in practice: a database
//! can have no explicit location, a physical table or partition can omit the
//! location for the IDL default, a virtual view can keep it absent, and
//! serializer metadata can name only the serialization library. `None` omits
//! the field and lets HMS or the catalog choose the database location; HMS may
//! also leave the serializer name absent. `Some("")` remains an explicit empty
//! value.
//!
//! Models are `#[non_exhaustive]`, so downstream code constructs them through
//! `Default` (where implemented) or the `builder()` helpers on [`Catalog`],
//! [`Database`], [`Table`], [`StorageDescriptor`], [`Partition`], and
//! [`AlterTableRequest`], then mutates public fields. [`ColumnStatisticsData`]
//! has neither a default value nor a builder: use its branch constructors and
//! write accessors.
//!
//! Map and set fields use [`std::collections::BTreeMap`] and
//! [`std::collections::BTreeSet`], so iteration and encoding are deterministic.
//! Thrift `binary` fields expose `Vec<u8>`; a Thrift `list<byte>` remains
//! `Vec<i8>` and uses the list wire type. This keeps the two wire shapes
//! distinct while leaving the public API on standard library types.
//!
//! # Serde
//!
//! With the `serde` feature, every public model in this module implements
//! `Serialize` and `Deserialize`. The representation uses Rust field and enum
//! variant names, not the Thrift wire form, and covers modelled fields only:
//! retained struct `unknown_fields` bytes are skipped. [`ColumnStatisticsData`]
//! is the exception: its value is a single union branch, so a retained unknown
//! branch is represented explicitly under the `unknown` key instead of being
//! dropped.
//!
//! Serde deserialization defaults every absent field, including fields the
//! Thrift IDL marks `required`, except [`ColumnStatisticsObj::stats_data`].
//! That field is required because an empty [`ColumnStatisticsData`] union has
//! no valid default. The Thrift decoder is stricter: it rejects a missing
//! `required` field, defaults an absent `default` field, and leaves an absent
//! `optional` field as `None`. A partial serde document can still produce a
//! model that does not satisfy an RPC's semantic requirements; fill required
//! fields before encoding it. This difference is intentional: serde is for
//! application persistence and inspection, while the typed client keeps the
//! stricter Thrift contract.
//!
//! Unknown-field preservation belongs to the Thrift read/modify/write path.
//! A serde round trip intentionally cannot carry struct fields this model does
//! not know, because those bytes have no application-facing representation.
//! The retained unknown branch of [`ColumnStatisticsData`] is the exception:
//! it round-trips under `unknown` so an unknown statistics payload is never
//! mistaken for an empty default. Use the typed client to read and write an
//! object whose struct-level unknown fields must survive. A format that cannot
//! represent a map key type, such as JSON with [`SkewedInfo`]'s `Vec<String>`
//! keys, returns a serialization error instead of changing the model.

mod alter;
mod catalog;
mod common;
mod database;
mod exceptions;
mod partition;
mod stats;
mod storage;
mod table;

#[cfg(test)]
mod tests;

pub use alter::{AlterTableRequest, AlterTableRequestBuilder, EnvironmentContext};
pub use catalog::{Catalog, CatalogBuilder, DEFAULT_CATALOG_NAME};
pub use common::{
    DatabaseType, FieldSchema, Order, PrincipalPrivilegeSet, PrincipalType, PrivilegeGrantInfo,
    SerDeInfo, SkewedInfo,
};
pub use database::{Database, DatabaseBuilder};
pub use partition::{Partition, PartitionBuilder};
pub use stats::{
    BinaryColumnStatsData, BooleanColumnStatsData, ColumnStatistics, ColumnStatisticsBuilder,
    ColumnStatisticsData, ColumnStatisticsDataRef, ColumnStatisticsDesc, ColumnStatisticsObj, Date,
    DateColumnStatsData, Decimal, DecimalColumnStatsData, DoubleColumnStatsData,
    LongColumnStatsData, PartitionsStatsRequest, PartitionsStatsResult, SetPartitionsStatsRequest,
    SetPartitionsStatsResponse, StringColumnStatsData, TableStatsRequest, TableStatsResult,
    Timestamp, TimestampColumnStatsData,
};
pub use storage::{StorageDescriptor, StorageDescriptorBuilder};
pub use table::{Table, TableBuilder};

pub(crate) use alter::AlterTableResponse;

pub(crate) use exceptions::{
    AlreadyExistsException, InvalidInputException, InvalidObjectException,
    InvalidOperationException, MetaException, NoSuchObjectException, UnknownDbException,
};
