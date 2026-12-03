//! Kerberos/GSSAPI authentication for [`hive_metastore`].
//!
//! This companion crate keeps Kerberos and GSSAPI support out of the core
//! client. The dependency is one-way (`hive_metastore_kerberos` depends on
//! `hive_metastore`), so downstream users that do not need Kerberos never
//! inherit C or system Kerberos libraries through Cargo feature unification.
//!
//! [`KerberosMechanism`] implements
//! [`SaslMechanismFactory`](hive_metastore::sasl::SaslMechanismFactory) and
//! plugs into [`hive_metastore::sasl::SaslConfig`]. It performs the standard
//! SASL `GSSAPI` exchange (RFC 4752): GSSAPI context establishment with mutual
//! authentication, security-layer negotiation, and optional integrity or
//! confidentiality protection on every record.
//!
//! # Platform requirements
//!
//! The 0.4 implementation supports Linux with the system MIT Kerberos GSSAPI
//! library. Builds need the `libkrb5-dev` package (headers and the
//! `libgssapi_krb5` link), and the target realm must be configured through the
//! usual Kerberos configuration file or `KRB5_CONFIG`. macOS `GSS.framework`
//! and Windows SSPI are not implemented in 0.4; the crate still builds on
//! those platforms and returns
//! [`AuthErrorKind::UnsupportedMechanism`](hive_metastore::error::AuthErrorKind)
//! when a connection is created.
//!
//! No Kerberos implementation is compiled into this crate: it is a thin safe
//! layer over the system GSSAPI calls that the platform already provides.
//!
//! # Credential and principal support
//!
//! | Setting | Supported form |
//! | --- | --- |
//! | Client credentials | ambient credential cache (`KRB5CCNAME` or the MIT default), an explicit file credential cache, or a keytab plus client principal |
//! | Service principal | `hive/_HOST@REALM`, `hive/_HOST` (realm from Kerberos configuration), or a fixed `service/host@REALM` |
//! | Per-endpoint `_HOST` | every `_HOST` occurrence is replaced with the endpoint host used for that connection |
//! | Negotiated QOP | `auth`, `auth-int`, or `auth-conf`; the strongest layer offered by both sides is selected |
//! | Minimum QOP | [`SaslConfig::with_qop_policy`](hive_metastore::sasl::SaslConfig::with_qop_policy) with [`QopPolicy::AtLeast`](hive_metastore::sasl::QopPolicy::AtLeast) fails during the handshake when the peer cannot meet the minimum QOP |
//!
//! Keytab and credential-cache files are read by the system GSSAPI library,
//! never by this crate. An explicit [`KerberosCredential::CacheFile`] is
//! verified before use and is the only credential source for that connection:
//! an absent or empty cache fails closed instead of falling back to an ambient
//! cache or keytab. A keytab connection may contact the KDC to obtain a
//! ticket-granting ticket.
//!
//! GSSAPI calls are blocking. The core transport runs session creation and the
//! handshake token steps on Tokio's blocking pool, so an async worker is not
//! occupied and a connection deadline can cancel the connection future. The
//! blocking pool is bounded by
//! [`SaslConfig::max_blocking_tasks`](hive_metastore::sasl::SaslConfig::max_blocking_tasks).
//!
//! # Protection limits
//!
//! RFC 4752 carries the maximum protected record size in three bytes. A
//! server may advertise a smaller receive buffer than this client; messages
//! that exceed it fail before any bytes are written. The client advertises
//! [`KerberosMechanism::max_buffer_size`], which defaults to 16,777,215 bytes,
//! so a server cannot allocate an unbounded record.

#![deny(missing_docs)]

mod constants;
#[cfg(any(target_os = "linux", test))]
mod flags;
#[cfg(target_os = "linux")]
mod gss;
mod mechanism;
#[cfg(any(target_os = "linux", test))]
mod negotiation;
#[cfg(target_os = "linux")]
mod session;

pub use mechanism::{DEFAULT_SERVICE_PRINCIPAL, KerberosCredential, KerberosMechanism};

#[cfg(feature = "__internal")]
#[doc(hidden)]
pub mod internal {
    /// Expands and validates a service principal template for one endpoint.
    ///
    /// Returns whether the template is accepted. This hook exists only for
    /// the offline fuzz target and is not part of the public API.
    pub fn resolve_service(template: &str, host: &str, default_realm: Option<&str>) -> bool {
        crate::mechanism::resolve_service(template, host, default_realm).is_ok()
    }
}

// Run the README example as a doctest so the published setup cannot drift from
// the API. The cfg keeps this helper out of the rendered docs.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
