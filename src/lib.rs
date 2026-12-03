//! A pure-Rust, Tokio-native client for the Apache Hive Metastore (HMS).
//!
//! `hive_metastore` speaks the HMS Thrift binary protocol directly. The
//! default build has no Thrift framework, C compiler, or system Kerberos
//! dependency.
//!
//! # Quick start
//!
//! ```no_run
//! use hive_metastore::Client;
//! use hive_metastore::model::{Database, StorageDescriptor, Table};
//!
//! # async fn example() -> Result<(), hive_metastore::Error> {
//! let client = Client::builder()
//!     .uri("thrift://127.0.0.1:9083")
//!     .build()?;
//!
//! let database = Database::builder("analytics")
//!     .description("analytics data")
//!     .location_uri("file:/tmp/analytics")
//!     .build();
//! client.create_database(&database).await?;
//!
//! let table = Table::builder("analytics", "events")
//!     .sd(StorageDescriptor::builder().location("file:/tmp/analytics/events").build())
//!     .build();
//! client.create_table(&table).await?;
//!
//! let mut table = client.get_table("analytics", "events").await?;
//! table.parameters.insert("owner".to_owned(), "data-platform".to_owned());
//! client.alter_table("analytics", "events", &table).await?;
//! # Ok(())
//! # }
//! ```
//!
//! The client owns endpoint failover, an identity-isolated connection pool,
//! deadlines, and the RPC retry policy described in [`client`]. A [`Client`]
//! is cheap to clone; clones share the same pool.
//!
//! # Domains
//!
//! - [`client`] provides Database, Table, Catalog, Partition, column-statistics,
//!   transaction, and lock RPCs. [`Client::catalog`] scopes the database, table,
//!   partition, and statistics RPCs to one explicit catalog, and
//!   [`client::WireLimits`] tunes the per-message wire resource budgets on a
//!   [`ClientBuilder`].
//! - [`model`] contains the typed models. They follow the Hive 4.0.0 IDL,
//!   preserve unknown fields as exact wire bytes, and allow in-place mutation of
//!   objects read back from HMS.
//! - [`lock`] documents the lock and transaction-heartbeat lifecycle,
//!   including when an RPC may have an uncertain outcome.
//! - [`txn`] provides the transaction lifecycle (`open_txns`, `commit_txn`,
//!   `abort_txn`) and lock inspection (`show_locks`), including their
//!   uncertain-outcome recovery semantics.
//! - [`transport`] implements the buffered, framed, and optional TLS byte
//!   transports.
//! - [`sasl`] implements the client side of Hadoop SASL (TSASL) and the
//!   built-in `PLAIN` mechanism.
//! - [`error`] separates configuration, transport, protocol, authentication,
//!   server, unsupported, and uncertain-outcome failures.
//!
//! # Hive compatibility
//!
//! `0.4` supports Hive 2.3, 3.1.3, and 4.0.0. Catalog RPCs and explicit
//! catalog routing through [`Client::catalog`] require Hive 3.1.3 or later;
//! Hive 2.3 returns [`Unsupported`](crate::error::Unsupported) instead of
//! silently using its default catalog.
//! `get_table` uses `get_table_req`, which is available on all three versions.
//!
//! # Features
//!
//! The default feature set is empty. Every optional feature is opt-in:
//!
//! - `tls` adds TLS and mTLS via rustls without selecting a crypto provider or
//!   pulling C and assembly dependencies. An application selects a provider
//!   and passes it to `transport::TlsConfig::with_crypto_provider`, or
//!   installs a rustls process default.
//! - `serde` implements `Serialize` and `Deserialize` for the public models,
//!   [`lock`] and [`txn`] models, [`Endpoint`] and [`Ugi`]. See [`model`] for
//!   what the representation covers and how its absent-field defaults differ
//!   from Thrift required-field decoding.
//! - `tracing` emits structured spans and events for connection, failover,
//!   capability-probe and handshake transitions. Failures carry stable
//!   diagnostic categories, not free-form or server-supplied text. It never
//!   records request payloads, identities or credentials.
//!
//! # Kerberos
//!
//! The core crate never links a Kerberos library. The companion
//! `hive_metastore_kerberos` crate implements SASL `GSSAPI` on top of the
//! [`sasl`] extension traits and depends on this crate, never the reverse.
//!
//! # Migration from 0.3
//!
//! The 0.3 API was generated from the Thrift IDL and used `volo`, `volo-thrift`,
//! and `pilota`. `0.4` replaces it with the typed API above. See
//! [MIGRATION.md](https://github.com/Xuanwo/hive_metastore_rs/blob/main/MIGRATION.md)
//! for the dependency, client, model, and error changes. The published `0.3`
//! release remains available on the `release/0.3` branch.

pub mod client;
pub mod error;
pub mod lock;
pub mod model;
pub mod sasl;
pub mod transport;
pub mod txn;

pub use client::{CatalogClient, Client, ClientBuilder, Endpoint, Ugi, WireLimits};
pub use error::Error;
pub use model::DEFAULT_CATALOG_NAME;

pub(crate) mod observe;

#[cfg(feature = "__internal")]
#[doc(hidden)]
pub mod internals;

pub(crate) mod wire;

#[cfg(test)]
pub(crate) mod test_support;

// Run the README examples as doctests so the published quick start cannot
// drift from the API. The cfg keeps this helper out of the rendered docs.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
