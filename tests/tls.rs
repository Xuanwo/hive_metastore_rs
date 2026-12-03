//! In-process TLS and mTLS tests.
//!
//! The tests run a rustls server on `127.0.0.1` with certificates that rcgen
//! generates in-process, so no external container or service is required.

#![cfg(feature = "tls")]

use std::io;
use std::sync::{Arc, Mutex};

use hive_metastore::error::{ConfigError, TlsErrorKind};
use hive_metastore::sasl::{PlainMechanism, Qop, SaslConfig, SaslTransport};
use hive_metastore::transport::{
    AuthMode, ClientIdentity, Framing, TlsConfig, Transport, TransportConfig,
};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose,
};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::server::{ClientHello, ResolvesServerCert, WebPkiClientVerifier};
use rustls::sign::CertifiedKey;
use rustls::{RootCertStore, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

// rustls deprecated the `ring` provider in 0.23.48 because *ring* has no
// post-quantum key exchange. The in-process TLS tests accept that limit.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// A test certificate authority that can issue server and client certificates.
struct TestCa {
    params: CertificateParams,
    key: KeyPair,
    cert: Certificate,
}

impl TestCa {
    fn new(common_name: &str) -> Self {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        let cert = params.self_signed(&key).unwrap();
        Self { params, key, cert }
    }

    fn issue_server(&self, san: &str) -> (Certificate, KeyPair) {
        let key = KeyPair::generate().unwrap();
        let params = CertificateParams::new(vec![san.to_string()]).unwrap();
        let issuer = Issuer::from_params(&self.params, &self.key);
        let cert = params.signed_by(&key, &issuer).unwrap();
        (cert, key)
    }

    fn issue_client(&self, common_name: &str) -> (Certificate, KeyPair) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let issuer = Issuer::from_params(&self.params, &self.key);
        let cert = params.signed_by(&key, &issuer).unwrap();
        (cert, key)
    }
}

fn private_key(key: &KeyPair) -> PrivateKeyDer<'static> {
    PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()))
}

fn roots_of(cert: &Certificate) -> Arc<RootCertStore> {
    let mut roots = RootCertStore::empty();
    roots.add(cert.der().clone()).unwrap();
    Arc::new(roots)
}

#[derive(Debug)]
struct CapturingResolver {
    sni: Arc<Mutex<Option<String>>>,
    key: Arc<CertifiedKey>,
}

impl ResolvesServerCert for CapturingResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        *self.sni.lock().unwrap() = client_hello.server_name().map(str::to_owned);
        Some(self.key.clone())
    }
}

fn server_config(
    cert: &Certificate,
    key: &KeyPair,
    client_roots: Option<Arc<RootCertStore>>,
    sni: &Arc<Mutex<Option<String>>>,
) -> Arc<ServerConfig> {
    let provider = provider();
    let certified = CertifiedKey::from_der(
        vec![cert.der().clone()],
        private_key(key),
        provider.as_ref(),
    )
    .unwrap();
    let builder = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap();
    let builder = match client_roots {
        Some(roots) => builder.with_client_cert_verifier(
            WebPkiClientVerifier::builder_with_provider(roots, provider)
                .build()
                .unwrap(),
        ),
        None => builder.with_no_client_auth(),
    };
    Arc::new(builder.with_cert_resolver(Arc::new(CapturingResolver {
        sni: sni.clone(),
        key: Arc::new(certified),
    })))
}

fn tls_config(server_ca: &Certificate) -> TlsConfig {
    TlsConfig::new()
        .with_root_certificate(server_ca.der().clone())
        .with_crypto_provider(provider())
}

fn transport_config(tls: TlsConfig, framing: Framing) -> TransportConfig {
    TransportConfig::builder()
        .framing(framing)
        .tls(tls)
        .build()
        .unwrap()
}

/// Accepts one connection and echoes back the next four bytes.
async fn spawn_echo_server(
    config: Arc<ServerConfig>,
) -> (std::net::SocketAddr, JoinHandle<io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let mut tls = TlsAcceptor::from(config).accept(tcp).await?;
        let mut message = [0u8; 4];
        tls.read_exact(&mut message).await?;
        tls.write_all(&message).await?;
        tls.flush().await?;
        tls.shutdown().await?;
        Ok(())
    });
    (addr, handle)
}

/// Accepts one connection and echoes back a single length-prefixed frame.
async fn spawn_framed_echo_server(
    config: Arc<ServerConfig>,
) -> (std::net::SocketAddr, JoinHandle<io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let mut tls = TlsAcceptor::from(config).accept(tcp).await?;
        let mut header = [0u8; 4];
        tls.read_exact(&mut header).await?;
        let len = u32::from_be_bytes(header) as usize;
        let mut payload = vec![0u8; len];
        tls.read_exact(&mut payload).await?;
        tls.write_all(&header).await?;
        tls.write_all(&payload).await?;
        tls.flush().await?;
        tls.shutdown().await?;
        Ok(())
    });
    (addr, handle)
}

async fn echo_through(transport: &mut Transport, message: &[u8]) -> io::Result<()> {
    transport.write_all(message).await?;
    transport.flush().await?;
    let mut response = vec![0u8; message.len()];
    transport.read_exact(&mut response).await?;
    assert_eq!(response, message);
    Ok(())
}

#[tokio::test]
async fn tls_handshake_uses_connect_host_as_sni() {
    let server_ca = TestCa::new("server-ca");
    let (cert, key) = server_ca.issue_server("localhost");
    let sni = Arc::new(Mutex::new(None));
    let config = server_config(&cert, &key, None, &sni);
    let (addr, server) = spawn_echo_server(config).await;

    let client = transport_config(tls_config(&server_ca.cert), Framing::Buffered);
    let mut transport = Transport::connect(&client, "localhost", addr.port())
        .await
        .unwrap();
    assert!(transport.is_tls());
    echo_through(&mut transport, b"ping").await.unwrap();
    transport.shutdown().await.unwrap();

    server.await.unwrap().unwrap();
    assert_eq!(sni.lock().unwrap().as_deref(), Some("localhost"));
}

#[tokio::test]
async fn tls_server_name_override_is_sent_as_sni() {
    let server_ca = TestCa::new("server-ca");
    let (cert, key) = server_ca.issue_server("metastore.test");
    let sni = Arc::new(Mutex::new(None));
    let config = server_config(&cert, &key, None, &sni);
    let (addr, server) = spawn_echo_server(config).await;

    let tls = tls_config(&server_ca.cert)
        .with_server_name(ServerName::try_from("metastore.test").unwrap());
    let client = transport_config(tls, Framing::Buffered);
    let mut transport = Transport::connect(&client, "127.0.0.1", addr.port())
        .await
        .unwrap();
    echo_through(&mut transport, b"ping").await.unwrap();
    transport.shutdown().await.unwrap();

    server.await.unwrap().unwrap();
    assert_eq!(sni.lock().unwrap().as_deref(), Some("metastore.test"));
}

#[tokio::test]
async fn tls_rejects_untrusted_server_certificate() {
    let server_ca = TestCa::new("server-ca");
    let other_ca = TestCa::new("other-ca");
    let (cert, key) = server_ca.issue_server("localhost");
    let sni = Arc::new(Mutex::new(None));
    let config = server_config(&cert, &key, None, &sni);
    let (addr, server) = spawn_echo_server(config).await;

    let client = transport_config(tls_config(&other_ca.cert), Framing::Buffered);
    let err = Transport::connect(&client, "localhost", addr.port())
        .await
        .expect_err("the handshake must fail for an untrusted server certificate");
    let tls = err
        .tls_error()
        .unwrap_or_else(|| panic!("expected a TLS certificate error, got {err}"));
    assert_eq!(tls.kind(), TlsErrorKind::CertificateVerification);

    // The client aborts the handshake, so the server fails as well.
    assert!(server.await.unwrap().is_err());
}

#[tokio::test]
async fn mtls_with_client_identity_succeeds() {
    let server_ca = TestCa::new("server-ca");
    let client_ca = TestCa::new("client-ca");
    let (server_cert, server_key) = server_ca.issue_server("localhost");
    let (client_cert, client_key) = client_ca.issue_client("hive-client");
    let sni = Arc::new(Mutex::new(None));
    let config = server_config(
        &server_cert,
        &server_key,
        Some(roots_of(&client_ca.cert)),
        &sni,
    );
    let (addr, server) = spawn_echo_server(config).await;

    let identity = ClientIdentity::new(vec![client_cert.der().clone()], private_key(&client_key));
    let tls = tls_config(&server_ca.cert).with_client_identity(identity);
    let client = transport_config(tls, Framing::Buffered);
    let mut transport = Transport::connect(&client, "localhost", addr.port())
        .await
        .unwrap();
    echo_through(&mut transport, b"ping").await.unwrap();
    transport.shutdown().await.unwrap();

    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn mtls_without_client_identity_is_rejected() {
    let server_ca = TestCa::new("server-ca");
    let client_ca = TestCa::new("client-ca");
    let (server_cert, server_key) = server_ca.issue_server("localhost");
    let sni = Arc::new(Mutex::new(None));
    let config = server_config(
        &server_cert,
        &server_key,
        Some(roots_of(&client_ca.cert)),
        &sni,
    );
    let (addr, server) = spawn_echo_server(config).await;

    let client = transport_config(tls_config(&server_ca.cert), Framing::Buffered);
    let outcome = async {
        let mut transport = Transport::connect(&client, "localhost", addr.port()).await?;
        transport.write_all(b"ping").await?;
        transport.flush().await?;
        let mut response = [0u8; 4];
        transport.read_exact(&mut response).await?;
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    }
    .await;
    assert!(
        outcome.is_err(),
        "a client without an identity must not complete the exchange"
    );
    assert!(
        server.await.unwrap().is_err(),
        "the server must reject the missing client certificate"
    );
}

#[tokio::test]
async fn framed_transport_composes_with_tls() {
    let server_ca = TestCa::new("server-ca");
    let (cert, key) = server_ca.issue_server("localhost");
    let sni = Arc::new(Mutex::new(None));
    let config = server_config(&cert, &key, None, &sni);
    let (addr, server) = spawn_framed_echo_server(config).await;

    let client = transport_config(tls_config(&server_ca.cert), Framing::Framed);
    let mut transport = Transport::connect(&client, "localhost", addr.port())
        .await
        .unwrap();
    echo_through(&mut transport, b"ping").await.unwrap();
    assert!(transport.is_frame_exhausted());
    transport.shutdown().await.unwrap();

    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn missing_crypto_provider_is_reported() {
    let server_ca = TestCa::new("server-ca");
    let tls = TlsConfig::new().with_root_certificate(server_ca.cert.der().clone());
    let client = transport_config(tls, Framing::Buffered);

    let err = Transport::connect(&client, "127.0.0.1", 1)
        .await
        .expect_err("connecting without a crypto provider must fail");
    let tls = err
        .tls_error()
        .unwrap_or_else(|| panic!("expected a TLS provider error, got {err}"));
    assert_eq!(tls.kind(), TlsErrorKind::NoCryptoProvider);
}

#[tokio::test]
async fn tls_config_requires_roots_and_client_chain() {
    let err = TransportConfig::builder()
        .tls(TlsConfig::new())
        .build()
        .unwrap_err();
    assert!(matches!(
        err.config_error(),
        Some(ConfigError::MissingTlsRoots)
    ));

    let key = KeyPair::generate().unwrap();
    let tls = TlsConfig::new()
        .with_root_certificate(CertificateDer::from(vec![0_u8; 1]))
        .with_client_identity(ClientIdentity::new(Vec::new(), private_key(&key)));
    let err = TransportConfig::builder().tls(tls).build().unwrap_err();
    assert!(matches!(
        err.config_error(),
        Some(ConfigError::MissingClientCertificate)
    ));
}

/// Reads one TSASL handshake message: status byte, i32 length, payload.
async fn read_sasl_message<S>(io: &mut S) -> io::Result<(u8, Vec<u8>)>
where
    S: tokio::io::AsyncRead + Unpin,
{
    let mut header = [0u8; 5];
    io.read_exact(&mut header).await?;
    let length = i32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    if length < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "negative SASL payload length",
        ));
    }
    let mut payload = vec![0u8; length as usize];
    io.read_exact(&mut payload).await?;
    Ok((header[0], payload))
}

async fn write_sasl_message<S>(io: &mut S, status: u8, payload: &[u8]) -> io::Result<()>
where
    S: tokio::io::AsyncWrite + Unpin,
{
    io.write_all(&[status]).await?;
    io.write_all(&(payload.len() as i32).to_be_bytes()).await?;
    io.write_all(payload).await?;
    io.flush().await
}

async fn read_sasl_frame<S>(io: &mut S) -> io::Result<Vec<u8>>
where
    S: tokio::io::AsyncRead + Unpin,
{
    let mut header = [0u8; 4];
    io.read_exact(&mut header).await?;
    let length = i32::from_be_bytes(header);
    if length < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "negative SASL frame length",
        ));
    }
    let mut payload = vec![0u8; length as usize];
    io.read_exact(&mut payload).await?;
    Ok(payload)
}

async fn write_sasl_frame<S>(io: &mut S, payload: &[u8]) -> io::Result<()>
where
    S: tokio::io::AsyncWrite + Unpin,
{
    io.write_all(&(payload.len() as i32).to_be_bytes()).await?;
    io.write_all(payload).await?;
    io.flush().await
}

#[tokio::test]
async fn plain_sasl_completes_over_tls_and_exchanges_records() {
    let server_ca = TestCa::new("server-ca");
    let (cert, key) = server_ca.issue_server("localhost");
    let sni = Arc::new(Mutex::new(None));
    let server_config = server_config(&cert, &key, None, &sni);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let mut tls = TlsAcceptor::from(server_config).accept(tcp).await?;

        let (status, payload) = read_sasl_message(&mut tls).await?;
        assert_eq!(status, 0x01);
        assert_eq!(payload, b"PLAIN");

        let (status, payload) = read_sasl_message(&mut tls).await?;
        assert_eq!(status, 0x05);
        assert_eq!(payload, b"\0alice\0secret");
        write_sasl_message(&mut tls, 0x05, b"").await?;

        assert_eq!(read_sasl_frame(&mut tls).await?, b"hello");
        write_sasl_frame(&mut tls, b"world").await?;
        tls.shutdown().await?;
        Ok::<(), io::Error>(())
    });

    let transport_config = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .tls(tls_config(&server_ca.cert))
        .build()
        .unwrap();
    let sasl = SaslConfig::new(PlainMechanism::new("alice", "secret"));
    let mut transport =
        SaslTransport::connect(&transport_config, "localhost", address.port(), &sasl)
            .await
            .unwrap();
    assert_eq!(transport.qop(), Qop::Auth);
    assert_eq!(transport.mechanism_name(), "PLAIN");

    transport.send_message(b"hello").await.unwrap();
    assert_eq!(transport.receive_message().await.unwrap(), b"world");

    server.await.unwrap().unwrap();
    assert_eq!(sni.lock().unwrap().as_deref(), Some("localhost"));
}
