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
//! let table = client.catalog("spark").get_table("analytics", "events").await?;
//! println!("{}", table.table_name);
//! # Ok(())
//! # }
//! ```
//!
//! The handle borrows the client, shares its connection pool, and costs one
//! `String`. Nothing is probed when it is created: a name that cannot be a
//! catalog fails with [`Error::Config`](crate::Error::Config) on the first RPC,
//! and Hive 2.3 answers an explicit catalog with
//! [`Error::Unsupported`](crate::Error::Unsupported) instead of silently using
//! its default.

use std::fmt;

use crate::client::Client;
use crate::client::rpc::catalog::CatalogRoute;

/// Database, table, partition, and column-statistics RPCs scoped to one
/// explicit catalog.
///
/// Returned by [`Client::catalog`]. The handle borrows the client, and each RPC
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
/// let spark = client.catalog("spark");
/// let databases = spark.get_all_databases().await?;
/// println!("{databases:?}");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct CatalogClient<'a> {
    client: &'a Client,
    catalog: String,
}

impl<'a> CatalogClient<'a> {
    pub(crate) fn new(client: &'a Client, catalog: impl Into<String>) -> Self {
        Self {
            client,
            catalog: catalog.into(),
        }
    }

    /// Returns the catalog every RPC on this handle targets.
    pub fn catalog(&self) -> &str {
        &self.catalog
    }

    /// Returns the client this handle borrows.
    pub fn client(&self) -> &'a Client {
        self.client
    }

    /// Returns the route every RPC on this handle uses.
    pub(crate) fn route(&self) -> CatalogRoute<'_> {
        CatalogRoute::Explicit(&self.catalog)
    }
}

impl fmt::Debug for CatalogClient<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatalogClient")
            .field("catalog", &self.catalog)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Returns a handle whose RPCs target `catalog` explicitly.
    ///
    /// The handle borrows this client and shares its endpoints, connector, and
    /// connection pool. Prefer it over the embedded catalog fields when a
    /// workflow names its catalog up front: the handle applies the catalog to
    /// every request and rejects a model that names a different one before any
    /// request is sent.
    ///
    /// Hive 3.1.3 and later implement explicit catalogs. Hive 2.3 returns
    /// [`Error::Unsupported`](crate::Error::Unsupported) on the first RPC
    /// instead of silently using its default catalog.
    ///
    /// ```no_run
    /// use hive_metastore::Client;
    ///
    /// # async fn example() -> Result<(), hive_metastore::Error> {
    /// let client = Client::builder()
    ///     .uri("thrift://127.0.0.1:9083")
    ///     .build()?;
    /// let table = client.catalog("spark").get_table("analytics", "events").await?;
    /// println!("{}", table.table_name);
    /// # Ok(())
    /// # }
    /// ```
    pub fn catalog(&self, catalog: impl Into<String>) -> CatalogClient<'_> {
        CatalogClient::new(self, catalog)
    }
}
