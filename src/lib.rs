//! A pure-Rust, Tokio-native client for the Apache Hive Metastore (HMS).
//!
//! This is the `0.4` rewrite. The client will speak the HMS Thrift protocol
//! directly instead of relying on an external Thrift framework, so the default
//! build stays pure Rust with no C or system Kerberos dependencies.
//!
//! The typed HMS RPC methods are being added on top of the client execution
//! core in [`client`]: endpoint failover, an identity-isolated connection
//! pool, deadlines and retry safety. Database, Table, and Partition models and
//! RPCs are in [`model`] and [`client`]; Catalog CRUD and the Hive 2.3/3.x/4.x
//! non-default catalog routing rules are in [`model::Catalog`] and [`client`].
//! Lock and heartbeat RPCs, including their renewal and uncertain-outcome
//! contracts, are in [`lock`]. The transport layer, SASL authentication, and the
//! error model are available in [`transport`], [`sasl`], and [`error`].
//! The published `0.3` release remains available, and the `release/0.3` branch
//! is frozen at `v0.3.0` for critical fixes only.

pub mod client;
pub mod error;
pub mod lock;
pub mod model;
pub mod sasl;
pub mod transport;

pub use client::{Client, ClientBuilder, Endpoint, Ugi};
pub use error::Error;
pub use model::DEFAULT_CATALOG_NAME;

pub(crate) mod wire;
