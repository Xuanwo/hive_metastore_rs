//! Kerberos/GSSAPI authentication for [`hive_metastore`].
//!
//! This companion crate keeps Kerberos and GSSAPI support out of the core
//! client. The dependency is one-way (`hive_metastore_kerberos` depends on
//! `hive_metastore`), so downstream users that do not need Kerberos never
//! inherit C or system Kerberos libraries through Cargo feature unification.
//!
//! The authentication implementation is not part of this bootstrap and will
//! be added after the core transport and SASL extension points exist.
