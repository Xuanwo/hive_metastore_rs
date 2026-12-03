//! Shared HMS schema and privilege models.

use std::collections::BTreeMap;

use crate::wire::{thrift_enum, thrift_struct};

thrift_enum! {
    /// `enum PrincipalType` from the Hive 4.0.0 IDL.
    #[cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize))]
    #[non_exhaustive]
    #[derive(Default)]
    pub enum PrincipalType {
        #[default]
        USER = 1,
        ROLE = 2,
        GROUP = 3,
    }
}

thrift_enum! {
    /// `enum DatabaseType` from the Hive 4.0.0 IDL.
    #[cfg_attr(feature = "serde", derive(::serde::Serialize, ::serde::Deserialize))]
    #[non_exhaustive]
    #[derive(Default)]
    pub enum DatabaseType {
        #[default]
        NATIVE = 1,
        REMOTE = 2,
    }
}

thrift_struct! {
    serde
    /// `struct FieldSchema` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct FieldSchema {
        1: default name: String,
        2: default field_type: String,
        3: optional comment: String,
    }
}

impl FieldSchema {
    /// Creates a field schema without a comment field.
    ///
    /// Hive allows the comment to be absent; keeping `None` distinct from
    /// `Some("")` preserves that presence across a read/modify/write cycle.
    ///
    /// ```
    /// use hive_metastore::model::FieldSchema;
    ///
    /// let column = FieldSchema::new("event_id", "bigint");
    /// assert_eq!(column.name, "event_id");
    /// assert_eq!(column.field_type, "bigint");
    /// assert!(column.comment.is_none());
    /// ```
    pub fn new(name: impl Into<String>, field_type: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            field_type: field_type.into(),
            comment: None,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct SerDeInfo` from the Hive 4.0.0 IDL.
    ///
    /// `name` uses Thrift default requiredness in the IDL, which documents the
    /// table name as the default, but HMS may leave it absent. Clients that only
    /// set the serialization library omit it. `None` omits field 1; `Some("")`
    /// remains an explicit empty value.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct SerDeInfo {
        1: optional name: String,
        2: default serialization_lib: String,
        3: default parameters: BTreeMap<String, String>,
    }
}

impl SerDeInfo {
    /// Creates serializer metadata with an explicit name and empty parameters.
    ///
    /// The name is encoded even when it is empty. Use
    /// [`SerDeInfo::with_serialization_lib`] to omit it.
    pub fn new(name: impl Into<String>, serialization_lib: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            serialization_lib: serialization_lib.into(),
            parameters: BTreeMap::new(),
            unknown_fields: Default::default(),
        }
    }

    /// Creates serializer metadata without a name and with empty parameters.
    ///
    /// Field 1 is omitted, so HMS may leave the serde name absent. Use
    /// [`SerDeInfo::new`] when the name must be explicit.
    ///
    /// ```
    /// use hive_metastore::model::SerDeInfo;
    ///
    /// let serde = SerDeInfo::with_serialization_lib(
    ///     "org.apache.iceberg.mr.hive.HiveIcebergSerDe",
    /// );
    /// assert!(serde.name.is_none());
    /// assert_eq!(
    ///     serde.serialization_lib,
    ///     "org.apache.iceberg.mr.hive.HiveIcebergSerDe"
    /// );
    /// ```
    pub fn with_serialization_lib(serialization_lib: impl Into<String>) -> Self {
        Self {
            name: None,
            serialization_lib: serialization_lib.into(),
            parameters: BTreeMap::new(),
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct Order` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct Order {
        1: default col: String,
        2: default order: i32,
    }
}

impl Order {
    /// Creates a sort order for `column`; `order` is 1 for ascending and 0 for
    /// descending.
    pub fn new(column: impl Into<String>, order: i32) -> Self {
        Self {
            col: column.into(),
            order,
            unknown_fields: Default::default(),
        }
    }
}

thrift_struct! {
    serde
    /// `struct SkewedInfo` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct SkewedInfo {
        1: default skewed_col_names: Vec<String>,
        2: default skewed_col_values: Vec<Vec<String>>,
        3: default skewed_col_value_location_maps: BTreeMap<Vec<String>, String>,
    }
}

thrift_struct! {
    serde
    /// `struct PrivilegeGrantInfo` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct PrivilegeGrantInfo {
        1: default privilege: String,
        2: default create_time: i32,
        3: default grantor: String,
        4: default grantor_type: PrincipalType,
        5: default grant_option: bool,
    }
}

impl PrivilegeGrantInfo {
    /// Creates a grant with `USER` grantor type and no grant option.
    pub fn new(privilege: impl Into<String>) -> Self {
        Self {
            privilege: privilege.into(),
            ..Self::default()
        }
    }
}

thrift_struct! {
    serde
    /// `struct PrincipalPrivilegeSet` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct PrincipalPrivilegeSet {
        1: default user_privileges: BTreeMap<String, Vec<PrivilegeGrantInfo>>,
        2: default group_privileges: BTreeMap<String, Vec<PrivilegeGrantInfo>>,
        3: default role_privileges: BTreeMap<String, Vec<PrivilegeGrantInfo>>,
    }
}
