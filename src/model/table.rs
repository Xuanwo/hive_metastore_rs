//! Table model.

use std::collections::BTreeMap;

use crate::model::{FieldSchema, PrincipalPrivilegeSet, PrincipalType, StorageDescriptor};
use crate::wire::thrift_struct;

thrift_struct! {
    serde
    /// `struct Table` from the Hive 4.0.0 IDL.
    ///
    /// The fields that the core Database/Table API needs are modelled
    /// explicitly. Hive 4 fields 16 (`creationMetadata`), 21 (`colStats`),
    /// 22 (`accessType`), 23 (`requiredReadCapabilities`), 24
    /// (`requiredWriteCapabilities`), 26 (`fileMetadata`), and 27
    /// (`dictionary`) are deliberately not modelled yet; they are retained as
    /// exact unknown bytes so a read/modify/write cycle does not drop them.
    ///
    /// Hive 2.3 uses field 16 for `catName`; Hive 3.1 and Hive 4 use field 16
    /// for `creationMetadata` and field 17 for `catName`. `cat_name` follows
    /// the Hive 3.1/4 numbering. A Hive 2.3 `catName` at field 16 is retained
    /// as an unknown field and is never reinterpreted as creation metadata.
    /// The view text fields are optional because Hive omits them for non-views.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct Table {
        1: default table_name: String,
        2: default db_name: String,
        3: default owner: String,
        4: default create_time: i32,
        5: default last_access_time: i32,
        6: default retention: i32,
        7: default sd: StorageDescriptor,
        8: default partition_keys: Vec<FieldSchema>,
        9: default parameters: BTreeMap<String, String>,
        10: optional view_original_text: String,
        11: optional view_expanded_text: String,
        12: default table_type: String,
        13: optional privileges: PrincipalPrivilegeSet,
        14: optional temporary: bool,
        15: optional rewrite_enabled: bool,
        17: optional cat_name: String,
        18: optional owner_type: PrincipalType,
        19: optional write_id: i64,
        20: optional is_stats_compliant: bool,
        25: optional id: i64,
        28: optional transaction_id: i64,
    }
}

impl Table {
    /// Creates a table builder with `db_name`, `table_name`, and empty required
    /// fields.
    ///
    /// ```
    /// use hive_metastore::model::{FieldSchema, StorageDescriptor, Table};
    ///
    /// let table = Table::builder("analytics", "events")
    ///     .sd(
    ///         StorageDescriptor::builder()
    ///             .columns([FieldSchema::new("id", "bigint")])
    ///             .location("file:/tmp/analytics/events")
    ///             .build(),
    ///     )
    ///     .table_type("MANAGED_TABLE")
    ///     .build();
    /// assert_eq!(table.db_name, "analytics");
    /// assert_eq!(table.sd.columns.len(), 1);
    /// assert!(table.cat_name.is_none());
    /// ```
    pub fn builder(db_name: impl Into<String>, table_name: impl Into<String>) -> TableBuilder {
        let value = Self {
            db_name: db_name.into(),
            table_name: table_name.into(),
            ..Self::default()
        };
        TableBuilder { value }
    }
}

/// Builder for [`Table`].
///
/// Required fields default to empty values, so `db_name` and `table_name` are
/// enough to form a valid wire message. Set the storage descriptor and the
/// remaining fields needed by the target Hive version.
#[derive(Clone, Debug)]
pub struct TableBuilder {
    value: Table,
}

impl TableBuilder {
    /// Returns the table.
    pub fn build(self) -> Table {
        self.value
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

    /// Sets the owner.
    pub fn owner(mut self, value: impl Into<String>) -> Self {
        self.value.owner = value.into();
        self
    }

    /// Sets the creation time in seconds since the Unix epoch.
    pub fn create_time(mut self, value: i32) -> Self {
        self.value.create_time = value;
        self
    }

    /// Sets the last access time in seconds since the Unix epoch.
    pub fn last_access_time(mut self, value: i32) -> Self {
        self.value.last_access_time = value;
        self
    }

    /// Sets the retention time.
    pub fn retention(mut self, value: i32) -> Self {
        self.value.retention = value;
        self
    }

    /// Sets the storage descriptor.
    pub fn sd(mut self, value: StorageDescriptor) -> Self {
        self.value.sd = value;
        self
    }

    /// Sets the partition key list.
    pub fn partition_keys(mut self, value: impl IntoIterator<Item = FieldSchema>) -> Self {
        self.value.partition_keys = value.into_iter().collect();
        self
    }

    /// Replaces all table parameters.
    ///
    /// `entries` accepts any iterator of `(key, value)` pairs, including a
    /// `HashMap`, a `BTreeMap`, or a literal array. Entries are inserted in
    /// iteration order, so duplicate keys keep the last value, matching
    /// [`Self::parameter`] and wire decoding.
    pub fn parameters<K, V>(mut self, entries: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<String>,
    {
        let mut parameters = BTreeMap::new();
        for (key, value) in entries {
            parameters.insert(key.into(), value.into());
        }
        self.value.parameters = parameters;
        self
    }

    /// Inserts one table parameter.
    pub fn parameter(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.value.parameters.insert(key.into(), value.into());
        self
    }

    /// Sets the original view text.
    pub fn view_original_text(mut self, value: impl Into<String>) -> Self {
        self.value.view_original_text = Some(value.into());
        self
    }

    /// Clears the optional original view text field.
    pub fn clear_view_original_text(mut self) -> Self {
        self.value.view_original_text = None;
        self
    }

    /// Sets the expanded view text.
    pub fn view_expanded_text(mut self, value: impl Into<String>) -> Self {
        self.value.view_expanded_text = Some(value.into());
        self
    }

    /// Clears the optional expanded view text field.
    pub fn clear_view_expanded_text(mut self) -> Self {
        self.value.view_expanded_text = None;
        self
    }

    /// Sets the table type, such as `EXTERNAL_TABLE`.
    pub fn table_type(mut self, value: impl Into<String>) -> Self {
        self.value.table_type = value.into();
        self
    }

    /// Sets the privileges.
    pub fn privileges(mut self, value: PrincipalPrivilegeSet) -> Self {
        self.value.privileges = Some(value);
        self
    }

    /// Clears the optional privileges field.
    pub fn clear_privileges(mut self) -> Self {
        self.value.privileges = None;
        self
    }

    /// Sets the temporary flag.
    pub fn temporary(mut self, value: bool) -> Self {
        self.value.temporary = Some(value);
        self
    }

    /// Clears the optional temporary field.
    pub fn clear_temporary(mut self) -> Self {
        self.value.temporary = None;
        self
    }

    /// Sets the rewrite-enabled flag.
    pub fn rewrite_enabled(mut self, value: bool) -> Self {
        self.value.rewrite_enabled = Some(value);
        self
    }

    /// Clears the optional rewrite-enabled field.
    pub fn clear_rewrite_enabled(mut self) -> Self {
        self.value.rewrite_enabled = None;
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

    /// Sets the owner type.
    pub fn owner_type(mut self, value: PrincipalType) -> Self {
        self.value.owner_type = Some(value);
        self
    }

    /// Clears the optional owner type field.
    pub fn clear_owner_type(mut self) -> Self {
        self.value.owner_type = None;
        self
    }

    /// Sets the write id.
    pub fn write_id(mut self, value: i64) -> Self {
        self.value.write_id = Some(value);
        self
    }

    /// Clears the optional write id field.
    pub fn clear_write_id(mut self) -> Self {
        self.value.write_id = None;
        self
    }

    /// Sets the statistics-compliant flag.
    pub fn is_stats_compliant(mut self, value: bool) -> Self {
        self.value.is_stats_compliant = Some(value);
        self
    }

    /// Clears the optional statistics-compliant field.
    pub fn clear_is_stats_compliant(mut self) -> Self {
        self.value.is_stats_compliant = None;
        self
    }

    /// Sets the server-assigned table id.
    pub fn id(mut self, value: i64) -> Self {
        self.value.id = Some(value);
        self
    }

    /// Clears the optional table id field.
    pub fn clear_id(mut self) -> Self {
        self.value.id = None;
        self
    }

    /// Sets the transaction id.
    pub fn transaction_id(mut self, value: i64) -> Self {
        self.value.transaction_id = Some(value);
        self
    }

    /// Clears the optional transaction id field.
    pub fn clear_transaction_id(mut self) -> Self {
        self.value.transaction_id = None;
        self
    }
}
