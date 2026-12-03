//! Database model.

use std::collections::BTreeMap;

use crate::model::{DatabaseType, PrincipalPrivilegeSet, PrincipalType};
use crate::wire::thrift_struct;

thrift_struct! {
    serde
    /// `struct Database` from the Hive 4.0.0 IDL.
    ///
    /// Hive 3.x only defines fields 1 through 8. Fields 9 through 13 are
    /// optional Hive 4 additions; when they are absent they remain `None` and
    /// are not emitted by a later alter. `description` is also optional because
    /// Hive omits it when the caller did not set one. `location_uri` uses
    /// Thrift default requiredness but is exposed as `Option`: `None` omits the
    /// field and lets HMS choose the database location, while `Some("")` is an
    /// explicit empty value.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct Database {
        1: default name: String,
        2: optional description: String,
        3: optional location_uri: String,
        4: default parameters: BTreeMap<String, String>,
        5: optional privileges: PrincipalPrivilegeSet,
        6: optional owner_name: String,
        7: optional owner_type: PrincipalType,
        8: optional catalog_name: String,
        9: optional create_time: i32,
        10: optional managed_location_uri: String,
        11: optional database_type: DatabaseType,
        12: optional connector_name: String,
        13: optional remote_dbname: String,
    }
}

impl Database {
    /// Creates a database builder with `name` and empty required fields.
    ///
    /// ```
    /// use hive_metastore::model::Database;
    ///
    /// let database = Database::builder("analytics")
    ///     .description("analytics data")
    ///     .location_uri("file:/tmp/analytics")
    ///     .parameter("owner", "data-platform")
    ///     .build();
    /// assert_eq!(database.name, "analytics");
    /// assert_eq!(database.description.as_deref(), Some("analytics data"));
    /// assert_eq!(database.location_uri.as_deref(), Some("file:/tmp/analytics"));
    /// assert_eq!(database.parameters["owner"], "data-platform");
    /// ```
    pub fn builder(name: impl Into<String>) -> DatabaseBuilder {
        let value = Self {
            name: name.into(),
            ..Self::default()
        };
        DatabaseBuilder { value }
    }
}

/// Builder for [`Database`].
///
/// The name is the only required argument. Other fields default to empty or
/// absent values, and an omitted location URI asks HMS to choose the database
/// location.
#[derive(Clone, Debug)]
pub struct DatabaseBuilder {
    value: Database,
}

impl DatabaseBuilder {
    /// Returns the database.
    pub fn build(self) -> Database {
        self.value
    }

    /// Sets the database name.
    pub fn name(mut self, value: impl Into<String>) -> Self {
        self.value.name = value.into();
        self
    }

    /// Sets the description.
    pub fn description(mut self, value: impl Into<String>) -> Self {
        self.value.description = Some(value.into());
        self
    }

    /// Clears the optional description field.
    pub fn clear_description(mut self) -> Self {
        self.value.description = None;
        self
    }

    /// Sets an explicit location URI.
    ///
    /// An empty string is sent as an explicit value. Use
    /// [`DatabaseBuilder::clear_location_uri`] to omit the field and let HMS
    /// choose the database location.
    pub fn location_uri(mut self, value: impl Into<String>) -> Self {
        self.value.location_uri = Some(value.into());
        self
    }

    /// Clears the location URI, omitting the field on the wire.
    pub fn clear_location_uri(mut self) -> Self {
        self.value.location_uri = None;
        self
    }

    /// Replaces all database parameters.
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

    /// Inserts one database parameter.
    pub fn parameter(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.value.parameters.insert(key.into(), value.into());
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

    /// Sets the owner name.
    pub fn owner_name(mut self, value: impl Into<String>) -> Self {
        self.value.owner_name = Some(value.into());
        self
    }

    /// Clears the optional owner name field.
    pub fn clear_owner_name(mut self) -> Self {
        self.value.owner_name = None;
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

    /// Sets the catalog name.
    pub fn catalog_name(mut self, value: impl Into<String>) -> Self {
        self.value.catalog_name = Some(value.into());
        self
    }

    /// Clears the optional catalog name field.
    pub fn clear_catalog_name(mut self) -> Self {
        self.value.catalog_name = None;
        self
    }

    /// Sets the creation time in seconds since the Unix epoch.
    pub fn create_time(mut self, value: i32) -> Self {
        self.value.create_time = Some(value);
        self
    }

    /// Clears the optional creation time field.
    pub fn clear_create_time(mut self) -> Self {
        self.value.create_time = None;
        self
    }

    /// Sets the managed location URI.
    pub fn managed_location_uri(mut self, value: impl Into<String>) -> Self {
        self.value.managed_location_uri = Some(value.into());
        self
    }

    /// Clears the optional managed location URI field.
    pub fn clear_managed_location_uri(mut self) -> Self {
        self.value.managed_location_uri = None;
        self
    }

    /// Sets the database type.
    pub fn database_type(mut self, value: DatabaseType) -> Self {
        self.value.database_type = Some(value);
        self
    }

    /// Clears the optional database type field.
    pub fn clear_database_type(mut self) -> Self {
        self.value.database_type = None;
        self
    }

    /// Sets the connector name.
    pub fn connector_name(mut self, value: impl Into<String>) -> Self {
        self.value.connector_name = Some(value.into());
        self
    }

    /// Clears the optional connector name field.
    pub fn clear_connector_name(mut self) -> Self {
        self.value.connector_name = None;
        self
    }

    /// Sets the remote database name.
    pub fn remote_dbname(mut self, value: impl Into<String>) -> Self {
        self.value.remote_dbname = Some(value.into());
        self
    }

    /// Clears the optional remote database name field.
    pub fn clear_remote_dbname(mut self) -> Self {
        self.value.remote_dbname = None;
        self
    }
}
