//! A pure-Rust, Tokio-native client for the Apache Hive Metastore (HMS).
//!
//! This is the `0.4` rewrite. The client will speak the HMS Thrift protocol
//! directly instead of relying on an external Thrift framework, so the default
//! build stays pure Rust with no C or system Kerberos dependencies.
//!
//! The repository is currently at the bootstrap stage and this crate does not
//! expose a client API yet. The published `0.3` release remains available, and
//! the `release/0.3` branch is frozen at `v0.3.0` for critical fixes only.

pub(crate) mod wire;
