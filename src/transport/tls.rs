//! Optional TLS/mTLS support, enabled by the `tls` feature.

use std::fmt;
use std::io;
use std::sync::Arc;

use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::error::{ConfigError, Error, TlsError, TlsErrorKind};

/// TLS settings for a transport.
///
/// A configuration requires at least one trusted root certificate in DER form
/// and either a crypto provider or a process-wide rustls default. The server
/// name used for SNI and certificate verification defaults to the host passed
/// to [`super::Transport::connect`] and can be overridden for connections made
/// by IP address. [`ClientIdentity`] enables mTLS.
///
/// This example compiles with the `tls` feature and leaves the provider choice
/// to the caller:
///
/// ```
/// use std::sync::Arc;
///
/// use hive_metastore::transport::{ClientIdentity, TlsConfig};
/// use rustls::crypto::CryptoProvider;
/// use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
///
/// fn configure(
///     provider: Arc<CryptoProvider>,
///     ca: CertificateDer<'static>,
///     client_chain: Vec<CertificateDer<'static>>,
///     client_key: PrivateKeyDer<'static>,
/// ) -> TlsConfig {
///     TlsConfig::new()
///         .with_root_certificate(ca)
///         .with_server_name(ServerName::try_from("metastore.internal".to_owned()).unwrap())
///         .with_client_identity(ClientIdentity::new(client_chain, client_key))
///         .with_crypto_provider(provider)
/// }
/// ```
///
/// # Crypto provider selection
///
/// The `tls` feature enables rustls without a crypto provider. Pass your
/// application's provider to [`Self::with_crypto_provider`] or install a
/// process-wide default with [`rustls::crypto::CryptoProvider::install_default`].
///
/// The following configuration was verified on Rust 1.85 with TLS 1.2 mutual
/// authentication and no C compiler. The [RustCrypto provider] is an alpha
/// release. Its maintainers describe it as incomplete and advise against
/// production use.
///
/// [RustCrypto provider]: https://docs.rs/crate/rustls-rustcrypto/0.0.2-alpha
///
/// ```toml
/// [dependencies]
/// hive_metastore = { version = "0.4.0", features = ["tls"] }
/// rustls = { version = "0.23", default-features = false, features = ["std", "tls12"] }
/// rustls-rustcrypto = "=0.0.2-alpha"
/// ```
///
/// Supply this provider to the `configure` function above:
///
/// ```ignore
/// let provider = std::sync::Arc::new(rustls_rustcrypto::provider());
/// let tls = configure(provider, ca, client_chain, client_key);
/// ```
///
/// Applications using rustls's `ring` feature can pass
/// `rustls::crypto::ring::default_provider()` instead. rustls deprecated that
/// provider in 0.23.48 because *ring* has no post-quantum key exchange, so use
/// it only when the application accepts that limit; rustls's `aws-lc-rs`
/// provider is not deprecated. Building `ring` requires a C compiler for its
/// vendored C and assembly code.
#[derive(Debug, Clone)]
#[cfg_attr(docsrs, doc(cfg(feature = "tls")))]
pub struct TlsConfig {
    roots: Vec<CertificateDer<'static>>,
    client_identity: Option<ClientIdentity>,
    server_name: Option<ServerName<'static>>,
    crypto_provider: Option<Arc<CryptoProvider>>,
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl TlsConfig {
    /// Creates an empty TLS configuration.
    ///
    /// At least one trusted root certificate is required before the
    /// configuration can be used.
    pub fn new() -> Self {
        Self {
            roots: Vec::new(),
            client_identity: None,
            server_name: None,
            crypto_provider: None,
        }
    }

    /// Adds a trusted root certificate in DER form.
    pub fn with_root_certificate(mut self, certificate: CertificateDer<'static>) -> Self {
        self.roots.push(certificate);
        self
    }

    /// Adds trusted root certificates in DER form.
    pub fn with_root_certificates(
        mut self,
        certificates: impl IntoIterator<Item = CertificateDer<'static>>,
    ) -> Self {
        self.roots.extend(certificates);
        self
    }

    /// Enables mTLS with the given client identity.
    pub fn with_client_identity(mut self, identity: ClientIdentity) -> Self {
        self.client_identity = Some(identity);
        self
    }

    /// Overrides the server name used for SNI and certificate verification.
    ///
    /// By default the name is derived from the host passed to
    /// [`super::Transport::connect`]. Set this when the connection is made to
    /// an address (for example an IP literal) that differs from the name in
    /// the server certificate.
    pub fn with_server_name(mut self, server_name: ServerName<'static>) -> Self {
        self.server_name = Some(server_name);
        self
    }

    /// Sets the rustls crypto provider used for this configuration.
    ///
    /// When unset, the process default installed with
    /// [`rustls::crypto::CryptoProvider::install_default`] is used. If neither
    /// is available, connecting fails with `TlsErrorKind::NoCryptoProvider`
    /// before a socket is opened.
    pub fn with_crypto_provider(mut self, provider: Arc<CryptoProvider>) -> Self {
        self.crypto_provider = Some(provider);
        self
    }

    /// Returns the configured server name override, if any.
    pub fn server_name(&self) -> Option<&ServerName<'static>> {
        self.server_name.as_ref()
    }

    /// Returns the configured trusted root certificates.
    pub fn roots(&self) -> &[CertificateDer<'static>] {
        &self.roots
    }

    /// Returns the configured client identity, if any.
    pub fn client_identity(&self) -> Option<&ClientIdentity> {
        self.client_identity.as_ref()
    }

    /// Validates the TLS configuration without opening a connection.
    ///
    /// This checks every value that can be verified locally: at least one root
    /// certificate, a parsable trust anchor for each root, and a non-empty
    /// client certificate chain when mTLS is configured. When a crypto provider
    /// is already determined, either explicitly or through the process
    /// default, the complete local client configuration is built once so a
    /// client certificate and key rejected by rustls fail at build time. If no
    /// provider is available yet, that provider-dependent check stays deferred
    /// to the first connection.
    ///
    /// Server certificate verification remains part of the TLS handshake, where
    /// the peer and the endpoint host are known.
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.roots.is_empty() {
            return Err(Error::from(ConfigError::MissingTlsRoots));
        }
        if let Some(identity) = &self.client_identity {
            if identity.cert_chain.is_empty() {
                return Err(Error::from(ConfigError::MissingClientCertificate));
            }
        }
        // Parsing the trust anchors here reports a malformed root at client
        // build time instead of the first RPC. The parsed store is discarded;
        // the handshake still builds its own store from the configured roots.
        self.root_store()?;
        if let Some(provider) = self.configured_crypto_provider() {
            // The provider is determined, so the mTLS certificate/key pair can
            // be checked locally. The built configuration is discarded; the
            // handshake still verifies the server and owns the live session.
            self.build_client_config(provider)?;
        }
        Ok(())
    }

    fn root_store(&self) -> Result<RootCertStore, Error> {
        let mut roots = RootCertStore::empty();
        for certificate in &self.roots {
            roots.add(certificate.clone()).map_err(|err| {
                Error::from(
                    TlsError::new(
                        TlsErrorKind::Configuration,
                        "a root certificate was rejected by rustls",
                    )
                    .with_source(err),
                )
            })?;
        }
        Ok(roots)
    }

    pub(crate) fn client_config(&self) -> Result<Arc<ClientConfig>, Error> {
        let provider = self.crypto_provider()?;
        self.build_client_config(provider)
    }

    fn build_client_config(
        &self,
        provider: Arc<CryptoProvider>,
    ) -> Result<Arc<ClientConfig>, Error> {
        let roots = self.root_store()?;

        let builder = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|err| {
                Error::from(
                    TlsError::new(
                        TlsErrorKind::Configuration,
                        "the crypto provider supports no enabled TLS protocol version",
                    )
                    .with_source(err),
                )
            })?
            .with_root_certificates(roots);
        let config = match &self.client_identity {
            Some(identity) => builder
                .with_client_auth_cert(identity.cert_chain.clone(), identity.key.clone_key())
                .map_err(|err| {
                    Error::from(
                        TlsError::new(
                            TlsErrorKind::Configuration,
                            "the client certificate and key were rejected by rustls",
                        )
                        .with_source(err),
                    )
                })?,
            None => builder.with_no_client_auth(),
        };
        Ok(Arc::new(config))
    }

    pub(crate) fn server_name_for(&self, host: &str) -> Result<ServerName<'static>, Error> {
        if let Some(server_name) = &self.server_name {
            return Ok(server_name.clone());
        }
        ServerName::try_from(host.to_owned()).map_err(|err| {
            Error::from(
                TlsError::new(
                    TlsErrorKind::InvalidServerName,
                    format!("`{host}` cannot be used as a TLS server name"),
                )
                .with_source(err),
            )
        })
    }

    fn configured_crypto_provider(&self) -> Option<Arc<CryptoProvider>> {
        self.crypto_provider
            .clone()
            .or_else(|| CryptoProvider::get_default().cloned())
    }

    fn crypto_provider(&self) -> Result<Arc<CryptoProvider>, Error> {
        self.configured_crypto_provider().ok_or_else(|| {
            Error::from(TlsError::new(
                TlsErrorKind::NoCryptoProvider,
                "no rustls CryptoProvider is configured; set one with \
                 TlsConfig::with_crypto_provider or install a process default with \
                 rustls::crypto::CryptoProvider::install_default",
            ))
        })
    }
}

/// A client certificate chain and private key for mTLS.
#[cfg_attr(docsrs, doc(cfg(feature = "tls")))]
#[derive(Debug)]
pub struct ClientIdentity {
    cert_chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
}

impl Clone for ClientIdentity {
    fn clone(&self) -> Self {
        Self {
            cert_chain: self.cert_chain.clone(),
            key: self.key.clone_key(),
        }
    }
}

impl ClientIdentity {
    /// Creates a client identity from a DER certificate chain and private key.
    pub fn new(cert_chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> Self {
        Self { cert_chain, key }
    }

    /// Returns the client certificate chain.
    pub fn cert_chain(&self) -> &[CertificateDer<'static>] {
        &self.cert_chain
    }
}

impl fmt::Display for ClientIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "client identity with {} certificate(s)",
            self.cert_chain.len()
        )
    }
}

pub(crate) async fn connect_tls(
    tcp: TcpStream,
    config: Arc<ClientConfig>,
    server_name: ServerName<'static>,
) -> Result<TlsStream<TcpStream>, Error> {
    tokio_rustls::TlsConnector::from(config)
        .connect(server_name, tcp)
        .await
        .map_err(|err| Error::from(handshake_error(err)))
}

pub(crate) fn handshake_error(err: io::Error) -> TlsError {
    let kind = match err
        .get_ref()
        .and_then(|source| source.downcast_ref::<rustls::Error>())
    {
        Some(rustls::Error::InvalidCertificate(_)) => TlsErrorKind::CertificateVerification,
        Some(_) => TlsErrorKind::Handshake,
        None => TlsErrorKind::Handshake,
    };
    let message = match kind {
        TlsErrorKind::CertificateVerification => {
            format!("server certificate was rejected: {err}")
        }
        _ => format!("TLS handshake failed: {err}"),
    };
    TlsError::new(kind, message).with_source(err)
}
