//! A catalog-scoped handle over one [`Client`].
//!
//! [`Client`] methods that take names address the server's configured default
//! catalog, or the catalog embedded in the object they are given.
//! [`Client::catalog`] returns a [`CatalogClient`] that names one catalog
//! explicitly, so the database, table, partition, and column-statistics RPCs
//! on it always address that catalog:
//!
//! ```no_run
//! use hive_metastore::Client;
//!
//! # async fn example() -> Result<(), hive_metastore::Error> {
//! let client = Client::builder()
//!     .uri("thrift://127.0.0.1:9083")
//!     .build()?;
//! let table = client.catalog("spark")?.get_table("analytics", "events").await?;
//! println!("{}", table.table_name);
//! # Ok(())
//! # }
//! ```
//!
//! The handle owns a clone of the client, shares its connection pool, and costs
//! one `String`. It is `'static`, so it can be stored in a struct or moved into
//! `tokio::spawn`. A name that cannot be a catalog fails at construction with
//! [`ConfigError`](crate::error::ConfigError), before any request is built;
//! Hive 2.3 answers an explicit catalog with
//! [`Unsupported`](crate::error::Unsupported) instead of silently using its
//! default.

use std::fmt;

use crate::client::Client;
use crate::client::rpc::catalog::{CatalogRoute, validate_catalog_name};
use crate::error::Result;

/// Database, table, partition, and column-statistics RPCs scoped to one
/// explicit catalog.
///
/// Returned by [`Client::catalog`]. The handle owns a clone of the client, so
/// it is `'static` and outlives the client value it was created from. Each RPC
/// borrows the handle for the duration of the call, so bind the handle before
/// passing it to `join!` or `select!`. Cloning the handle copies the catalog
/// name and shares the client.
///
/// ```no_run
/// use hive_metastore::Client;
///
/// # async fn example() -> Result<(), hive_metastore::Error> {
/// let client = Client::builder()
///     .uri("thrift://127.0.0.1:9083")
///     .build()?;
/// let spark = client.catalog("spark")?;
/// let databases = spark.get_all_databases().await?;
/// println!("{databases:?}");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct CatalogClient {
    client: Client,
    catalog: String,
}

impl CatalogClient {
    /// Builds a handle, rejecting a name Hive cannot route.
    ///
    /// Validation happens here rather than on the first RPC so that a caller
    /// learns about an unusable name when it creates the handle.
    pub(crate) fn new(client: Client, catalog: impl Into<String>) -> Result<Self> {
        let catalog = catalog.into();
        validate_catalog_name(&catalog)?;
        Ok(Self { client, catalog })
    }

    /// Returns the catalog every RPC on this handle targets.
    pub fn catalog(&self) -> &str {
        &self.catalog
    }

    /// Returns the client this handle shares with every RPC.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Returns the route every RPC on this handle uses.
    pub(crate) fn route(&self) -> CatalogRoute<'_> {
        CatalogRoute::Explicit(&self.catalog)
    }
}

impl fmt::Debug for CatalogClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatalogClient")
            .field("catalog", &self.catalog)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Returns a handle whose RPCs target `catalog` explicitly.
    ///
    /// The handle owns a clone of this client and shares its endpoints,
    /// connector, and connection pool, so it is cheap and can outlive the
    /// client value it was created from. Prefer it over the embedded catalog
    /// fields when a workflow names its catalog up front: the handle applies
    /// the catalog to every request and rejects a model that names a different
    /// one before any request is sent.
    ///
    /// Hive 3.1.3 and later implement explicit catalogs. Hive 2.3 returns
    /// [`Unsupported`](crate::error::Unsupported) on the first RPC instead of
    /// silently using its default catalog.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidCatalogRoute`] without building a handle
    /// when the name is empty, contains `#`, or starts with `@`. Hive uses
    /// `@<catalog>#<database>` as its qualified form, so such a name would
    /// change the meaning of the request it is placed in.
    ///
    /// [`ConfigError::InvalidCatalogRoute`]: crate::error::ConfigError::InvalidCatalogRoute
    ///
    /// ```no_run
    /// use hive_metastore::Client;
    ///
    /// # async fn example() -> Result<(), hive_metastore::Error> {
    /// let client = Client::builder()
    ///     .uri("thrift://127.0.0.1:9083")
    ///     .build()?;
    /// let table = client.catalog("spark")?.get_table("analytics", "events").await?;
    /// println!("{}", table.table_name);
    /// # Ok(())
    /// # }
    /// ```
    pub fn catalog(&self, catalog: impl Into<String>) -> Result<CatalogClient> {
        CatalogClient::new(self.clone(), catalog)
    }
}
