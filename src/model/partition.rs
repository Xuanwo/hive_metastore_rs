//! Partition model.

use std::collections::BTreeMap;

use crate::model::{PrincipalPrivilegeSet, StorageDescriptor};
use crate::wire::thrift_struct;

thrift_struct! {
    serde
    /// `struct Partition` from the Hive 4.0.0 IDL.
    ///
    /// The fields needed to create, read, alter, and drop a partition are
    /// modelled explicitly. Hive 4 fields 12 (`colStats`) and 13
    /// (`fileMetadata`) are deliberately not modelled yet; they are retained
    /// as exact unknown bytes so a read/modify/write cycle does not drop them.
    /// Column statistics are owned by the statistics API, not by a partition
    /// edit.
    ///
    /// Field 9 (`catName`) is present in the Hive 2.3 IDL, but Hive 2.3 has no
    /// catalog support and ignores it. Hive 3.1.3 and later use it to select
    /// the catalog. The client preserves the value on every version, while an
    /// explicit non-default catalog is rejected on Hive 2.3 instead of relying
    /// on this field.
    ///
    /// Hive 4 adds fields 10 (`writeId`) and 11 (`isStatsCompliant`); they stay
    /// `None` when the server omits them and are preserved when it sends them.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct Partition {
        1: default values: Vec<String>,
        2: default db_name: String,
        3: default table_name: String,
        4: default create_time: i32,
        5: default last_access_time: i32,
        6: default sd: StorageDescriptor,
        7: default parameters: BTreeMap<String, String>,
        8: optional privileges: PrincipalPrivilegeSet,
        9: optional cat_name: String,
        10: optional write_id: i64,
        11: optional is_stats_compliant: bool,
    }
}

impl Partition {
    /// Creates a partition builder with its database, table, and values.
    ///
    /// The values must follow the table's partition-key order. For example a
    /// table partitioned by `dt` and `region` uses
    /// `["2026-12-02", "us-east"]`.
    ///
    /// ```
    /// use hive_metastore::model::{Partition, StorageDescriptor};
    ///
    /// let partition = Partition::builder(
    ///     "analytics",
    ///     "events",
    ///     vec!["2026-12-02".to_owned(), "us-east".to_owned()],
    /// )
    ///     .sd(
    ///         StorageDescriptor::builder()
    ///             .location("file:/tmp/analytics/events/dt=2026-12-02/region=us-east")
    ///             .build(),
    ///     )
    ///     .build();
    /// assert_eq!(partition.values, ["2026-12-02", "us-east"]);
    /// assert_eq!(
    ///     partition.name(&["dt".to_owned(), "region".to_owned()]),
    ///     "dt=2026-12-02/region=us-east",
    /// );
    /// ```
    pub fn builder(
        db_name: impl Into<String>,
        table_name: impl Into<String>,
        values: impl Into<Vec<String>>,
    ) -> PartitionBuilder {
        let value = Self {
            db_name: db_name.into(),
            table_name: table_name.into(),
            values: values.into(),
            ..Self::default()
        };
        PartitionBuilder { value }
    }

    /// Returns the Hive partition name, for example `dt=2026-12-02/region=us`.
    ///
    /// The value is built from [`Self::values`] in order. Hive expects the
    /// partition-key names from the table definition and URL-encoded values;
    /// callers that use non-ASCII or reserved characters should percent-encode
    /// each value before calling this helper.
    pub fn name(&self, partition_keys: &[String]) -> String {
        partition_keys
            .iter()
            .zip(&self.values)
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("/")
    }
}

/// Builder for [`Partition`].
///
/// Required fields default to empty values, so `db_name`, `table_name`, and
/// `values` are enough to form a valid wire message. Set the storage
/// descriptor and the remaining fields needed by the target table.
#[derive(Clone, Debug)]
pub struct PartitionBuilder {
    value: Partition,
}

impl PartitionBuilder {
    /// Returns the partition.
    pub fn build(self) -> Partition {
        self.value
    }

    /// Sets the partition values in table partition-key order.
    pub fn values(mut self, value: impl Into<Vec<String>>) -> Self {
        self.value.values = value.into();
        self
    }

    /// Sets the database name.
    pub fn db_name(mut self, value: impl Into<String>) -> Self {
        self.value.db_name = value.into();
        self
    }

    /// Sets the table name.
    pub fn table_name(mut self, value: impl Into<String>) -> Self {
        self.value.table_name = value.into();
        self
    }

    /// Sets the creation time in seconds since the Unix epoch.
    pub fn create_time(mut self, value: impl Into<i32>) -> Self {
        self.value.create_time = value.into();
        self
    }

    /// Sets the last access time in seconds since the Unix epoch.
    pub fn last_access_time(mut self, value: impl Into<i32>) -> Self {
        self.value.last_access_time = value.into();
        self
    }

    /// Sets the partition storage descriptor.
    pub fn sd(mut self, value: impl Into<StorageDescriptor>) -> Self {
        self.value.sd = value.into();
        self
    }

    /// Replaces all partition parameters.
    pub fn parameters(mut self, value: impl Into<BTreeMap<String, String>>) -> Self {
        self.value.parameters = value.into();
        self
    }

    /// Inserts one partition parameter.
    pub fn parameter(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.value.parameters.insert(key.into(), value.into());
        self
    }

    /// Sets the partition privileges.
    pub fn privileges(mut self, value: impl Into<PrincipalPrivilegeSet>) -> Self {
        self.value.privileges = Some(value.into());
        self
    }

    /// Clears the optional privileges field.
    pub fn clear_privileges(mut self) -> Self {
        self.value.privileges = None;
        self
    }

    /// Sets the catalog name.
    pub fn cat_name(mut self, value: impl Into<String>) -> Self {
        self.value.cat_name = Some(value.into());
        self
    }

    /// Clears the optional catalog name field.
    pub fn clear_cat_name(mut self) -> Self {
        self.value.cat_name = None;
        self
    }

    /// Sets the transactional write id.
    pub fn write_id(mut self, value: impl Into<i64>) -> Self {
        self.value.write_id = Some(value.into());
        self
    }

    /// Clears the optional transactional write id.
    pub fn clear_write_id(mut self) -> Self {
        self.value.write_id = None;
        self
    }

    /// Sets whether the partition is statistics compliant.
    pub fn is_stats_compliant(mut self, value: impl Into<bool>) -> Self {
        self.value.is_stats_compliant = Some(value.into());
        self
    }

    /// Clears the optional statistics-compliance flag.
    pub fn clear_is_stats_compliant(mut self) -> Self {
        self.value.is_stats_compliant = None;
        self
    }
}
