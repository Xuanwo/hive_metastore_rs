//! Client builder configuration and fail-fast validation.

use crate::client::{Client, Endpoint};
use crate::error::ConfigError;
use crate::sasl::{PlainMechanism, SaslConfig, SaslLimits};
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

#[cfg(feature = "tls")]
#[test]
fn plain_with_tls_builds_without_dialing_or_selecting_a_provider() {
    use rustls::pki_types::CertificateDer;

    use crate::transport::TlsConfig;

    // Build validation only checks that a root is configured. Parsing or
    // verifying the certificate belongs to the TLS handshake.
    let tls = TlsConfig::new().with_root_certificate(CertificateDer::from(vec![0x30, 0x00]));
    let transport = TransportConfig::builder()
        .tls(tls)
        .build()
        .expect("TLS transport");
    Client::builder()
        .uri(URI)
        .transport(transport)
        .sasl(plain())
        .build()
        .expect("PLAIN accepts a TLS transport even before a provider is selected");
}
