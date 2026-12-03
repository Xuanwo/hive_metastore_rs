//! Composable byte transports for the HMS Thrift protocol.
//!
//! The transport stack turns a TCP connection into an
//! [`AsyncRead`] + [`AsyncBufRead`] + [`AsyncWrite`] byte stream:
//!
//! ```text
//! TCP --(optional TLS/mTLS)--> Buffered | Framed --> protocol writer/reader
//! ```
//!
//! [`Buffered`] is the default, unframed transport. It buffers reads without
//! introducing message boundaries, which is what Hive's `TBufferedTransport`
//! does and what an unframed Thrift stream needs.
//!
//! [`Framed`] matches Hive's `TFramedTransport`: the writer buffers one
//! message and emits it on flush with a signed four-byte big-endian length
//! prefix, and the reader only exposes the payload of the current frame.
//!
//! TLS is optional and lives behind the `tls` feature. That feature enables
//! rustls without a crypto provider or native C and assembly dependencies.
//!
//! RPC replies on a framed transport must be read through
//! [`Transport::next_frame`], which bounds the read to one frame. Direct
//! [`AsyncBufRead`] access concatenates frames and is not a valid reply
//! boundary.
#![cfg_attr(
    feature = "tls",
    doc = "\nSee the [crypto provider configuration](struct.TlsConfig.html#crypto-provider-selection) for a verified pure-Rust TLS setup."
)]

mod buffered;
mod framed;
#[cfg(feature = "tls")]
mod tls;
#[cfg(all(test, feature = "tls"))]
mod tls_liveness;

pub use buffered::Buffered;
pub use framed::{FrameReader, Framed};
#[cfg(feature = "tls")]
#[cfg_attr(docsrs, doc(cfg(feature = "tls")))]
pub use tls::{ClientIdentity, TlsConfig};

use std::io;
#[cfg(feature = "tls")]
use std::io::Read;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use crate::error::{ConfigError, Error, TransportError, TransportStage};
#[cfg(feature = "tls")]
use crate::observe::trace_event;

/// How the transport frames Thrift messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Framing {
    /// The default, unframed transport (`TBufferedTransport`).
    #[default]
    Buffered,
    /// The four-byte length prefixed transport (`TFramedTransport`).
    Framed,
}

/// The authentication mode a connection will use.
///
/// This only selects the transport constraints; the SASL mechanisms
/// themselves live in the authentication layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum AuthMode {
    /// No SASL: the connection uses an optional user/group identity
    /// (`set_ugi`) or no authentication at all.
    #[default]
    NoAuth,
    /// SASL is negotiated after the connection is established.
    ///
    /// Use [`SaslTransport::connect`](crate::sasl::SaslTransport::connect);
    /// the unauthenticated [`Transport::connect`] rejects this mode so a
    /// caller cannot silently skip authentication. A
    /// [`ClientBuilder`](crate::ClientBuilder) selects this mode from its
    /// `sasl` configuration, so a client only sets it here when it also passes
    /// a `SaslConfig`.
    Sasl,
}

/// A validated transport configuration.
///
/// Create one with [`TransportConfig::builder`]. A
/// [`ClientBuilder`](crate::ClientBuilder) derives the authentication mode
/// from its own `sasl` configuration; direct users of [`Transport`] and
/// [`crate::sasl::SaslTransport`] select [`AuthMode`] here.
#[derive(Debug, Clone)]
pub struct TransportConfig {
    framing: Framing,
    auth: AuthMode,
    max_frame_size: usize,
    #[cfg(feature = "tls")]
    tls: Option<TlsConfig>,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            framing: Framing::Buffered,
            auth: AuthMode::NoAuth,
            max_frame_size: i32::MAX as usize,
            #[cfg(feature = "tls")]
            tls: None,
        }
    }
}

impl TransportConfig {
    /// Returns a builder for a transport configuration.
    ///
    /// ```
    /// use hive_metastore::transport::{Framing, TransportConfig};
    ///
    /// let config = TransportConfig::builder()
    ///     .framing(Framing::Framed)
    ///     .max_frame_size(16 * 1024 * 1024)
    ///     .build()?;
    /// assert_eq!(config.framing(), Framing::Framed);
    /// assert_eq!(config.max_frame_size(), 16 * 1024 * 1024);
    ///
    /// let error = TransportConfig::builder()
    ///     .max_frame_size(0)
    ///     .build()
    ///     .unwrap_err();
    /// assert!(error.is_config());
    /// # Ok::<(), hive_metastore::Error>(())
    /// ```
    pub fn builder() -> TransportConfigBuilder {
        TransportConfigBuilder {
            config: TransportConfig::default(),
        }
    }

    /// Returns the configured message framing.
    pub fn framing(&self) -> Framing {
        self.framing
    }

    /// Returns the configured authentication mode.
    pub fn auth(&self) -> AuthMode {
        self.auth
    }

    /// Returns the effective maximum accepted frame size.
    ///
    /// The wire format's signed four-byte length prefix caps this at
    /// `i32::MAX`; smaller configured limits are kept as configured.
    pub fn max_frame_size(&self) -> usize {
        self.max_frame_size
    }

    /// Returns the TLS configuration, if any.
    #[cfg(feature = "tls")]
    #[cfg_attr(docsrs, doc(cfg(feature = "tls")))]
    pub fn tls(&self) -> Option<&TlsConfig> {
        self.tls.as_ref()
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.auth == AuthMode::Sasl && self.framing == Framing::Framed {
            return Err(Error::from(ConfigError::SaslWithFramedTransport));
        }
        if self.max_frame_size == 0 {
            return Err(Error::from(ConfigError::ZeroMaxFrameSize));
        }
        #[cfg(feature = "tls")]
        if let Some(tls) = &self.tls {
            tls.validate()?;
        }
        Ok(())
    }

    /// Returns whether the transport will be protected by TLS.
    ///
    /// This reports configuration, not an established connection: a client
    /// validates it before dialing, while a connected [`Transport`] reports the
    /// completed handshake through [`Transport::is_tls`].
    pub(crate) fn is_confidential(&self) -> bool {
        #[cfg(feature = "tls")]
        {
            self.tls.is_some()
        }
        #[cfg(not(feature = "tls"))]
        {
            false
        }
    }

    /// Returns a copy of this configuration with a different authentication
    /// mode.
    ///
    /// [`crate::ClientBuilder::sasl`] is the single source of SASL mode for a
    /// client, so the client derives the mode instead of asking callers to set
    /// both places. Direct transport callers still select the mode explicitly.
    pub(crate) fn with_auth(mut self, auth: AuthMode) -> Self {
        self.auth = auth;
        self
    }

    /// Returns a copy of this configuration with a different framing.
    pub(crate) fn with_framing(mut self, framing: Framing) -> Self {
        self.framing = framing;
        self
    }

    /// Returns a copy of this configuration with a different frame-size limit.
    ///
    /// Values above `i32::MAX` are clamped to the wire limit.
    pub(crate) fn with_max_frame_size(mut self, max_frame_size: usize) -> Self {
        self.max_frame_size = max_frame_size.min(i32::MAX as usize);
        self
    }

    /// Returns a copy of this configuration with TLS enabled.
    #[cfg(feature = "tls")]
    pub(crate) fn with_tls(mut self, tls: TlsConfig) -> Self {
        self.tls = Some(tls);
        self
    }
}

/// Builds and validates a [`TransportConfig`].
#[derive(Debug, Clone)]
pub struct TransportConfigBuilder {
    config: TransportConfig,
}

impl TransportConfigBuilder {
    /// Selects the message framing.
    pub fn framing(mut self, framing: Framing) -> Self {
        self.config = self.config.with_framing(framing);
        self
    }

    /// Selects the authentication mode.
    pub fn auth(mut self, auth: AuthMode) -> Self {
        self.config = self.config.with_auth(auth);
        self
    }

    /// Sets the maximum accepted frame size for the framed transport.
    ///
    /// The default is the largest frame the signed four-byte prefix can
    /// describe. Values above `i32::MAX` are clamped to the wire limit,
    /// while smaller values stay effective.
    pub fn max_frame_size(mut self, max_frame_size: usize) -> Self {
        self.config = self.config.with_max_frame_size(max_frame_size);
        self
    }

    /// Enables TLS for the connection.
    #[cfg(feature = "tls")]
    #[cfg_attr(docsrs, doc(cfg(feature = "tls")))]
    pub fn tls(mut self, tls: TlsConfig) -> Self {
        self.config = self.config.with_tls(tls);
        self
    }

    /// Validates the configuration.
    ///
    /// Invalid transport/auth combinations, such as SASL over the plain
    /// framed transport, are rejected here rather than when a connection is
    /// attempted.
    pub fn build(self) -> Result<TransportConfig, Error> {
        self.config.validate()?;
        Ok(self.config)
    }
}

/// A connected, configured byte transport.
///
/// The transport implements [`AsyncRead`], [`AsyncBufRead`] and
/// [`AsyncWrite`]. RPC writers operate on it directly. RPC replies use
/// [`Transport::next_frame`] for the framed transport so that one reply cannot
/// read into the next frame; the buffered transport has no frame boundaries
/// and is read directly.
#[derive(Debug)]
pub struct Transport {
    inner: TransportInner,
}

#[derive(Debug)]
enum TransportInner {
    Buffered(Buffered<Stream>),
    Framed(Framed<Stream>),
}

#[derive(Debug)]
enum Stream {
    Plain(TcpStream),
    #[cfg(feature = "tls")]
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

/// Borrows the socket through a safe OS socket view for one `peek` or `read`.
///
/// The Tokio readiness cache can lag the kernel (a peer FIN may already be in
/// the socket while the reactor has not delivered a readiness event). A probe
/// that waits for readiness would then report `Pending` for a closed socket.
/// [`socket2::SockRef`] borrows the descriptor or socket handle, so the Tokio
/// stream keeps ownership while the syscall runs directly.
fn with_native_socket<R>(
    stream: &TcpStream,
    visit: impl FnOnce(&socket2::SockRef<'_>) -> io::Result<R>,
) -> io::Result<R> {
    let socket = socket2::SockRef::from(stream);
    visit(&socket)
}

impl Stream {
    /// Returns whether the socket has no pending readable state and is still
    /// open.
    ///
    /// Plain TCP is checked with a direct non-blocking OS `peek`, so the
    /// result is not gated on the Tokio readiness cache and never consumes
    /// application bytes. TLS feeds locally available encrypted records to
    /// rustls in bounded chunks and inspects its buffered plaintext state;
    /// application plaintext is never consumed by the probe.
    fn is_idle_reusable(&mut self) -> bool {
        match self {
            Stream::Plain(stream) => {
                let mut byte = [std::mem::MaybeUninit::<u8>::uninit(); 1];
                match with_native_socket(stream, |socket| socket.peek(&mut byte)) {
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => true,
                    Ok(0) => false,
                    Ok(_) => false,
                    Err(_) => false,
                }
            }
            #[cfg(feature = "tls")]
            Stream::Tls(stream) => tls_idle_reusable(stream),
        }
    }
}

/// Upper bound for encrypted TLS bytes examined by one idle probe.
///
/// The bound keeps a malicious or noisy peer from making checkout process an
/// unbounded stream of control records. Reaching it is not evidence of a
/// closed connection, so the connection remains reusable.
#[cfg(feature = "tls")]
const MAX_IDLE_TLS_PROBE_BYTES: usize = 1024 * 1024;

/// Checks TLS state without consuming application plaintext.
///
/// The underlying TCP stream is read into an encrypted-only buffer and fed to
/// rustls directly. Control records such as `NewSessionTicket` are processed,
/// while application bytes stay in rustls' plaintext buffer and are reported
/// as not reusable. The loop is bounded and only inspects locally available
/// bytes; it never waits for a readiness event.
#[cfg(feature = "tls")]
fn tls_idle_reusable(stream: &mut tokio_rustls::client::TlsStream<TcpStream>) -> bool {
    let (tcp, session) = stream.get_mut();

    // A previous request may already have left plaintext or close_notify in
    // rustls. Inspect it before touching the socket.
    match session.reader().into_first_chunk() {
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
        Ok([]) => return false,
        Ok(_) | Err(_) => return false,
    }

    let mut inspected = 0;
    let mut encrypted = [0u8; 4096];
    let mut filled = 0;
    let mut consumed = 0;
    loop {
        if consumed < filled {
            let mut cursor = std::io::Cursor::new(&encrypted[consumed..filled]);
            let read_tls = match session.read_tls(&mut cursor) {
                Ok(read) => read,
                Err(_) => return false,
            };
            consumed += read_tls;
            if read_tls == 0 {
                // No progress means this connection cannot be probed safely.
                return false;
            }
            if session.process_new_packets().is_err() {
                return false;
            }
            match session.reader().into_first_chunk() {
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Ok([]) => return false,
                Ok(_) | Err(_) => return false,
            }
            continue;
        }

        // Every byte already read from TCP has been fed to rustls before the
        // cap is consulted, so returning reusable here never discards bytes.
        if inspected >= MAX_IDLE_TLS_PROBE_BYTES {
            return true;
        }

        match with_native_socket(tcp, |socket| {
            let mut socket: &socket2::Socket = socket;
            socket.read(&mut encrypted)
        }) {
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => return true,
            Err(_) => return false,
            Ok(0) => return false,
            Ok(read) => {
                inspected += read;
                filled = read;
                consumed = 0;
            }
        }
    }
}

impl Transport {
    /// Connects to `host:port` and applies `config`.
    ///
    /// When TLS is configured, the TLS client configuration is built before
    /// the TCP connection is attempted, so configuration and provider errors
    /// surface without touching the network.
    ///
    /// A configuration that selects [`AuthMode::Sasl`] is rejected with
    /// [`ConfigError::SaslHandshakeRequired`]; use
    /// [`SaslTransport::connect`](crate::sasl::SaslTransport::connect) so the
    /// handshake runs before the transport is exposed.
    pub async fn connect(config: &TransportConfig, host: &str, port: u16) -> Result<Self, Error> {
        config.validate()?;
        if config.auth == AuthMode::Sasl {
            return Err(Error::from(ConfigError::SaslHandshakeRequired));
        }
        Self::connect_validated(config, host, port).await
    }

    /// Connects for the SASL layer, which performs the handshake before
    /// returning a usable transport.
    pub(crate) async fn connect_for_sasl(
        config: &TransportConfig,
        host: &str,
        port: u16,
    ) -> Result<Self, Error> {
        config.validate()?;
        if config.auth != AuthMode::Sasl {
            return Err(Error::from(ConfigError::SaslAuthModeRequired));
        }
        Self::connect_validated(config, host, port).await
    }

    async fn connect_validated(
        config: &TransportConfig,
        host: &str,
        port: u16,
    ) -> Result<Self, Error> {
        #[cfg(feature = "tls")]
        let stream = match &config.tls {
            Some(tls) => {
                let client_config = tls.client_config()?;
                let server_name = tls.server_name_for(host)?;
                let tcp = connect_tcp(host, port).await?;
                match tls::connect_tls(tcp, client_config, server_name).await {
                    Ok(tls_stream) => {
                        trace_event!(
                            debug,
                            host = host,
                            port = port,
                            outcome = "ok",
                            "hms.tls.handshake"
                        );
                        Stream::Tls(Box::new(tls_stream))
                    }
                    Err(error) => {
                        trace_event!(
                            warn,
                            host = host,
                            port = port,
                            outcome = "failed",
                            category = crate::observe::error_category(&error),
                            "hms.tls.handshake"
                        );
                        return Err(error);
                    }
                }
            }
            None => Stream::Plain(connect_tcp(host, port).await?),
        };

        #[cfg(not(feature = "tls"))]
        let stream = Stream::Plain(connect_tcp(host, port).await?);

        let inner = match config.framing {
            Framing::Buffered => TransportInner::Buffered(Buffered::new(stream)),
            Framing::Framed => TransportInner::Framed(Framed::new(stream, config.max_frame_size)?),
        };
        Ok(Self { inner })
    }

    /// Returns the framing this transport was built with.
    pub fn framing(&self) -> Framing {
        match self.inner {
            TransportInner::Buffered(_) => Framing::Buffered,
            TransportInner::Framed(_) => Framing::Framed,
        }
    }

    /// Returns whether the underlying connection is protected by TLS.
    ///
    /// This is `true` only after a TLS handshake completed with the configured
    /// roots and server name. A plain TCP connection returns `false` even when
    /// the `tls` feature is enabled.
    pub fn is_tls(&self) -> bool {
        #[cfg(feature = "tls")]
        {
            let stream = match &self.inner {
                TransportInner::Buffered(inner) => inner.get_ref(),
                TransportInner::Framed(inner) => inner.get_ref(),
            };
            matches!(stream, Stream::Tls(_))
        }
        #[cfg(not(feature = "tls"))]
        {
            false
        }
    }

    /// Returns whether the current frame has been fully consumed.
    ///
    /// This is always `true` for the buffered transport, which has no frame
    /// boundaries. It is a diagnostic helper for the framed transport;
    /// [`Transport::next_frame`] is the mechanism that bounds a reply to one
    /// frame, because checking exhaustion after the fact cannot prevent a
    /// decoder from reading into the next frame.
    pub fn is_frame_exhausted(&self) -> bool {
        match &self.inner {
            TransportInner::Buffered(_) => true,
            TransportInner::Framed(framed) => framed.is_frame_exhausted(),
        }
    }

    /// Returns whether this idle transport can serve another request.
    ///
    /// This is a non-blocking check for a peer-closed socket, buffered
    /// transport state that is not at a message boundary, or unsolicited
    /// readable bytes. It never writes and never waits.
    pub(crate) fn is_idle_reusable(&mut self) -> bool {
        match &mut self.inner {
            TransportInner::Buffered(inner) => inner.is_idle_reusable(),
            TransportInner::Framed(inner) => inner.is_idle_reusable(),
        }
    }

    /// Starts the next frame and returns a reader bounded to it.
    ///
    /// Returns `Ok(None)` on a clean EOF between frames. The buffered
    /// transport has no frame boundaries; use it directly instead.
    ///
    /// This is the reply boundary for framed RPCs: decoding a reply through
    /// the returned reader cannot consume bytes from the next frame. Pass
    /// [`TransportFrameReader::frame_len`] as the framed message length to the
    /// wire decoder. If the previous frame was not fully consumed, this
    /// returns [`io::ErrorKind::InvalidData`] and the connection must be
    /// discarded.
    pub async fn next_frame(&mut self) -> io::Result<Option<TransportFrameReader<'_>>> {
        match &mut self.inner {
            TransportInner::Framed(framed) => Ok(framed
                .next_frame()
                .await?
                .map(|inner| TransportFrameReader { inner })),
            TransportInner::Buffered(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the buffered transport has no frame boundaries",
            )),
        }
    }
}

/// A reader bounded to one frame of a [`Transport`].
///
/// Created by [`Transport::next_frame`]. It implements [`AsyncRead`] and
/// [`AsyncBufRead`] over the payload of exactly one frame and yields EOF when
/// that payload is exhausted.
#[derive(Debug)]
pub struct TransportFrameReader<'a> {
    inner: FrameReader<'a, Stream>,
}

impl TransportFrameReader<'_> {
    /// Returns the frame payload length, excluding the four-byte prefix.
    ///
    /// This is the length to pass to a framed wire decoder. It is stable for
    /// the lifetime of the reader.
    pub fn frame_len(&self) -> usize {
        self.inner.frame_len()
    }

    /// Returns the number of payload bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.inner.remaining()
    }

    /// Returns whether the frame payload has been fully consumed.
    pub fn is_exhausted(&self) -> bool {
        self.inner.is_exhausted()
    }
}

impl AsyncRead for TransportFrameReader<'_> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncBufRead for TransportFrameReader<'_> {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        Pin::new(&mut self.get_mut().inner).poll_fill_buf(cx)
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        Pin::new(&mut self.get_mut().inner).consume(amt)
    }
}

async fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, Error> {
    TcpStream::connect((host, port))
        .await
        .map_err(|err| Error::from(TransportError::new(TransportStage::Connect, err)))
}

macro_rules! stream_delegate {
    ($this:expr, $stream:ident => $body:expr) => {
        match $this {
            Stream::Plain($stream) => $body,
            #[cfg(feature = "tls")]
            Stream::Tls($stream) => $body,
        }
    };
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        stream_delegate!(self.get_mut(), stream => Pin::new(stream).poll_read(cx, buf))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        stream_delegate!(self.get_mut(), stream => Pin::new(stream).poll_write(cx, buf))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        stream_delegate!(self.get_mut(), stream => Pin::new(stream).poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        stream_delegate!(self.get_mut(), stream => Pin::new(stream).poll_shutdown(cx))
    }
}

impl AsyncRead for Transport {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            TransportInner::Buffered(inner) => Pin::new(inner).poll_read(cx, buf),
            TransportInner::Framed(inner) => Pin::new(inner).poll_read(cx, buf),
        }
    }
}

impl AsyncBufRead for Transport {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        match &mut self.get_mut().inner {
            TransportInner::Buffered(inner) => Pin::new(inner).poll_fill_buf(cx),
            TransportInner::Framed(inner) => Pin::new(inner).poll_fill_buf(cx),
        }
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        match &mut self.get_mut().inner {
            TransportInner::Buffered(inner) => Pin::new(inner).consume(amt),
            TransportInner::Framed(inner) => Pin::new(inner).consume(amt),
        }
    }
}

impl AsyncWrite for Transport {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut self.get_mut().inner {
            TransportInner::Buffered(inner) => Pin::new(inner).poll_write(cx, buf),
            TransportInner::Framed(inner) => Pin::new(inner).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            TransportInner::Buffered(inner) => Pin::new(inner).poll_flush(cx),
            TransportInner::Framed(inner) => Pin::new(inner).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            TransportInner::Buffered(inner) => Pin::new(inner).poll_shutdown(cx),
            TransportInner::Framed(inner) => Pin::new(inner).poll_shutdown(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_transport_is_buffered_no_auth() {
        let config = TransportConfig::builder().build().unwrap();
        assert_eq!(config.framing(), Framing::Buffered);
        assert_eq!(config.auth(), AuthMode::NoAuth);
    }

    #[test]
    fn sasl_with_framed_transport_is_rejected() {
        let err = TransportConfig::builder()
            .framing(Framing::Framed)
            .auth(AuthMode::Sasl)
            .build()
            .unwrap_err();
        assert!(matches!(
            err.config_error(),
            Some(ConfigError::SaslWithFramedTransport)
        ));
    }

    #[test]
    fn sasl_with_buffered_transport_is_accepted() {
        let config = TransportConfig::builder()
            .framing(Framing::Buffered)
            .auth(AuthMode::Sasl)
            .build()
            .unwrap();
        assert_eq!(config.framing(), Framing::Buffered);
        assert_eq!(config.auth(), AuthMode::Sasl);
    }

    #[test]
    fn framed_without_auth_is_accepted() {
        let config = TransportConfig::builder()
            .framing(Framing::Framed)
            .build()
            .unwrap();
        assert_eq!(config.framing(), Framing::Framed);
    }

    #[test]
    fn zero_max_frame_size_is_rejected() {
        let err = TransportConfig::builder()
            .max_frame_size(0)
            .build()
            .unwrap_err();
        assert!(matches!(
            err.config_error(),
            Some(ConfigError::ZeroMaxFrameSize)
        ));
    }
}

#[cfg(test)]
mod native_eof_tests {
    use super::Stream;
    use std::io::ErrorKind;
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    #[tokio::test(flavor = "current_thread")]
    async fn peer_close_present_in_kernel_before_reactor_notification() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let native = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        native.set_nonblocking(true).unwrap();
        let tokio_socket = tokio::net::TcpStream::from_std(native.try_clone().unwrap()).unwrap();
        let mut stream = Stream::Plain(tokio_socket);
        assert!(stream.is_idle_reusable(), "quiet open socket is reusable");

        peer.shutdown(Shutdown::Write).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut probe = [0];
        loop {
            match native.peek(&mut probe) {
                Ok(0) => break,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "FIN did not reach the kernel");
                    std::thread::yield_now();
                }
                result => panic!("expected quiet socket followed by FIN, got {result:?}"),
            }
        }

        // No await or other Tokio task has run since the peer closed its write
        // half, so the Tokio readiness cache cannot have been updated.
        assert!(
            !stream.is_idle_reusable(),
            "the checkout probe must discard the socket after native peek sees EOF"
        );
    }
}
