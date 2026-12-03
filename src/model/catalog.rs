//! Catalog model.
//!
//! Catalogs are available on Hive 3.1.3 and later. The model follows the
//! `struct Catalog` definition in the pinned Hive 4.0.0 IDL. Hive 3.1.3 does
//! not define `createTime`; the optional field is simply absent there and is
//! preserved when a Hive 4 server returns it.

use crate::wire::thrift_struct;

/// The catalog Hive uses when a request does not name one.
pub const DEFAULT_CATALOG_NAME: &str = "hive";

thrift_struct! {
    serde
    /// `struct Catalog` from the Hive 4.0.0 IDL.
    #[non_exhaustive]
    #[derive(Default)]
    pub struct Catalog {
        1: default name: String,
        2: optional description: String,
        3: default location_uri: String,
        4: optional create_time: i32,
    }
}

impl Catalog {
    /// Creates a catalog builder with `name` and empty required fields.
    pub fn builder(name: impl Into<String>) -> CatalogBuilder {
        let value = Self {
            name: name.into(),
            ..Self::default()
        };
        CatalogBuilder { value }
    }
}

/// Builder for [`Catalog`].
#[derive(Clone, Debug)]
pub struct CatalogBuilder {
    value: Catalog,
}

impl CatalogBuilder {
    /// Returns the catalog.
    pub fn build(self) -> Catalog {
        self.value
    }

    /// Sets the catalog name.
    pub fn name(mut self, value: impl Into<String>) -> Self {
        self.value.name = value.into();
        self
    }

    /// Sets the description.
    pub fn description(mut self, value: impl Into<String>) -> Self {
        self.value.description = Some(value.into());
        self
    }

    /// Clears the optional description.
    pub fn clear_description(mut self) -> Self {
        self.value.description = None;
        self
    }

    /// Sets the default storage location for databases in this catalog.
    pub fn location_uri(mut self, value: impl Into<String>) -> Self {
        self.value.location_uri = value.into();
        self
    }

    /// Sets the creation time in seconds since the Unix epoch.
    pub fn create_time(mut self, value: impl Into<i32>) -> Self {
        self.value.create_time = Some(value.into());
        self
    }

    /// Clears the optional creation time.
    pub fn clear_create_time(mut self) -> Self {
        self.value.create_time = None;
        self
    }
}
