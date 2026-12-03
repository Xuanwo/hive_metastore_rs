//! The TSASL handshake and message transport.

use std::error::Error as StdError;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinError;

use super::{LinkSecurity, Qop, SaslConfig, SaslLimits, SaslSession, SaslSessionContext};
use crate::error::{
    AuthError, AuthErrorKind, ConfigError, Error, ProtocolError, ProtocolErrorKind, TransportError,
    TransportStage,
};
#[cfg(feature = "tracing")]
use crate::observe::trace_event;
use crate::transport::{AuthMode, Framing, Transport, TransportConfig};

/// Bound on challenge/response rounds so a hostile peer cannot keep a
/// connection in negotiation forever.
const MAX_HANDSHAKE_ROUNDS: usize = 32;

/// A connected, authenticated TSASL message transport.
///
/// `SaslTransport` owns a connection whose SASL handshake has completed. Each
/// [`send_message`](Self::send_message) call writes exactly one Thrift message
/// as one TSASL record, and each [`receive_message`](Self::receive_message)
/// call reads exactly one record. The record boundary is part of the SASL
/// protocol: for `auth` the payload is the message itself, while `auth-int` and
/// `auth-conf` wrap and unwrap the payload transparently.
///
/// Use [`connect`](Self::connect) for a normal client connection. It checks
/// the mechanism's transport requirement before opening a socket, connects
/// through the transport layer (including configured TLS), and runs the
/// handshake. [`handshake`](Self::handshake) performs the same negotiation
/// over an already-connected [`Transport`], which is useful when the caller
/// owns endpoint selection or dialing.
///
/// After a successful handshake, [`send_message`](Self::send_message) reports
/// whether a failure happened before any record byte was written; an I/O
/// failure may have delivered part of the record. A failed
/// [`receive_message`](Self::receive_message) leaves the reply boundary
/// unknown. Every send or receive error requires discarding the connection.
pub struct SaslTransport {
    io: SaslIo,
    session: Box<dyn SaslSession>,
    mechanism_name: String,
    qop: Qop,
    limits: SaslLimits,
}

/// The underlying I/O of an authenticated transport.
///
/// Connections created from [`Transport`] can participate in the pool's
/// non-consuming idle check. Arbitrary [`SaslTransport::over_io`] streams do
/// not expose a peek primitive, so they are treated as reusable rather than
/// consuming their application bytes during the probe.
enum SaslIo {
    Transport(Transport),
    Custom(Box<dyn MessageIo>),
}

impl SaslIo {
    fn as_message_io(&mut self) -> &mut dyn MessageIo {
        match self {
            Self::Transport(transport) => transport,
            Self::Custom(io) => io.as_mut(),
        }
    }

    fn is_idle_reusable(&mut self) -> bool {
        match self {
            Self::Transport(transport) => transport.is_idle_reusable(),
            Self::Custom(_) => true,
        }
    }
}

impl AsyncRead for SaslIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Transport(transport) => Pin::new(transport).poll_read(cx, buf),
            Self::Custom(io) => Pin::new(io.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for SaslIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Transport(transport) => Pin::new(transport).poll_write(cx, buf),
            Self::Custom(io) => Pin::new(io.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Transport(transport) => Pin::new(transport).poll_flush(cx),
            Self::Custom(io) => Pin::new(io.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Transport(transport) => Pin::new(transport).poll_shutdown(cx),
            Self::Custom(io) => Pin::new(io.as_mut()).poll_shutdown(cx),
        }
    }
}

impl SaslTransport {
    /// Connects to `host:port` through the transport layer and authenticates
    /// with SASL.
    ///
    /// The [`TransportConfig`] must select [`AuthMode::Sasl`]; a NoAuth
    /// configuration is rejected so a caller cannot accidentally skip
    /// authentication. When `host` resolves through TLS, the TLS handshake
    /// uses the configured roots and server name before TSASL starts.
    ///
    /// A mechanism that requires a confidential transport fails with
    /// [`ConfigError::SaslRequiresTls`] before a socket is opened unless TLS is
    /// configured. The configured per-attempt deadline belongs to the caller;
    /// dropping this future aborts the connection.
    pub async fn connect(
        config: &TransportConfig,
        host: &str,
        port: u16,
        sasl: &SaslConfig,
    ) -> Result<Self, Error> {
        if config.auth() != AuthMode::Sasl {
            return Err(Error::from(ConfigError::SaslAuthModeRequired));
        }
        super::validate_transport_policy(config, sasl)?;
        // `Transport::connect_for_sasl` validates SASL + framed, TLS roots, and
        // frame limits before dialing.
        let io = Transport::connect_for_sasl(config, host, port).await?;
        Self::handshake(io, host, sasl).await
    }

    /// Performs TSASL negotiation over an already-connected transport.
    ///
    /// The transport must use the buffered (unframed) framing; SASL and plain
    /// `TFramedTransport` are mutually exclusive. When the mechanism requires
    /// a confidential link, the transport must report TLS through
    /// [`Transport::is_tls`]; otherwise the call fails with
    /// [`ConfigError::SaslRequiresTls`] before any handshake byte is written.
    pub async fn handshake(io: Transport, host: &str, sasl: &SaslConfig) -> Result<Self, Error> {
        if io.framing() != Framing::Buffered {
            return Err(Error::from(ConfigError::SaslWithFramedTransport));
        }
        let confidential = io.is_tls();
        Self::establish(SaslIo::Transport(io), host, confidential, sasl).await
    }

    /// Performs TSASL negotiation over arbitrary connected I/O.
    ///
    /// This is the extension point for transports that are not a
    /// [`Transport`], such as an in-memory test stream or an application-owned
    /// connection. The method cannot verify `security`; passing
    /// [`LinkSecurity::Confidential`] for an unverified channel defeats the
    /// PLAIN plaintext policy. Mechanisms that require confidentiality reject
    /// [`LinkSecurity::Plaintext`].
    pub async fn over_io<S>(
        io: S,
        host: &str,
        security: LinkSecurity,
        sasl: &SaslConfig,
    ) -> Result<Self, Error>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self::establish(
            SaslIo::Custom(Box::new(io)),
            host,
            security.is_confidential(),
            sasl,
        )
        .await
    }

    async fn establish(
        io: SaslIo,
        host: &str,
        confidential: bool,
        sasl: &SaslConfig,
    ) -> Result<Self, Error> {
        let outcome = Self::establish_inner(io, host, confidential, sasl).await;
        #[cfg(feature = "tracing")]
        match &outcome {
            Ok(transport) => trace_event!(
                debug,
                mechanism = sasl.mechanism_name(),
                host = host,
                outcome = "ok",
                qop = %transport.qop,
                confidential = confidential,
                "hms.sasl.handshake"
            ),
            Err(error) => trace_event!(
                warn,
                host = host,
                outcome = "failed",
                category = crate::observe::error_category(error),
                "hms.sasl.handshake"
            ),
        }
        outcome
    }

    async fn establish_inner(
        mut io: SaslIo,
        host: &str,
        confidential: bool,
        sasl: &SaslConfig,
    ) -> Result<Self, Error> {
        sasl.validate()?;
        if sasl.requires_confidential_transport() && !confidential {
            return Err(Error::from(ConfigError::SaslRequiresTls));
        }

        // `SaslConfig::validate` has already checked the static limits,
        // mechanism name, and mechanism configuration.
        let mechanism_name = sasl.mechanism_name().to_owned();

        let mut runner = SessionRunner::start(sasl, host).await?;
        let config_limits = sasl.limits();
        perform_handshake(
            io.as_message_io(),
            &mut runner,
            &mechanism_name,
            sasl.max_handshake_payload(),
        )
        .await?;

        let qop = runner.negotiated_qop()?;
        sasl.qop_policy().check(qop)?;
        let session = runner.into_session();
        let limits = effective_limits(qop, config_limits, session.as_ref())?;

        Ok(Self {
            io,
            session,
            mechanism_name,
            qop,
            limits,
        })
    }

    /// Sends exactly one Thrift message as one TSASL record.
    ///
    /// For `auth-int` and `auth-conf` the message is wrapped before it is
    /// framed. Outgoing plaintext and protected sizes are checked against the
    /// directional limits before the length prefix is written. A
    /// [`SaslSendError`] reports whether any byte could have reached the peer;
    /// a wrapping failure reports `false` but may still have changed the
    /// session, so every send error requires discarding the connection.
    ///
    /// Dropping this future while the send is in progress interrupts the
    /// write. No error is returned in that case, but bytes may already have
    /// reached the peer. Treat a cancelled send as possibly delivered and
    /// discard the transport; never return it to a pool.
    pub async fn send_message(&mut self, message: &[u8]) -> Result<(), SaslSendError> {
        if message.len() > self.limits.max_outgoing_plaintext() {
            return Err(SaslSendError::local(resource_limit(format!(
                "a {}-byte message exceeds the {} byte SASL outgoing plaintext limit",
                message.len(),
                self.limits.max_outgoing_plaintext()
            ))));
        }

        let protected = if self.qop == Qop::Auth {
            None
        } else {
            Some(self.session.wrap(message).map_err(SaslSendError::local)?)
        };
        let frame = protected.as_deref().unwrap_or(message);
        if frame.len() > self.limits.max_outgoing_protected() {
            return Err(SaslSendError::local(resource_limit(format!(
                "a {}-byte protected message exceeds the {} byte SASL outgoing protected limit",
                frame.len(),
                self.limits.max_outgoing_protected()
            ))));
        }

        let length = i32::try_from(frame.len()).map_err(|_| {
            SaslSendError::local(resource_limit(format!(
                "a {}-byte SASL frame cannot be length prefixed",
                frame.len()
            )))
        })?;
        self.io
            .write_all(&length.to_be_bytes())
            .await
            .map_err(|err| SaslSendError::after_io(transport_error(TransportStage::Write, err)))?;
        self.io
            .write_all(frame)
            .await
            .map_err(|err| SaslSendError::after_io(transport_error(TransportStage::Write, err)))?;
        self.io
            .flush()
            .await
            .map_err(|err| SaslSendError::after_io(transport_error(TransportStage::Flush, err)))
    }

    /// Receives exactly one Thrift message from one TSASL record.
    ///
    /// The four-byte length is validated against the incoming wire limit
    /// before allocation. For `auth-int` and `auth-conf` the record is
    /// unwrapped before it is returned; the resulting plaintext is checked
    /// against the incoming plaintext limit, not the outbound wrap limit. A
    /// successful call never consumes bytes from the following record.
    ///
    /// Dropping this future while a record is being read interrupts the I/O
    /// and leaves the record boundary unknown. Discard the transport; it must
    /// not be reused.
    pub async fn receive_message(&mut self) -> Result<Vec<u8>, Error> {
        let mut header = [0u8; 4];
        self.io
            .read_exact(&mut header)
            .await
            .map_err(|err| transport_error(TransportStage::Read, err))?;
        let length = i32::from_be_bytes(header);
        if length < 0 {
            return Err(malformed(format!(
                "received a negative SASL frame length {length}"
            )));
        }
        let length = length as usize;
        if length > self.limits.max_incoming_wire() {
            return Err(resource_limit(format!(
                "a {length}-byte SASL frame exceeds the {} byte incoming wire limit",
                self.limits.max_incoming_wire()
            )));
        }

        let mut frame = allocate(length, "SASL frame")?;
        self.io
            .read_exact(&mut frame)
            .await
            .map_err(|err| transport_error(TransportStage::Read, err))?;

        let message = if self.qop == Qop::Auth {
            frame
        } else {
            self.session.unwrap(&frame)?
        };
        if message.len() > self.limits.max_incoming_plaintext() {
            return Err(resource_limit(format!(
                "a {}-byte message exceeds the {} byte SASL incoming plaintext limit",
                message.len(),
                self.limits.max_incoming_plaintext()
            )));
        }
        Ok(message)
    }

    /// Returns the negotiated quality of protection.
    pub fn qop(&self) -> Qop {
        self.qop
    }

    /// Returns the mechanism name that was negotiated.
    pub fn mechanism_name(&self) -> &str {
        &self.mechanism_name
    }

    /// Returns the effective directional limits for this connection.
    ///
    /// These are the smaller of the configured limits and, for protected
    /// connections, the negotiated session limits.
    pub fn limits(&self) -> SaslLimits {
        self.limits
    }

    /// Returns whether this idle authenticated transport can serve another
    /// request.
    ///
    /// A connection created from [`Transport`] delegates to its non-consuming
    /// socket probe. That preserves pending TLS/SASL application bytes and
    /// still observes EOF. Arbitrary [`SaslTransport::over_io`] streams have
    /// no peek primitive, so they are treated as reusable instead of reading
    /// and consuming bytes.
    pub(crate) fn is_idle_reusable(&mut self) -> bool {
        self.io.is_idle_reusable()
    }

    /// Shuts down the underlying connection.
    ///
    /// No SASL close message exists in TSASL; this is the transport shutdown.
    pub async fn shutdown(&mut self) -> Result<(), Error> {
        self.io
            .shutdown()
            .await
            .map_err(|err| transport_error(TransportStage::Shutdown, err))
    }
}

impl fmt::Debug for SaslTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaslTransport")
            .field("mechanism", &self.mechanism_name)
            .field("qop", &self.qop)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// A failed SASL message send.
///
/// [`may_have_sent`](Self::may_have_sent) is `false` only when validation,
/// wrapping, or a size check rejected the message before the four-byte length
/// prefix was written. An I/O failure at any later point reports `true`.
///
/// A wrapping failure reports `false` before any I/O but can still change the
/// session state. Callers must discard the connection after every send error,
/// even when `may_have_sent` is `false`.
#[derive(Debug)]
pub struct SaslSendError {
    error: Error,
    may_have_sent: bool,
}

impl SaslSendError {
    fn local(error: Error) -> Self {
        Self {
            error,
            may_have_sent: false,
        }
    }

    fn after_io(error: Error) -> Self {
        Self {
            error,
            may_have_sent: true,
        }
    }

    /// Returns the underlying error.
    pub fn error(&self) -> &Error {
        &self.error
    }

    /// Consumes this error and returns the underlying error.
    pub fn into_error(self) -> Error {
        self.error
    }

    /// Returns whether any byte of the record could have reached the peer.
    ///
    /// `false` means the failure happened before the length prefix was
    /// written. It is safe to fail over a mutating RPC in that case, but the
    /// connection must still be discarded because wrapping may have changed
    /// the session state.
    pub fn may_have_sent(&self) -> bool {
        self.may_have_sent
    }
}

impl fmt::Display for SaslSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl StdError for SaslSendError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&self.error)
    }
}

trait MessageIo: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T> MessageIo for T where T: AsyncRead + AsyncWrite + Unpin + Send {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaslStatus {
    Start,
    Ok,
    Bad,
    Error,
    Complete,
}

impl SaslStatus {
    fn to_byte(self) -> u8 {
        match self {
            Self::Start => 0x01,
            Self::Ok => 0x02,
            Self::Bad => 0x03,
            Self::Error => 0x04,
            Self::Complete => 0x05,
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Start),
            0x02 => Some(Self::Ok),
            0x03 => Some(Self::Bad),
            0x04 => Some(Self::Error),
            0x05 => Some(Self::Complete),
            _ => None,
        }
    }
}

impl fmt::Display for SaslStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Start => "START",
            Self::Ok => "OK",
            Self::Bad => "BAD",
            Self::Error => "ERROR",
            Self::Complete => "COMPLETE",
        })
    }
}

/// Runs one session, moving blocking mechanism calls to the blocking pool.
struct SessionRunner {
    session: Option<Box<dyn SaslSession>>,
    blocking: bool,
    limit: Arc<Semaphore>,
}

impl SessionRunner {
    async fn start(sasl: &SaslConfig, host: &str) -> Result<Self, Error> {
        let blocking = sasl.blocking_io();
        let limit = sasl.blocking_limit();
        let qop_policy = sasl.qop_policy();
        let session = if blocking {
            let permit = acquire_blocking_permit(&limit).await?;
            let factory = sasl.shared_factory();
            let host = host.to_owned();
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                factory.create_session(&SaslSessionContext::new(&host, qop_policy))
            })
            .await
            .map_err(blocking_task_error)??
        } else {
            sasl.factory()
                .create_session(&SaslSessionContext::new(host, qop_policy))?
        };
        Ok(Self {
            session: Some(session),
            blocking,
            limit,
        })
    }

    async fn initial_response(&mut self) -> Result<Vec<u8>, Error> {
        if !self.blocking {
            return self
                .session
                .as_mut()
                .expect("the session is present before the handshake completes")
                .initial_response();
        }

        let session = self
            .session
            .take()
            .expect("the session is present before the handshake completes");
        let permit = acquire_blocking_permit(&self.limit).await?;
        let (result, session) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut session = session;
            let result = session.initial_response();
            (result, session)
        })
        .await
        .map_err(blocking_task_error)?;
        self.session = Some(session);
        result
    }

    async fn evaluate_challenge(&mut self, challenge: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.blocking {
            return self
                .session
                .as_mut()
                .expect("the session is present before the handshake completes")
                .evaluate_challenge(challenge);
        }

        let session = self
            .session
            .take()
            .expect("the session is present before the handshake completes");
        let challenge = challenge.to_vec();
        let permit = acquire_blocking_permit(&self.limit).await?;
        let (result, session) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut session = session;
            let result = session.evaluate_challenge(&challenge);
            (result, session)
        })
        .await
        .map_err(blocking_task_error)?;
        self.session = Some(session);
        result
    }

    fn is_complete(&self) -> bool {
        self.session
            .as_ref()
            .expect("the session is present before the handshake completes")
            .is_complete()
    }

    fn negotiated_qop(&self) -> Result<Qop, Error> {
        self.session
            .as_ref()
            .expect("the session is present after the handshake completes")
            .negotiated_qop()
    }

    fn into_session(self) -> Box<dyn SaslSession> {
        self.session
            .expect("the session is present after the handshake completes")
    }
}

async fn acquire_blocking_permit(limit: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, Error> {
    limit.clone().acquire_owned().await.map_err(|_| {
        Error::from(AuthError::new(
            AuthErrorKind::Negotiation,
            "the SASL blocking task pool was closed",
        ))
    })
}

fn blocking_task_error(error: JoinError) -> Error {
    Error::from(AuthError::new(
        AuthErrorKind::Negotiation,
        format!("a blocking SASL task failed: {error}"),
    ))
}

async fn perform_handshake(
    io: &mut dyn MessageIo,
    session: &mut SessionRunner,
    mechanism_name: &str,
    max_payload: usize,
) -> Result<(), Error> {
    // Compute the initial response before START so a failing or oversized
    // mechanism does not leave a half-open negotiation on the wire.
    let initial_response = session.initial_response().await?;
    check_payload_len(&initial_response, max_payload)?;
    let initial_status = if session.is_complete() {
        SaslStatus::Complete
    } else {
        SaslStatus::Ok
    };

    write_sasl_message(
        io,
        SaslStatus::Start,
        mechanism_name.as_bytes(),
        max_payload,
    )
    .await?;
    write_sasl_message(io, initial_status, &initial_response, max_payload).await?;

    let mut last_status = None;
    let mut rounds = 0;
    while !session.is_complete() {
        rounds += 1;
        if rounds > MAX_HANDSHAKE_ROUNDS {
            return Err(auth_negotiation(format!(
                "the SASL handshake exceeded {MAX_HANDSHAKE_ROUNDS} challenge rounds"
            )));
        }

        let (status, challenge) = read_sasl_message(io, max_payload).await?;
        check_negotiation_status(status, &challenge)?;

        let response = session.evaluate_challenge(&challenge).await?;
        if status == SaslStatus::Complete {
            if !session.is_complete() {
                return Err(auth_negotiation(
                    "the server completed the SASL handshake before the client did",
                ));
            }
            last_status = Some(SaslStatus::Complete);
            break;
        }

        let response_status = if session.is_complete() {
            SaslStatus::Complete
        } else {
            SaslStatus::Ok
        };
        write_sasl_message(io, response_status, &response, max_payload).await?;
        last_status = Some(SaslStatus::Ok);
    }

    // A client that is complete still waits for the server's final COMPLETE,
    // unless the server already sent it as the last challenge.
    if last_status != Some(SaslStatus::Complete) {
        let (status, payload) = read_sasl_message(io, max_payload).await?;
        if status != SaslStatus::Complete {
            check_negotiation_status(status, &payload)?;
            return Err(malformed(format!(
                "expected a final SASL COMPLETE message, received {status}"
            )));
        }
    }

    Ok(())
}

fn check_negotiation_status(status: SaslStatus, payload: &[u8]) -> Result<(), Error> {
    match status {
        SaslStatus::Bad | SaslStatus::Error => {
            let message = String::from_utf8_lossy(payload);
            Err(Error::from(AuthError::new(
                AuthErrorKind::Negotiation,
                format!("the server rejected SASL negotiation with {status}: {message}"),
            )))
        }
        SaslStatus::Start => Err(malformed(
            "the server sent a START message during an established handshake",
        )),
        SaslStatus::Ok | SaslStatus::Complete => Ok(()),
    }
}

fn check_payload_len(payload: &[u8], max_payload: usize) -> Result<(), Error> {
    if payload.len() > max_payload {
        return Err(resource_limit(format!(
            "a {}-byte SASL handshake payload exceeds the {max_payload} byte limit",
            payload.len()
        )));
    }
    Ok(())
}

async fn write_sasl_message(
    io: &mut dyn MessageIo,
    status: SaslStatus,
    payload: &[u8],
    max_payload: usize,
) -> Result<(), Error> {
    check_payload_len(payload, max_payload)?;
    let length = i32::try_from(payload.len()).map_err(|_| {
        resource_limit(format!(
            "a {}-byte SASL handshake payload cannot be length prefixed",
            payload.len()
        ))
    })?;
    let mut header = [0u8; 5];
    header[0] = status.to_byte();
    header[1..].copy_from_slice(&length.to_be_bytes());

    io.write_all(&header)
        .await
        .map_err(|err| transport_error(TransportStage::Write, err))?;
    io.write_all(payload)
        .await
        .map_err(|err| transport_error(TransportStage::Write, err))?;
    io.flush()
        .await
        .map_err(|err| transport_error(TransportStage::Flush, err))
}

#[cfg(feature = "__internal")]
pub(crate) async fn fuzz_handshake_stream(input: &[u8]) -> usize {
    struct ReadOnlyIo<'a> {
        input: &'a [u8],
    }

    impl AsyncRead for ReadOnlyIo<'_> {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            let len = self.input.len().min(buf.remaining());
            if len != 0 {
                buf.put_slice(&self.input[..len]);
                self.input = &self.input[len..];
            }
            std::task::Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for ReadOnlyIo<'_> {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            _buf: &[u8],
        ) -> std::task::Poll<io::Result<usize>> {
            std::task::Poll::Ready(Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the fuzz handshake input is read-only",
            )))
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    let mut io = ReadOnlyIo { input };
    let mut messages = 0;
    while !io.input.is_empty() && messages < 64 {
        if read_sasl_message(&mut io, 64 * 1024).await.is_err() {
            break;
        }
        messages += 1;
    }
    messages
}

async fn read_sasl_message(
    io: &mut dyn MessageIo,
    max_payload: usize,
) -> Result<(SaslStatus, Vec<u8>), Error> {
    let mut header = [0u8; 5];
    io.read_exact(&mut header)
        .await
        .map_err(|err| transport_error(TransportStage::Read, err))?;

    let status = SaslStatus::from_byte(header[0])
        .ok_or_else(|| malformed(format!("invalid SASL status byte 0x{:02x}", header[0])))?;
    let length = i32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    if length < 0 {
        return Err(malformed(format!(
            "received a negative SASL handshake payload length {length}"
        )));
    }
    let length = length as usize;
    if length > max_payload {
        return Err(resource_limit(format!(
            "a {length}-byte SASL handshake payload exceeds the {max_payload} byte limit"
        )));
    }

    let mut payload = allocate(length, "SASL handshake payload")?;
    io.read_exact(&mut payload)
        .await
        .map_err(|err| transport_error(TransportStage::Read, err))?;
    Ok((status, payload))
}

fn effective_limits(
    qop: Qop,
    config: SaslLimits,
    session: &dyn SaslSession,
) -> Result<SaslLimits, Error> {
    if qop == Qop::Auth {
        // RFC 4752 sets the advertised buffer size to zero when no security
        // layer is selected. Protected-token limits do not apply without
        // wrapping, so the configured transport limits are the whole contract.
        return Ok(config);
    }

    let session_limits = SaslLimits::new(
        session.max_outgoing_plaintext(),
        session.max_outgoing_protected(),
        session.max_incoming_wire(),
        session.max_incoming_plaintext(),
    );
    if session_limits.has_zero_limit() {
        return Err(auth_negotiation(
            "the SASL session advertises a zero directional limit for a protected connection",
        ));
    }

    Ok(SaslLimits::new(
        config
            .max_outgoing_plaintext()
            .min(session_limits.max_outgoing_plaintext()),
        config
            .max_outgoing_protected()
            .min(session_limits.max_outgoing_protected()),
        config
            .max_incoming_wire()
            .min(session_limits.max_incoming_wire()),
        config
            .max_incoming_plaintext()
            .min(session_limits.max_incoming_plaintext()),
    ))
}

fn allocate(length: usize, what: &str) -> Result<Vec<u8>, Error> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(length)
        .map_err(|_| resource_limit(format!("could not allocate {length} bytes for a {what}")))?;
    buffer.resize(length, 0);
    Ok(buffer)
}

fn transport_error(stage: TransportStage, source: io::Error) -> Error {
    Error::from(TransportError::new(stage, source))
}

fn auth_negotiation(message: impl Into<String>) -> Error {
    Error::from(AuthError::new(AuthErrorKind::Negotiation, message))
}

fn malformed(message: impl Into<String>) -> Error {
    Error::from(ProtocolError::new(ProtocolErrorKind::Malformed, message))
}

fn resource_limit(message: impl Into<String>) -> Error {
    Error::from(ProtocolError::new(
        ProtocolErrorKind::ResourceLimit,
        message,
    ))
}
