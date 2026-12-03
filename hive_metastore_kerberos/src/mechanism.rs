//! The Kerberos/GSSAPI SASL mechanism factory.

use std::fmt;
use std::path::{Path, PathBuf};

use hive_metastore::error::{AuthError, AuthErrorKind, Error};
use hive_metastore::sasl::{QopPolicy, SaslMechanismFactory, SaslSession, SaslSessionContext};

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
/// `hive/hms.example.com@EXAMPLE.COM`. Escapes are honored while finding the
/// `/` and `@` separators: an escaped `\@` stays in its component and does not
/// select an explicit realm. A realm must not contain an unescaped `/` or `@`;
/// `\/`, `\@`, and `\\` are complete escape pairs, while a trailing or
/// otherwise ambiguous escape is rejected during client build.
///
/// # Negotiated quality of protection
///
/// RFC 4752 lets the server advertise `auth`, `auth-int`, and `auth-conf`.
/// The mechanism selects the strongest layer both the server and the
/// established GSSAPI context support, then the configured [`QopPolicy`] is
/// enforced. [`QopPolicy::AtLeast`] therefore fails during the handshake,
/// before any business message is sent, when the server offers only a weaker
/// layer. Set the policy on
/// [`SaslConfig::with_qop_policy`](hive_metastore::sasl::SaslConfig::with_qop_policy),
/// which is the only owner of this connection-wide policy.
///
/// # Example
///
/// ```no_run
/// use hive_metastore::Client;
/// use hive_metastore::sasl::{Qop, QopPolicy, SaslConfig};
/// use hive_metastore_kerberos::{KerberosCredential, KerberosMechanism};
///
/// # fn main() -> Result<(), hive_metastore::Error> {
/// let kerberos = KerberosMechanism::new()
///     .with_service_principal("hive/_HOST@EXAMPLE.COM")
///     .with_credential(KerberosCredential::keytab(
///         "/etc/security/keytabs/client.keytab",
///         "client@EXAMPLE.COM",
///     ));
///
/// let client = Client::builder()
///     .uri("thrift://hms.example.com:9083")
///     .sasl(SaslConfig::new(kerberos).with_qop_policy(QopPolicy::AtLeast(Qop::AuthInt)))
///     .build()?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct KerberosMechanism {
    service_principal: String,
    credential: KerberosCredential,
    max_buffer_size: usize,
    authorization_id: Option<String>,
}

impl Default for KerberosMechanism {
    fn default() -> Self {
        Self {
            service_principal: DEFAULT_SERVICE_PRINCIPAL.to_owned(),
            credential: KerberosCredential::DefaultCache,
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
    /// the accepted forms. The template is validated locally when a client is
    /// built or a connection is opened, and expanded per endpoint.
    pub fn with_service_principal(mut self, template: impl Into<String>) -> Self {
        self.service_principal = template.into();
        self
    }

    /// Sets where the client obtains initiator credentials.
    pub fn with_credential(mut self, credential: KerberosCredential) -> Self {
        self.credential = credential;
        self
    }

    /// Sets the largest protected buffer this client can receive.
    ///
    /// RFC 4752 encodes this value in three bytes, so it is clamped to
    /// 16,777,215 bytes. The value is advertised to the server; a server that
    /// sends a larger protected record fails the connection before the
    /// transport allocates it. Zero is rejected when a client is built or a
    /// connection is created.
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

    fn validate_config(&self, _qop_policy: QopPolicy) -> Result<(), Error> {
        if self.max_buffer_size == 0 {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::Negotiation,
                "the GSSAPI receive buffer must be greater than zero",
            )));
        }
        parse_service_principal_template(&self.service_principal)?;
        match &self.credential {
            KerberosCredential::DefaultCache => Ok(()),
            KerberosCredential::CacheFile(path) => {
                validate_credential_path("credential cache", path)
            }
            KerberosCredential::Keytab { path, principal } => {
                validate_credential_path("keytab", path)?;
                validate_initiator_principal(principal)
            }
        }
    }

    fn identity(&self) -> String {
        // Every input that changes the target principal or credential source
        // belongs in the pool key. The connection-wide QOP policy is owned by
        // SaslConfig and added by the connector's pool key instead. Debug
        // formatting quotes strings and paths, so path and principal
        // boundaries cannot collide when they contain separators.
        format!(
            "GSSAPI:service={:?}:credential={}:max-buffer={}:authzid={:?}",
            self.service_principal,
            credential_label(&self.credential),
            self.max_buffer_size,
            self.authorization_id,
        )
    }

    fn create_session(&self, ctx: &SaslSessionContext<'_>) -> Result<Box<dyn SaslSession>, Error> {
        self.validate_config(ctx.qop_policy())?;
        let host = ctx.host();
        #[cfg(target_os = "linux")]
        {
            // An explicit realm must not depend on the ambient Kerberos
            // configuration. Use the parsed template rather than searching for
            // a raw `@`, which may be escaped and belong to a component.
            let template = parse_service_principal_template(&self.service_principal)?;
            let default_realm = if template.explicit_realm().is_some() {
                None
            } else {
                Some(crate::gss::default_realm().map_err(|error| {
                    let message =
                        format!("could not determine the default Kerberos realm: {error}");
                    Error::from(AuthError::new(error.auth_kind(), message).with_source(error))
                })?)
            };
            let target = resolve_service(&self.service_principal, host, default_realm.as_deref())?;
            crate::session::KerberosSession::open(self, target, ctx.qop_policy())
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

/// The target name sent to the KDC for one endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Target(String);

impl Target {
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

struct ServicePrincipal<'a> {
    service: &'a str,
    service_host: Option<&'a str>,
    realm: Option<&'a str>,
}

impl ServicePrincipal<'_> {
    fn explicit_realm(&self) -> Option<&str> {
        self.realm
    }
}

/// Parses one service principal with the grammar shared by static validation,
/// endpoint expansion, and session creation.
fn parse_service_principal(principal: &str) -> Result<ServicePrincipal<'_>, Error> {
    if principal.is_empty() {
        return Err(identity_error("the GSSAPI service principal is empty"));
    }
    if principal.contains('\0') {
        return Err(identity_error(
            "the GSSAPI service principal must not contain a NUL byte",
        ));
    }
    if has_pending_escape(principal) {
        return Err(identity_error(
            "the GSSAPI service principal ends with an incomplete escape",
        ));
    }

    let (name, realm) = match split_once_unescaped(principal, '@') {
        Some((name, realm)) => {
            if !valid_realm(realm) {
                return Err(identity_error(format!(
                    "the GSSAPI service principal `{principal}` has an invalid realm"
                )));
            }
            (name, Some(realm))
        }
        None => (principal, None),
    };

    let (service, service_host) = match split_once_unescaped(name, '/') {
        Some((service, service_host)) => {
            if service.is_empty()
                || service_host.is_empty()
                || contains_unescaped(service_host, '/')
            {
                return Err(malformed_service_principal(principal));
            }
            (service, Some(service_host))
        }
        None if name.is_empty() => return Err(malformed_service_principal(principal)),
        None => (name, None),
    };
    // A realm-qualified principal always names the service and the host. A
    // realm-less service-only template uses the endpoint host during
    // resolution instead.
    if realm.is_some() && service_host.is_none() {
        return Err(malformed_service_principal(principal));
    }

    Ok(ServicePrincipal {
        service,
        service_host,
        realm,
    })
}

/// Parses one service-principal template before endpoint expansion.
///
/// `_HOST` contains no separator characters, so parsing the template directly
/// and parsing the expanded principal use the same representation and grammar.
fn parse_service_principal_template(template: &str) -> Result<ServicePrincipal<'_>, Error> {
    parse_service_principal(template)
}

fn valid_realm(realm: &str) -> bool {
    !realm.is_empty()
        && !realm.contains('\0')
        && !has_pending_escape(realm)
        && !contains_unescaped(realm, '@')
        && !contains_unescaped(realm, '/')
}

/// Encodes raw Kerberos realm data as principal text using MIT's quoting rules.
///
/// `krb5_get_default_realm` returns realm data, not already-escaped principal
/// text. The MIT principal encoder quotes `/`, `@`, backslash, and the common
/// control characters so `krb5_parse_name` restores the literal realm bytes.
pub(crate) fn escape_principal_realm(realm: &str) -> String {
    let mut escaped = String::with_capacity(realm.len());
    for ch in realm.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '/' => escaped.push_str("\\/"),
            '@' => escaped.push_str("\\@"),
            '\n' => escaped.push_str("\\n"),
            '\t' => escaped.push_str("\\t"),
            '\u{8}' => escaped.push_str("\\b"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Returns whether a trailing backslash still has to escape another character.
fn has_pending_escape(value: &str) -> bool {
    let mut escaped = false;
    for ch in value.chars() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        }
    }
    escaped
}

/// Returns the byte index of the first `needle` outside a backslash escape.
fn find_unescaped(value: &str, needle: char) -> Option<usize> {
    let mut escaped = false;
    for (index, ch) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == needle {
            return Some(index);
        }
    }
    None
}

/// Splits at the first `needle` outside a backslash escape.
fn split_once_unescaped(value: &str, needle: char) -> Option<(&str, &str)> {
    let index = find_unescaped(value, needle)?;
    Some((&value[..index], &value[index + needle.len_utf8()..]))
}

/// Returns whether `value` contains `needle` outside a backslash escape.
fn contains_unescaped(value: &str, needle: char) -> bool {
    find_unescaped(value, needle).is_some()
}

fn validate_credential_path(kind: &str, path: &Path) -> Result<(), Error> {
    if path.as_os_str().is_empty() {
        return Err(identity_error(format!(
            "the GSSAPI {kind} path must not be empty"
        )));
    }
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(identity_error(format!(
            "the GSSAPI {kind} path must not contain a NUL byte"
        )));
    }
    Ok(())
}

fn validate_initiator_principal(principal: &str) -> Result<(), Error> {
    if principal.is_empty() {
        return Err(identity_error(
            "the GSSAPI keytab initiator principal must not be empty",
        ));
    }
    if principal.contains('\0') {
        return Err(identity_error(
            "the GSSAPI keytab initiator principal must not contain a NUL byte",
        ));
    }
    Ok(())
}

fn malformed_service_principal(principal: &str) -> Error {
    identity_error(format!(
        "the GSSAPI service principal `{principal}` must have the form service, service/_HOST, \
         or service/_HOST@REALM"
    ))
}

/// Expands and validates a service principal template for one endpoint.
///
/// A template without a realm is completed with `default_realm` from the
/// Kerberos configuration. The value is raw realm data, so it is encoded as
/// principal text before it is appended. This keeps a short or loopback
/// endpoint host from turning into a DNS realm lookup while still allowing an
/// explicit realm for cross-realm services.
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
    let parts = parse_service_principal(&expanded)?;
    let realm = match parts.explicit_realm() {
        Some(realm) => realm.to_owned(),
        None => {
            let Some(default_realm) = default_realm else {
                return Err(identity_error(
                    "the GSSAPI service principal has no realm and no default Kerberos realm is \
                     available",
                ));
            };
            if default_realm.is_empty() || default_realm.contains('\0') {
                return Err(identity_error(
                    "the default Kerberos realm is empty or invalid",
                ));
            }
            escape_principal_realm(default_realm)
        }
    };
    let service_host = parts.service_host.unwrap_or(&host);
    Ok(Target(format!("{}/{service_host}@{realm}", parts.service)))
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
            "hive/_HOST/_HOST",
            "hive/_HOST/_HOST@EXAMPLE.COM",
            "hive/a/b",
            "hive/a/b@EXAMPLE.COM",
            "hive/_HOST@EXAMPLE/COM",
            "hive/_HOST@EXAMPLE.COM/EXTRA",
            "hive/_HOST\\@EXAMPLE.COM/EXTRA",
            "hive/_HOST@EXAMPLE\\",
            "hive/_HOST\\",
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
    fn escaped_realm_pairs_are_not_separators() {
        for (template, expected) in [
            ("hive/_HOST@EXAMPLE\\/COM", "hive/hms1@EXAMPLE\\/COM"),
            ("hive/_HOST@EXAMPLE\\@COM", "hive/hms1@EXAMPLE\\@COM"),
            ("hive/_HOST@EXAMPLE\\\\", "hive/hms1@EXAMPLE\\\\"),
        ] {
            assert_eq!(
                resolve_service(template, "hms1", None).unwrap().as_str(),
                expected
            );
            KerberosMechanism::new()
                .with_service_principal(template)
                .validate_config(QopPolicy::AllowNegotiated)
                .expect("a complete escape pair is part of the realm, not a separator");
        }
    }

    #[test]
    fn escaped_components_do_not_create_an_explicit_realm() {
        let template = "hive/_HOST\\@EXAMPLE.COM";
        let parsed = parse_service_principal_template(template).expect("escaped @ is valid");
        assert!(parsed.explicit_realm().is_none());
        assert_eq!(parsed.service, "hive");
        assert_eq!(parsed.service_host, Some("_HOST\\@EXAMPLE.COM"));
        assert_eq!(parsed.realm, None);

        KerberosMechanism::new()
            .with_service_principal(template)
            .validate_config(QopPolicy::AllowNegotiated)
            .expect("the configuration is valid");

        let error = resolve_service(template, "hms1", None)
            .expect_err("a component-local escaped @ does not select a realm");
        assert!(matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Identity
        ));
        assert_eq!(
            resolve_service(template, "hms1", Some(REALM))
                .unwrap()
                .as_str(),
            "hive/hms1\\@EXAMPLE.COM@EXAMPLE.COM"
        );
    }

    #[test]
    fn parsed_realm_decides_between_configured_and_default_realms() {
        for (template, explicit_realm, expected) in [
            ("hive/_HOST@REALM", true, "hive/hms1@REALM"),
            ("hive/_HOST", false, "hive/hms1@DEFAULT"),
            (
                "hive/_HOST\\@EXAMPLE.COM",
                false,
                "hive/hms1\\@EXAMPLE.COM@DEFAULT",
            ),
            ("hive/_HOST\\\\@REALM", true, "hive/hms1\\\\@REALM"),
            (
                "hive/_HOST\\@EXAMPLE.COM@REALM",
                true,
                "hive/hms1\\@EXAMPLE.COM@REALM",
            ),
            ("hive/ho\\/st@REALM", true, "hive/ho\\/st@REALM"),
            ("hi\\/ve/host@REALM", true, "hi\\/ve/host@REALM"),
        ] {
            let parsed = parse_service_principal_template(template).expect("valid template");
            assert_eq!(
                parsed.explicit_realm().is_some(),
                explicit_realm,
                "{template:?}"
            );

            KerberosMechanism::new()
                .with_service_principal(template)
                .validate_config(QopPolicy::AllowNegotiated)
                .expect("valid configuration");

            let default_realm = if explicit_realm {
                None
            } else {
                Some("DEFAULT")
            };
            assert_eq!(
                resolve_service(template, "hms1", default_realm)
                    .unwrap()
                    .as_str(),
                expected,
                "{template:?}"
            );
        }
    }

    #[test]
    fn raw_default_realm_data_is_encoded_as_principal_text() {
        let default_realm = "EXAMPLE/COM@BACK\\SLASH\tTAB\nLINE";
        assert_eq!(
            resolve_service("hive/_HOST", "hms1", Some(default_realm))
                .unwrap()
                .as_str(),
            "hive/hms1@EXAMPLE\\/COM\\@BACK\\\\SLASH\\tTAB\\nLINE"
        );

        for invalid in ["", "EXAMPLE\0COM"] {
            let error = resolve_service("hive/_HOST", "hms1", Some(invalid))
                .expect_err("an empty or NUL-containing default realm must be rejected");
            assert!(
                matches!(
                    error.auth_error(),
                    Some(auth) if auth.kind() == AuthErrorKind::Identity
                ),
                "{invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn a_pending_escape_is_rejected_before_dialing() {
        for template in [
            "hive/_HOST@EXAMPLE\\",
            "hive/_HOST\\",
            "hive/_HOST@EXAMPLE\\\\\\",
        ] {
            let error = resolve_service(template, "hms1", None).unwrap_err();
            assert!(
                matches!(
                    error.auth_error(),
                    Some(auth) if auth.kind() == AuthErrorKind::Identity
                ),
                "{template:?} must be rejected during resolution"
            );

            let mechanism = KerberosMechanism::new().with_service_principal(template);
            let error = mechanism
                .validate_config(QopPolicy::AllowNegotiated)
                .expect_err("the pending escape must fail local validation");
            assert!(
                matches!(
                    error.auth_error(),
                    Some(auth) if auth.kind() == AuthErrorKind::Identity
                ),
                "{template:?} must be rejected during construction"
            );
        }
    }

    #[test]
    fn validate_config_rejects_malformed_service_principals_locally() {
        for template in [
            "",
            "hive/",
            "/_HOST@EXAMPLE.COM",
            "hive/_HOST@",
            "hive@_HOST@EXAMPLE.COM",
            "hive/_HOST@EXAMPLE.COM@EXTRA",
            "hive@EXAMPLE.COM",
            "hive/_HOST/_HOST",
            "hive/_HOST/_HOST@EXAMPLE.COM",
            "hive/a/b",
            "hive/a/b@EXAMPLE.COM",
            "hive/_HOST@EXAMPLE/COM",
            "hive/_HOST@EXAMPLE.COM/EXTRA",
            "hive/_HOST\\@EXAMPLE.COM/EXTRA",
            "hive/_HOST@EXAMPLE\\",
            "hive/_HOST\\",
            "hive/\0host@EXAMPLE.COM",
        ] {
            let mechanism = KerberosMechanism::new().with_service_principal(template);
            let error = mechanism
                .validate_config(QopPolicy::AllowNegotiated)
                .expect_err("a malformed service principal must fail local validation");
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
    fn validate_config_checks_local_credential_inputs() {
        let empty_cache = KerberosMechanism::new()
            .with_credential(KerberosCredential::cache_file(PathBuf::new()));
        assert_identity_error(empty_cache.validate_config(QopPolicy::AllowNegotiated));

        let nul_cache =
            KerberosMechanism::new().with_credential(KerberosCredential::cache_file("cache\0file"));
        assert_identity_error(nul_cache.validate_config(QopPolicy::AllowNegotiated));

        let empty_keytab = KerberosMechanism::new().with_credential(KerberosCredential::keytab(
            PathBuf::new(),
            "client@EXAMPLE.COM",
        ));
        assert_identity_error(empty_keytab.validate_config(QopPolicy::AllowNegotiated));

        let nul_keytab = KerberosMechanism::new().with_credential(KerberosCredential::keytab(
            "client\0.keytab",
            "client@EXAMPLE.COM",
        ));
        assert_identity_error(nul_keytab.validate_config(QopPolicy::AllowNegotiated));

        let empty_principal = KerberosMechanism::new()
            .with_credential(KerberosCredential::keytab("/tmp/client.keytab", ""));
        assert_identity_error(empty_principal.validate_config(QopPolicy::AllowNegotiated));

        let nul_principal = KerberosMechanism::new().with_credential(KerberosCredential::keytab(
            "/tmp/client.keytab",
            "client\0@EXAMPLE.COM",
        ));
        assert_identity_error(nul_principal.validate_config(QopPolicy::AllowNegotiated));
    }

    #[test]
    fn client_build_rejects_invalid_local_configuration_without_dialing() {
        use hive_metastore::Client;
        use hive_metastore::sasl::SaslConfig;

        for template in [
            "hive/a/b@EXAMPLE.COM",
            "hive/_HOST@EXAMPLE/COM",
            "hive/_HOST@EXAMPLE\\",
        ] {
            let mechanism = KerberosMechanism::new().with_service_principal(template);
            let error = Client::builder()
                .uri("thrift://127.0.0.1:1")
                .sasl(SaslConfig::new(mechanism))
                .build()
                .expect_err("the malformed service principal must fail client build");
            assert!(
                matches!(
                    error.auth_error(),
                    Some(auth) if auth.kind() == AuthErrorKind::Identity
                ),
                "{template:?} must fail with an identity error before dialing"
            );
        }
    }

    #[test]
    fn validate_config_accepts_supported_local_forms() {
        for template in [
            "hive/_HOST@EXAMPLE.COM",
            "hive/_HOST",
            "hive",
            "hive/hms.example.com@EXAMPLE.COM",
        ] {
            KerberosMechanism::new()
                .with_service_principal(template)
                .validate_config(QopPolicy::AtLeast(hive_metastore::sasl::Qop::AuthConf))
                .expect("the template is valid without contacting the Kerberos configuration");
        }

        KerberosMechanism::new()
            .with_credential(KerberosCredential::cache_file(
                "/tmp/nonexistent-client-ccache",
            ))
            .validate_config(QopPolicy::AllowNegotiated)
            .expect("validation must not read the credential cache");
        KerberosMechanism::new()
            .with_credential(KerberosCredential::keytab(
                "/tmp/nonexistent-client.keytab",
                "client@EXAMPLE.COM",
            ))
            .validate_config(QopPolicy::AllowNegotiated)
            .expect("validation must not read the keytab");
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
        let error = resolve_service("hive/_HOST/_HOST", "hms1", Some(REALM)).unwrap_err();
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
        let other_buffer = base.clone().with_max_buffer_size(1024);
        let other_authzid = base.clone().with_authorization_id("admin");

        let identities = [
            base.identity(),
            other_principal.identity(),
            other_credential.identity(),
            other_buffer.identity(),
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
        let error = mechanism
            .validate_config(QopPolicy::AllowNegotiated)
            .expect_err("a zero receive buffer must be rejected");
        assert!(matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Negotiation
        ));
    }

    fn assert_identity_error(result: Result<(), Error>) {
        let error = result.expect_err("invalid local configuration must be rejected");
        assert!(matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Identity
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
