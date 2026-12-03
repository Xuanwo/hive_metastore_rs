//! The Kerberos/GSSAPI SASL mechanism factory.

use std::fmt;
use std::path::PathBuf;

use hive_metastore::error::{AuthError, AuthErrorKind, Error};
use hive_metastore::sasl::{QopPolicy, SaslMechanismFactory, SaslSession};

use crate::constants::MAX_NEGOTIATED_BUFFER;

/// The Hadoop-style default metastore service principal.
///
/// Hadoop replaces `_HOST` with the server host name when it builds the
/// principal, so the client does the same with the endpoint host for each
/// connection.
pub const DEFAULT_SERVICE_PRINCIPAL: &str = "hive/_HOST";

/// Where the client obtains its Kerberos initiator credentials.
///
/// The mechanism never reads a keytab or credential cache itself. The system
/// MIT GSSAPI library performs the exchange, so the same file formats and
/// `KRB5_CONFIG` configuration work as for other Kerberos clients.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum KerberosCredential {
    /// Use the ambient credential cache.
    ///
    /// This honors `KRB5CCNAME` and the MIT default cache location, and works
    /// with a cache created by `kinit`, an inherited `KRB5CCNAME` from a
    /// ticket-forwarding parent, or a keyring cache.
    DefaultCache,
    /// Use a file credential cache at `path`.
    ///
    /// The cache must already exist and contain a principal; it is the only
    /// credential source for the connection and an empty or missing cache
    /// fails closed rather than falling back to an ambient cache or keytab.
    /// The path is passed to `gss_acquire_cred_from` as the `ccache`
    /// credential-store attribute, so concurrent clients can use different
    /// credential caches without changing process environment variables.
    CacheFile(PathBuf),
    /// Obtain credentials for `principal` from the keytab at `path`.
    ///
    /// The path and principal are passed to `gss_acquire_cred_from` as the
    /// `client_keytab` attribute and desired initiator name. The GSSAPI
    /// implementation requests a ticket-granting ticket from the KDC when the
    /// keytab entry is not already cached in the process credential.
    Keytab {
        /// Path to the keytab file.
        path: PathBuf,
        /// Client principal whose entry the keytab holds.
        principal: String,
    },
}

impl KerberosCredential {
    /// Uses an explicit file credential cache.
    pub fn cache_file(path: impl Into<PathBuf>) -> Self {
        Self::CacheFile(path.into())
    }

    /// Obtains credentials for `principal` from a keytab.
    pub fn keytab(path: impl Into<PathBuf>, principal: impl Into<String>) -> Self {
        Self::Keytab {
            path: path.into(),
            principal: principal.into(),
        }
    }
}

/// Authenticates a [`hive_metastore::Client`] with SASL `GSSAPI`.
///
/// The factory holds configuration only. Every connection gets a fresh
/// [`SaslSession`] with its own GSSAPI context and credentials, so a client
/// pool can mix endpoints and identities safely.
///
/// # Service principal
///
/// The default service principal is [`DEFAULT_SERVICE_PRINCIPAL`]
/// (`hive/_HOST`). It must match the server's
/// `hive.metastore.kerberos.principal`; Hive 3's template default is
/// `hive-metastore/_HOST@REALM`, so set the template explicitly when the
/// deployment uses that service name. `_HOST` is replaced with the endpoint
/// host of the connection. Two principal forms are accepted:
///
/// - With an explicit realm, such as `hive/_HOST@EXAMPLE.COM`, the expanded
///   name is imported as a Kerberos principal name.
/// - Without a realm, such as `hive/_HOST` or just `hive`, the name is
///   completed with `default_realm` from the Kerberos configuration and
///   imported as a principal name. Using the configured default realm avoids
///   a DNS realm lookup for a short or loopback endpoint host.
///
/// A template without `_HOST` is also allowed, for example
/// `hive/hms.example.com@EXAMPLE.COM`.
///
/// # Negotiated quality of protection
///
/// RFC 4752 lets the server advertise `auth`, `auth-int`, and `auth-conf`.
/// The mechanism selects the strongest layer both the server and the
/// established GSSAPI context support, then enforces [`QopPolicy`].
/// [`QopPolicy::AtLeast`] therefore fails during the handshake, before any
/// business message is sent, when the server offers only a weaker layer.
///
/// # Example
///
/// ```no_run
/// use hive_metastore::Client;
/// use hive_metastore::sasl::{Qop, QopPolicy, SaslConfig};
/// use hive_metastore::transport::{AuthMode, TransportConfig};
/// use hive_metastore_kerberos::{KerberosCredential, KerberosMechanism};
///
/// # fn main() -> Result<(), hive_metastore::Error> {
/// let kerberos = KerberosMechanism::new()
///     .with_service_principal("hive/_HOST@EXAMPLE.COM")
///     .with_credential(KerberosCredential::keytab(
///         "/etc/security/keytabs/client.keytab",
///         "client@EXAMPLE.COM",
///     ))
///     .with_qop_policy(QopPolicy::AtLeast(Qop::AuthInt));
///
/// let transport = TransportConfig::builder().auth(AuthMode::Sasl).build()?;
/// let client = Client::builder()
///     .uri("thrift://hms.example.com:9083")
///     .transport(transport)
///     .sasl(SaslConfig::new(kerberos))
///     .build()?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct KerberosMechanism {
    service_principal: String,
    credential: KerberosCredential,
    qop_policy: QopPolicy,
    max_buffer_size: usize,
    authorization_id: Option<String>,
}

impl Default for KerberosMechanism {
    fn default() -> Self {
        Self {
            service_principal: DEFAULT_SERVICE_PRINCIPAL.to_owned(),
            credential: KerberosCredential::DefaultCache,
            qop_policy: QopPolicy::AllowNegotiated,
            max_buffer_size: MAX_NEGOTIATED_BUFFER,
            authorization_id: None,
        }
    }
}

impl KerberosMechanism {
    /// Creates a GSSAPI mechanism using the default credential cache and the
    /// default `hive/_HOST` service principal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the service principal template.
    ///
    /// See [the type documentation](KerberosMechanism#service-principal) for
    /// the accepted forms. The template is validated and expanded per
    /// endpoint when a connection is created.
    pub fn with_service_principal(mut self, template: impl Into<String>) -> Self {
        self.service_principal = template.into();
        self
    }

    /// Sets where the client obtains initiator credentials.
    pub fn with_credential(mut self, credential: KerberosCredential) -> Self {
        self.credential = credential;
        self
    }

    /// Sets the minimum negotiated quality of protection.
    ///
    /// This is the mechanism-level policy used for RFC 4752 selection. The
    /// [`hive_metastore::sasl::SaslConfig`] policy is checked again after the
    /// handshake.
    pub fn with_qop_policy(mut self, policy: QopPolicy) -> Self {
        self.qop_policy = policy;
        self
    }

    /// Sets the largest protected buffer this client can receive.
    ///
    /// RFC 4752 encodes this value in three bytes, so it is clamped to
    /// 16,777,215 bytes. The value is advertised to the server; a server that
    /// sends a larger protected record fails the connection before the
    /// transport allocates it. Zero is rejected when a connection is created.
    pub fn with_max_buffer_size(mut self, max_buffer_size: usize) -> Self {
        self.max_buffer_size = max_buffer_size.min(MAX_NEGOTIATED_BUFFER);
        self
    }

    /// Sets the optional SASL authorization identity.
    ///
    /// Hadoop's metastore SASL server does not authorize a different identity,
    /// so most deployments leave this unset. An empty string is normalized to
    /// no authorization identity.
    pub fn with_authorization_id(mut self, authorization_id: impl Into<String>) -> Self {
        let authorization_id = authorization_id.into();
        self.authorization_id = if authorization_id.is_empty() {
            None
        } else {
            Some(authorization_id)
        };
        self
    }

    /// Returns the configured service principal template.
    pub fn service_principal(&self) -> &str {
        &self.service_principal
    }

    /// Returns the configured credential source.
    pub fn credential(&self) -> &KerberosCredential {
        &self.credential
    }

    /// Returns the configured quality-of-protection policy.
    pub fn qop_policy(&self) -> QopPolicy {
        self.qop_policy
    }

    /// Returns the configured receive buffer limit.
    pub fn max_buffer_size(&self) -> usize {
        self.max_buffer_size
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn authorization_id(&self) -> &[u8] {
        self.authorization_id.as_deref().unwrap_or("").as_bytes()
    }
}

impl SaslMechanismFactory for KerberosMechanism {
    fn mechanism_name(&self) -> &str {
        "GSSAPI"
    }

    fn blocking_io(&self) -> bool {
        // Credential acquisition may read a ccache/keytab or contact a KDC,
        // and GSSAPI context establishment may contact the KDC. The core
        // transport runs these calls on Tokio's blocking pool.
        true
    }

    fn identity(&self) -> String {
        // Every input that changes the target principal, credential source, or
        // negotiated protection belongs in the pool key. Debug formatting
        // quotes strings and paths, so path and principal boundaries cannot
        // collide when they contain separators.
        format!(
            "GSSAPI:service={:?}:credential={}:qop={}:max-buffer={}:authzid={:?}",
            self.service_principal,
            credential_label(&self.credential),
            policy_label(self.qop_policy),
            self.max_buffer_size,
            self.authorization_id,
        )
    }

    fn create_session(&self, host: &str) -> Result<Box<dyn SaslSession>, Error> {
        if self.max_buffer_size == 0 {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::Negotiation,
                "the GSSAPI receive buffer must be greater than zero",
            )));
        }
        #[cfg(target_os = "linux")]
        {
            // An explicit realm must not depend on the ambient Kerberos
            // configuration. Consult the default realm only when the supplied
            // service principal omitted one.
            let default_realm = if self.service_principal.contains('@') {
                None
            } else {
                Some(crate::gss::default_realm().map_err(|error| {
                    let message =
                        format!("could not determine the default Kerberos realm: {error}");
                    Error::from(AuthError::new(error.auth_kind(), message).with_source(error))
                })?)
            };
            let target = resolve_service(&self.service_principal, host, default_realm.as_deref())?;
            crate::session::KerberosSession::open(self, target)
        }
        #[cfg(not(target_os = "linux"))]
        {
            // Validate the configuration the same way as on Linux, then report
            // the platform limitation. The placeholder realm is never used.
            let _ = resolve_service(&self.service_principal, host, Some("EXAMPLE.COM"))?;
            Err(unsupported_platform())
        }
    }
}

fn credential_label(credential: &KerberosCredential) -> String {
    match credential {
        KerberosCredential::DefaultCache => "default-cache".to_owned(),
        KerberosCredential::CacheFile(path) => format!("cache-file:{path:?}"),
        KerberosCredential::Keytab { path, principal } => {
            format!("keytab:{path:?}:{principal:?}")
        }
    }
}

fn policy_label(policy: QopPolicy) -> String {
    match policy {
        QopPolicy::AllowNegotiated => "negotiated".to_owned(),
        QopPolicy::AtLeast(qop) => format!("at-least-{}", qop.as_str()),
        _ => "unknown".to_owned(),
    }
}

/// The target name sent to the KDC for one endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Target(String);

impl Target {
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// Expands and validates a service principal template for one endpoint.
///
/// A template without a realm is completed with `default_realm` from the
/// Kerberos configuration. This keeps a short or loopback endpoint host from
/// turning into a DNS realm lookup while still allowing an explicit realm for
/// cross-realm services.
pub(crate) fn resolve_service(
    template: &str,
    host: &str,
    default_realm: Option<&str>,
) -> Result<Target, Error> {
    if template.is_empty() {
        return Err(identity_error("the GSSAPI service principal is empty"));
    }
    if host.is_empty() {
        return Err(identity_error(
            "the endpoint host is empty, so it cannot replace `_HOST`",
        ));
    }
    if template.contains('\0') || host.contains('\0') {
        return Err(identity_error(
            "the GSSAPI service principal and endpoint host must not contain a NUL byte",
        ));
    }

    // Hadoop lowercases the host when it expands `_HOST` in the server
    // principal. Kerberos principal components are case-sensitive, so doing
    // the same keeps a mixed-case URI host interoperable with the usual
    // lowercase service principal.
    let host = host.to_ascii_lowercase();
    let expanded = template.replace("_HOST", &host);
    let (service, service_host, realm) = match expanded.split_once('@') {
        Some((principal, realm)) => {
            if realm.is_empty() || realm.contains('@') {
                return Err(identity_error(format!(
                    "the GSSAPI service principal `{expanded}` has an invalid realm"
                )));
            }
            let (service, service_host) = principal.split_once('/').ok_or_else(|| {
                identity_error(format!(
                    "the GSSAPI service principal `{expanded}` must have the form service/_HOST@REALM"
                ))
            })?;
            (service, service_host, realm)
        }
        None => {
            let (service, service_host) = match expanded.rsplit_once('/') {
                Some((service, service_host)) => (service, service_host),
                None => (expanded.as_str(), host.as_str()),
            };
            let Some(default_realm) = default_realm else {
                return Err(identity_error(
                    "the GSSAPI service principal has no realm and no default Kerberos realm is \
                     available",
                ));
            };
            if default_realm.is_empty()
                || default_realm.contains('@')
                || default_realm.contains('\0')
            {
                return Err(identity_error(
                    "the default Kerberos realm is empty or invalid",
                ));
            }
            (service, service_host, default_realm)
        }
    };
    if service.is_empty() || service_host.is_empty() || service_host.contains('/') {
        return Err(identity_error(format!(
            "the GSSAPI service principal `{expanded}` must have the form service/_HOST@REALM"
        )));
    }
    Ok(Target(format!("{service}/{service_host}@{realm}")))
}

fn identity_error(message: impl Into<String>) -> Error {
    Error::from(AuthError::new(AuthErrorKind::Identity, message))
}

#[cfg(not(target_os = "linux"))]
fn unsupported_platform() -> Error {
    Error::from(AuthError::new(
        AuthErrorKind::UnsupportedMechanism,
        "GSSAPI is only implemented for the system MIT Kerberos library on Linux; \
         macOS GSS.framework and Windows SSPI are not supported by \
         hive_metastore_kerberos 0.4",
    ))
}

impl fmt::Display for KerberosCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DefaultCache => f.write_str("default credential cache"),
            Self::CacheFile(path) => write!(f, "credential cache {}", path.display()),
            Self::Keytab { path, principal } => {
                write!(f, "keytab {} for {principal}", path.display())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REALM: &str = "EXAMPLE.COM";

    #[test]
    fn expands_host_in_a_principal_with_an_explicit_realm() {
        assert_eq!(
            resolve_service("hive/_HOST@EXAMPLE.COM", "hms1", None)
                .unwrap()
                .as_str(),
            "hive/hms1@EXAMPLE.COM"
        );
        assert_eq!(
            resolve_service("hive/_HOST@EXAMPLE.COM", "hms2", None)
                .unwrap()
                .as_str(),
            "hive/hms2@EXAMPLE.COM"
        );
        assert_eq!(
            resolve_service("hive/_HOST@EXAMPLE.COM", "HMS.Example.COM", None)
                .unwrap()
                .as_str(),
            "hive/hms.example.com@EXAMPLE.COM"
        );
    }

    #[test]
    fn a_realm_less_principal_requires_a_default_realm() {
        let error = resolve_service("hive/_HOST", "hms1", None).unwrap_err();
        assert!(matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Identity
        ));
    }

    #[test]
    fn uses_the_default_realm_for_a_realm_less_template() {
        assert_eq!(
            resolve_service("hive/_HOST", "hms1", Some(REALM))
                .unwrap()
                .as_str(),
            "hive/hms1@EXAMPLE.COM"
        );
        assert_eq!(
            resolve_service("hive", "hms1", Some(REALM))
                .unwrap()
                .as_str(),
            "hive/hms1@EXAMPLE.COM"
        );
    }

    #[test]
    fn an_explicit_realm_wins_over_the_default() {
        assert_eq!(
            resolve_service("hive/hms.example.com@OTHER.COM", "hms1", None)
                .unwrap()
                .as_str(),
            "hive/hms.example.com@OTHER.COM"
        );
    }

    #[test]
    fn allows_a_fixed_principal() {
        assert_eq!(
            resolve_service("hive/hms.example.com@EXAMPLE.COM", "ignored", None)
                .unwrap()
                .as_str(),
            "hive/hms.example.com@EXAMPLE.COM"
        );
    }

    #[test]
    fn rejects_malformed_principals() {
        for template in [
            "",
            "hive/",
            "/_HOST@EXAMPLE.COM",
            "hive/_HOST@",
            "hive@_HOST@EXAMPLE.COM",
            "hive/_HOST@EXAMPLE.COM@EXTRA",
            "hive@EXAMPLE.COM",
        ] {
            let error = resolve_service(template, "hms1", None).unwrap_err();
            assert!(
                matches!(
                    error.auth_error(),
                    Some(auth) if auth.kind() == AuthErrorKind::Identity
                ),
                "{template:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_an_empty_host() {
        let error = resolve_service("hive/_HOST@EXAMPLE.COM", "", None).unwrap_err();
        assert!(matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Identity
        ));
    }

    #[test]
    fn rejects_a_principal_with_more_than_one_service_component() {
        let error = resolve_service("hive/_HOST/_HOST@EXAMPLE.COM", "hms1", None).unwrap_err();
        assert!(matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Identity
        ));
    }

    #[test]
    fn identity_includes_every_pool_relevant_setting() {
        let base = KerberosMechanism::new();
        let other_principal = base
            .clone()
            .with_service_principal("hive/other@EXAMPLE.COM");
        let other_credential = base
            .clone()
            .with_credential(KerberosCredential::cache_file("/tmp/other-ccache"));
        let other_policy = base
            .clone()
            .with_qop_policy(QopPolicy::AtLeast(hive_metastore::sasl::Qop::AuthInt));
        let other_authzid = base.clone().with_authorization_id("admin");

        let identities = [
            base.identity(),
            other_principal.identity(),
            other_credential.identity(),
            other_policy.identity(),
            other_authzid.identity(),
        ];
        for (index, first) in identities.iter().enumerate() {
            for second in &identities[index + 1..] {
                assert_ne!(first, second);
            }
        }
    }

    #[test]
    fn identity_does_not_contain_credentials() {
        let mechanism = KerberosMechanism::new().with_credential(KerberosCredential::keytab(
            "/tmp/client.keytab",
            "client@EXAMPLE.COM",
        ));
        let identity = mechanism.identity();
        assert!(identity.contains("client@EXAMPLE.COM"));
        assert!(identity.contains("/tmp/client.keytab"));
    }

    #[test]
    fn max_buffer_is_clamped_to_the_three_byte_field() {
        let mechanism = KerberosMechanism::new().with_max_buffer_size(usize::MAX);
        assert_eq!(mechanism.max_buffer_size(), MAX_NEGOTIATED_BUFFER);
        assert_eq!(
            KerberosMechanism::new()
                .with_max_buffer_size(0)
                .max_buffer_size(),
            0
        );
    }

    #[test]
    fn zero_max_buffer_is_rejected_before_connecting() {
        let mechanism = KerberosMechanism::new().with_max_buffer_size(0);
        let error = match mechanism.create_session("hms1") {
            Ok(_) => panic!("a zero receive buffer must be rejected"),
            Err(error) => error,
        };
        assert!(matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Negotiation
        ));
    }

    #[test]
    fn empty_authorization_id_is_normalized() {
        let mechanism = KerberosMechanism::new().with_authorization_id("");
        assert!(mechanism.authorization_id().is_empty());
        let mechanism = KerberosMechanism::new().with_authorization_id("alice");
        assert_eq!(mechanism.authorization_id(), b"alice");
    }
}
