//! Client builder configuration and fail-fast validation.

use crate::client::{Client, Endpoint};
use crate::error::{AuthErrorKind, ConfigError, Error};
use crate::sasl::{PlainMechanism, Qop, QopPolicy, SaslConfig, SaslLimits};
use crate::transport::{AuthMode, Framing, TransportConfig};

const URI: &str = "thrift://localhost:9083";

fn plain() -> SaslConfig {
    SaslConfig::new(PlainMechanism::new("alice", "secret"))
}

fn plain_with_plaintext_opt_in() -> SaslConfig {
    SaslConfig::new(PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true))
}

fn endpoint(host: &str, port: u16) -> Endpoint {
    Endpoint::new(host, port).expect("valid endpoint")
}

#[test]
fn uri_and_uris_keep_the_supplied_order() {
    let client = Client::builder()
        .uri("thrift://b:1")
        .uris(["thrift://a:2", "thrift://c:3"])
        .uri("thrift://d:4")
        .build()
        .expect("client");

    let hosts: Vec<&str> = client
        .endpoints()
        .iter()
        .map(|endpoint| endpoint.host())
        .collect();
    assert_eq!(hosts, ["b", "a", "c", "d"]);
}

#[test]
fn endpoint_entries_mix_with_uris_and_keep_order() {
    let client = Client::builder()
        .uri("thrift://b:1")
        .endpoint(endpoint("c", 3))
        .uris(["thrift://a:2"])
        .endpoints([endpoint("d", 4), endpoint("e", 5)])
        .build()
        .expect("client");

    let hosts: Vec<&str> = client
        .endpoints()
        .iter()
        .map(|endpoint| endpoint.host())
        .collect();
    assert_eq!(hosts, ["b", "c", "a", "d", "e"]);
}

#[test]
fn duplicate_endpoints_keep_the_first_position() {
    let client = Client::builder()
        .uri("thrift://a:1,thrift://b:2")
        .endpoint(endpoint("a", 1))
        .uris(["thrift://b:2", "thrift://c:3"])
        .build()
        .expect("client");

    let authorities: Vec<String> = client.endpoints().iter().map(Endpoint::authority).collect();
    assert_eq!(authorities, ["a:1", "b:2", "c:3"]);
}

#[test]
fn invalid_uri_fails_build() {
    let error = Client::builder()
        .uri("http://localhost:9083")
        .build()
        .expect_err("only thrift:// URIs are supported");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidEndpoint { .. })
    ));
}

#[test]
fn empty_entry_in_a_uri_list_fails_build() {
    let error = Client::builder()
        .uri("thrift://localhost:9083,")
        .build()
        .expect_err("an empty endpoint in the list is invalid");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidEndpoint { .. })
    ));
}

#[test]
fn no_endpoints_fails_build() {
    let error = Client::builder()
        .build()
        .expect_err("at least one endpoint");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::NoEndpoints)
    ));
}

#[test]
fn zero_max_connections_per_endpoint_fails_build() {
    let error = Client::builder()
        .uri(URI)
        .max_connections_per_endpoint(0)
        .build()
        .expect_err("a zero concurrent-connection limit cannot make progress");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::ZeroMaxConnectionsPerEndpoint)
    ));
}

#[test]
fn oversized_max_connections_per_endpoint_fails_build() {
    let error = Client::builder()
        .uri(URI)
        .max_connections_per_endpoint(tokio::sync::Semaphore::MAX_PERMITS + 1)
        .build()
        .expect_err("a limit above Semaphore::MAX_PERMITS must fail at build");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::MaxConnectionsPerEndpointTooLarge { max })
            if *max == tokio::sync::Semaphore::MAX_PERMITS
    ));
}

#[test]
fn sasl_config_alone_selects_the_sasl_transport() {
    let client = Client::builder()
        .uri(URI)
        .sasl(plain_with_plaintext_opt_in())
        .build()
        .expect("sasl() is the single source of the authentication mode");
    assert_eq!(client.endpoints().len(), 1);
}

#[test]
fn explicit_sasl_transport_mode_remains_accepted() {
    let transport = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .expect("SASL transport");
    Client::builder()
        .uri(URI)
        .transport(transport)
        .sasl(plain_with_plaintext_opt_in())
        .build()
        .expect("an explicitly configured SASL transport stays valid");
}

#[test]
fn sasl_with_framed_transport_fails_build() {
    let transport = TransportConfig::builder()
        .framing(Framing::Framed)
        .build()
        .expect("framed transport");
    let error = Client::builder()
        .uri(URI)
        .transport(transport)
        .sasl(plain_with_plaintext_opt_in())
        .build()
        .expect_err("SASL and the framed transport are mutually exclusive");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::SaslWithFramedTransport)
    ));
}

#[test]
fn framing_shortcut_selects_framed_transport() {
    let builder = Client::builder()
        .uri(URI)
        .framing(Framing::Framed)
        .max_frame_size(4 * 1024 * 1024);

    assert_eq!(builder.transport.framing(), Framing::Framed);
    assert_eq!(builder.transport.max_frame_size(), 4 * 1024 * 1024);
    builder.build().expect("framed client");
}

#[test]
fn max_frame_size_shortcut_clamps_to_the_wire_limit() {
    let builder = Client::builder().uri(URI).max_frame_size(usize::MAX);

    assert_eq!(builder.transport.max_frame_size(), i32::MAX as usize);
    builder.build().expect("client with the wire frame limit");
}

#[test]
fn transport_replaces_earlier_transport_shortcuts() {
    let builder = Client::builder()
        .uri(URI)
        .framing(Framing::Framed)
        .max_frame_size(1024)
        .transport(TransportConfig::builder().build().expect("plain transport"));

    assert_eq!(builder.transport.framing(), Framing::Buffered);
    assert_eq!(builder.transport.max_frame_size(), i32::MAX as usize);
    builder.build().expect("plain client");
}

#[test]
fn later_shortcuts_override_individual_transport_fields() {
    let transport = TransportConfig::builder()
        .framing(Framing::Framed)
        .max_frame_size(1024)
        .build()
        .expect("framed transport");
    let builder = Client::builder()
        .uri(URI)
        .transport(transport)
        .framing(Framing::Buffered)
        .max_frame_size(2048);

    assert_eq!(builder.transport.framing(), Framing::Buffered);
    assert_eq!(builder.transport.max_frame_size(), 2048);
    builder.build().expect("buffered client");
}

#[test]
fn transport_does_not_change_the_sasl_configuration() {
    let client = Client::builder()
        .uri(URI)
        .sasl(plain_with_plaintext_opt_in())
        .transport(TransportConfig::builder().build().expect("plain transport"))
        .build()
        .expect("SASL remains selected independently of the transport");

    assert_eq!(client.inner.connector.auth_mode(), AuthMode::Sasl);
}

#[test]
fn sasl_with_framed_shortcut_fails_build() {
    let error = Client::builder()
        .uri(URI)
        .framing(Framing::Framed)
        .sasl(plain_with_plaintext_opt_in())
        .build()
        .expect_err("SASL and the framed transport are mutually exclusive");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::SaslWithFramedTransport)
    ));
}

#[test]
fn zero_max_frame_size_shortcut_fails_build() {
    let error = Client::builder()
        .uri(URI)
        .max_frame_size(0)
        .build()
        .expect_err("a zero frame limit cannot accept a reply");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::ZeroMaxFrameSize)
    ));
}

#[test]
fn sasl_with_ugi_fails_build() {
    let error = Client::builder()
        .uri(URI)
        .ugi("alice", ["analytics"])
        .sasl(plain_with_plaintext_opt_in())
        .build()
        .expect_err("set_ugi must not be mixed with SASL");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::UgiWithSasl)
    ));
}

#[test]
fn sasl_with_a_zero_data_limit_fails_build() {
    let sasl = plain_with_plaintext_opt_in().with_limits(SaslLimits::new(0, 1, 1, 1));
    let error = Client::builder()
        .uri(URI)
        .sasl(sasl)
        .build()
        .expect_err("a zero SASL data limit must fail at build");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::ZeroMaxFrameSize)
    ));
}

#[test]
fn sasl_with_a_zero_handshake_limit_fails_build() {
    let sasl = plain_with_plaintext_opt_in().with_max_handshake_payload(0);
    let error = Client::builder()
        .uri(URI)
        .sasl(sasl)
        .build()
        .expect_err("a zero handshake limit must fail at build");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::ZeroMaxFrameSize)
    ));
}

#[test]
fn plain_without_tls_fails_build() {
    let error = Client::builder()
        .uri(URI)
        .sasl(plain())
        .build()
        .expect_err("PLAIN requires TLS unless plaintext credentials are allowed");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::SaslRequiresTls)
    ));
}

#[test]
fn plain_with_explicit_plaintext_opt_in_builds() {
    Client::builder()
        .uri(URI)
        .sasl(plain_with_plaintext_opt_in())
        .build()
        .expect("the mechanism explicitly allows plaintext credentials");
}

#[test]
fn plain_with_an_empty_username_fails_build() {
    let sasl =
        SaslConfig::new(PlainMechanism::new("", "secret").with_allow_plaintext_credentials(true));
    let error = Client::builder()
        .uri(URI)
        .sasl(sasl)
        .build()
        .expect_err("PLAIN requires a non-empty username");
    assert_eq!(
        error.auth_error().expect("auth error").kind(),
        AuthErrorKind::Identity
    );
}

#[test]
fn plain_with_a_nul_credential_fails_build() {
    let sasl = SaslConfig::new(
        PlainMechanism::new("alice", "sec\0ret").with_allow_plaintext_credentials(true),
    );
    let error = Client::builder()
        .uri(URI)
        .sasl(sasl)
        .build()
        .expect_err("PLAIN components must not contain a NUL byte");
    assert_eq!(
        error.auth_error().expect("auth error").kind(),
        AuthErrorKind::Identity
    );
}

#[test]
fn plain_with_an_unsatisfiable_qop_policy_fails_build() {
    let sasl = plain_with_plaintext_opt_in().with_qop_policy(QopPolicy::AtLeast(Qop::AuthInt));
    let error = Client::builder()
        .uri(URI)
        .sasl(sasl)
        .build()
        .expect_err("PLAIN cannot provide integrity protection");
    assert_eq!(
        error.auth_error().expect("auth error").kind(),
        AuthErrorKind::QualityOfProtection
    );
}

#[test]
fn invalid_mechanism_name_fails_build() {
    use crate::sasl::{SaslMechanismFactory, SaslSession};

    struct BadName;

    impl SaslMechanismFactory for BadName {
        fn mechanism_name(&self) -> &str {
            "PLAIN WITH SPACE"
        }

        fn create_session(
            &self,
            _ctx: &crate::sasl::SaslSessionContext<'_>,
        ) -> Result<Box<dyn SaslSession>, Error> {
            unreachable!("the invalid mechanism name is rejected before session creation")
        }
    }

    let error = Client::builder()
        .uri(URI)
        .sasl(SaslConfig::new(BadName))
        .build()
        .expect_err("a SASL mechanism name must be a valid TSASL token");
    assert_eq!(
        error.auth_error().expect("auth error").kind(),
        AuthErrorKind::UnsupportedMechanism
    );
}

#[test]
fn plain_initial_response_is_checked_against_the_handshake_cap() {
    let sasl = plain_with_plaintext_opt_in().with_max_handshake_payload(4);
    let error = Client::builder()
        .uri(URI)
        .sasl(sasl)
        .build()
        .expect_err("the PLAIN initial response must fit the handshake payload cap");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::SaslHandshakeLimitTooSmall {
            mechanism,
            required: 13,
            limit: 4,
        }) if mechanism == "PLAIN"
    ));
}

#[test]
fn mechanism_name_is_checked_against_the_handshake_cap() {
    use crate::sasl::{SaslMechanismFactory, SaslSession};

    struct Mock;

    impl SaslMechanismFactory for Mock {
        fn mechanism_name(&self) -> &str {
            "MOCK"
        }

        fn create_session(
            &self,
            _ctx: &crate::sasl::SaslSessionContext<'_>,
        ) -> Result<Box<dyn SaslSession>, Error> {
            unreachable!("the static handshake size is checked before session creation")
        }
    }

    let error = Client::builder()
        .uri(URI)
        .sasl(SaslConfig::new(Mock).with_max_handshake_payload(3))
        .build()
        .expect_err("the mechanism name must fit the handshake payload cap");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::SaslHandshakeLimitTooSmall {
            mechanism,
            required: 4,
            limit: 3,
        }) if mechanism == "MOCK"
    ));
}

#[test]
fn dynamic_mechanism_sizes_are_not_checked_at_build() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::sasl::{SaslMechanismFactory, SaslSession};

    struct Dynamic {
        sessions: Arc<AtomicUsize>,
    }

    impl SaslMechanismFactory for Dynamic {
        fn mechanism_name(&self) -> &str {
            "MOCK"
        }

        fn create_session(
            &self,
            _ctx: &crate::sasl::SaslSessionContext<'_>,
        ) -> Result<Box<dyn SaslSession>, Error> {
            self.sessions.fetch_add(1, Ordering::SeqCst);
            unreachable!("a dynamic mechanism must not be invoked at build time")
        }
    }

    let sessions = Arc::new(AtomicUsize::new(0));
    Client::builder()
        .uri(URI)
        .sasl(
            SaslConfig::new(Dynamic {
                sessions: sessions.clone(),
            })
            .with_max_handshake_payload(4),
        )
        .build()
        .expect("a mechanism without a static payload size defers the size check");
    assert_eq!(sessions.load(Ordering::SeqCst), 0);
}

#[cfg(feature = "tls")]
fn client_identity() -> (
    rustls::pki_types::CertificateDer<'static>,
    rustls::pki_types::PrivateKeyDer<'static>,
) {
    let key = rcgen::KeyPair::generate().expect("client key");
    let params = rcgen::CertificateParams::new(vec!["client.example".to_owned()])
        .expect("client certificate parameters");
    let certificate = params.self_signed(&key).expect("client certificate");
    (
        certificate.der().clone(),
        rustls::pki_types::PrivateKeyDer::from(rustls::pki_types::PrivatePkcs8KeyDer::from(
            key.serialize_der(),
        )),
    )
}

#[cfg(feature = "tls")]
#[test]
fn mtls_identity_without_a_determined_provider_builds() {
    use rustls::pki_types::CertificateDer;

    use crate::transport::{ClientIdentity, TlsConfig};

    let root = rcgen::generate_simple_self_signed(["localhost".to_owned()])
        .expect("self-signed test certificate");
    let (certificate, key) = client_identity();
    let tls = TlsConfig::new()
        .with_root_certificate(CertificateDer::from(root.cert.der().to_vec()))
        .with_client_identity(ClientIdentity::new(vec![certificate], key));
    TransportConfig::builder()
        .tls(tls)
        .build()
        .expect("provider-dependent checks stay deferred until a provider is determined");
}

#[cfg(feature = "tls")]
#[test]
fn mtls_identity_is_validated_when_a_provider_is_determined() {
    use rustls::pki_types::CertificateDer;

    use crate::transport::{ClientIdentity, TlsConfig};

    let root = rcgen::generate_simple_self_signed(["localhost".to_owned()])
        .expect("self-signed test certificate");
    let (certificate, key) = client_identity();
    let tls = TlsConfig::new()
        .with_root_certificate(CertificateDer::from(root.cert.der().to_vec()))
        .with_client_identity(ClientIdentity::new(vec![certificate], key))
        .with_crypto_provider(crate::test_support::ring_provider());
    TransportConfig::builder()
        .tls(tls)
        .build()
        .expect("a matching mTLS certificate and key are valid");
}

#[cfg(feature = "tls")]
#[test]
fn mtls_identity_mismatch_fails_when_a_provider_is_determined() {
    use rustls::pki_types::CertificateDer;

    use crate::error::TlsErrorKind;
    use crate::transport::{ClientIdentity, TlsConfig};

    let root = rcgen::generate_simple_self_signed(["localhost".to_owned()])
        .expect("self-signed test certificate");
    let (certificate, _key) = client_identity();
    let (_other_certificate, other_key) = client_identity();
    let tls = TlsConfig::new()
        .with_root_certificate(CertificateDer::from(root.cert.der().to_vec()))
        .with_client_identity(ClientIdentity::new(vec![certificate], other_key))
        .with_crypto_provider(crate::test_support::ring_provider());
    let error = TransportConfig::builder()
        .tls(tls)
        .build()
        .expect_err("a mismatched mTLS certificate and key is a static config error");
    assert_eq!(
        error.tls_error().expect("TLS error").kind(),
        TlsErrorKind::Configuration
    );
}

#[cfg(feature = "tls")]
#[test]
fn malformed_tls_root_fails_transport_validation() {
    use rustls::pki_types::CertificateDer;

    use crate::error::TlsErrorKind;
    use crate::transport::TlsConfig;

    let tls = TlsConfig::new().with_root_certificate(CertificateDer::from(vec![0x30, 0x00]));
    let error = TransportConfig::builder()
        .tls(tls)
        .build()
        .expect_err("a root that rustls cannot parse is a static config error");
    assert_eq!(
        error.tls_error().expect("TLS error").kind(),
        TlsErrorKind::Configuration
    );
}

#[cfg(feature = "tls")]
#[test]
fn tls_shortcut_is_replaced_by_a_later_transport() {
    use rustls::pki_types::CertificateDer;

    use crate::transport::TlsConfig;

    let certified = rcgen::generate_simple_self_signed(["localhost".to_owned()])
        .expect("self-signed test certificate");
    let tls =
        TlsConfig::new().with_root_certificate(CertificateDer::from(certified.cert.der().to_vec()));
    let builder = Client::builder().uri(URI).tls(tls);
    assert!(builder.transport.tls().is_some());

    let builder = builder.transport(TransportConfig::builder().build().expect("plain transport"));
    assert!(builder.transport.tls().is_none());
    builder.build().expect("plaintext client");
}

#[cfg(feature = "tls")]
#[test]
fn tls_shortcut_overrides_only_tls_and_keeps_the_other_transport_fields() {
    use rustls::pki_types::CertificateDer;

    use crate::transport::TlsConfig;

    let certified = rcgen::generate_simple_self_signed(["localhost".to_owned()])
        .expect("self-signed test certificate");
    let tls =
        TlsConfig::new().with_root_certificate(CertificateDer::from(certified.cert.der().to_vec()));
    let transport = TransportConfig::builder()
        .framing(Framing::Framed)
        .max_frame_size(2048)
        .build()
        .expect("framed transport");
    let builder = Client::builder().uri(URI).transport(transport).tls(tls);

    assert_eq!(builder.transport.framing(), Framing::Framed);
    assert_eq!(builder.transport.max_frame_size(), 2048);
    assert!(builder.transport.tls().is_some());
    builder.build().expect("framed TLS client");
}

#[cfg(feature = "tls")]
#[test]
fn tls_shortcut_without_roots_fails_build() {
    use crate::transport::TlsConfig;

    let error = Client::builder()
        .uri(URI)
        .tls(TlsConfig::new())
        .build()
        .expect_err("a TLS configuration requires at least one trusted root");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::MissingTlsRoots)
    ));
}

#[cfg(feature = "tls")]
#[test]
fn plain_with_tls_builds_without_dialing_or_selecting_a_provider() {
    use rustls::pki_types::CertificateDer;

    use crate::transport::TlsConfig;

    let certified = rcgen::generate_simple_self_signed(["localhost".to_owned()])
        .expect("self-signed test certificate");
    let tls =
        TlsConfig::new().with_root_certificate(CertificateDer::from(certified.cert.der().to_vec()));
    Client::builder()
        .uri(URI)
        .tls(tls)
        .sasl(plain())
        .build()
        .expect("PLAIN accepts a TLS shortcut even before a provider is selected");
}
