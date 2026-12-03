//! One established connection and its message-oriented I/O.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Instant;

use tokio::io::AsyncWriteExt;
use tokio::sync::OwnedSemaphorePermit;

use crate::error::{Error, ProtocolError, ProtocolErrorKind, TransportError, TransportStage};
#[cfg(feature = "tracing")]
use crate::observe::trace_event;
use crate::transport::Transport;
use crate::wire::{
    ApplicationExceptionKind, MessageType, Reply, ThriftResult, WireConfig, WireError,
    encode_message, read_response, read_response_framed, read_response_payload,
};

use super::pool::PoolKey;

/// A boxed future used by the object-safe authenticated-transport seam.
pub(crate) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A failed send and whether request bytes may have reached the peer.
#[derive(Debug)]
pub(crate) struct SendError {
    pub(crate) error: Error,
    pub(crate) may_have_sent: bool,
}

/// A failed reply read and whether the server explicitly rejected the request.
#[derive(Debug)]
pub(crate) struct ReceiveError {
    pub(crate) error: Error,
    /// The complete, identity-matched reply was a `UNKNOWN_METHOD`
    /// application exception. The connection is still protocol-clean.
    pub(crate) definitive: bool,
}

impl SendError {
    fn new(error: Error, may_have_sent: bool) -> Self {
        Self {
            error,
            may_have_sent,
        }
    }
}

/// A ready, authenticated message transport.
///
/// The authentication layer owns record framing and QOP wrapping. The client
/// only needs whole-message operations so that a Thrift reply is never decoded
/// across a record boundary and a partially written message can be identified
/// as unsafe to retry.
#[allow(dead_code)]
pub(crate) trait AuthenticatedMessageTransport: Send + 'static {
    fn send_message<'a>(&'a mut self, payload: &'a [u8]) -> BoxFuture<'a, Result<(), SendError>>;
    fn receive_message<'a>(&'a mut self) -> BoxFuture<'a, Result<Vec<u8>, Error>>;

    /// Returns whether this idle transport can be reused for another request.
    ///
    /// Implementations that can inspect their underlying socket override
    /// this. The default preserves the historical behaviour for custom test
    /// transports.
    fn is_reusable(&mut self) -> bool {
        true
    }
}

/// The transport shape of one connection.
pub(crate) enum ConnectionKind {
    Buffered(Transport),
    Framed(Transport),
    /// A ready SASL or otherwise message-oriented transport.
    #[allow(dead_code)]
    Authenticated(Box<dyn AuthenticatedMessageTransport>),
}

impl ConnectionKind {
    pub(crate) fn from_transport(transport: Transport) -> Self {
        match transport.framing() {
            crate::transport::Framing::Buffered => Self::Buffered(transport),
            crate::transport::Framing::Framed => Self::Framed(transport),
        }
    }
}

/// A pooled connection.
///
/// The connection is owned exclusively while a request is in flight. It is
/// returned to the pool only by [`super::Pool::put`] after the complete
/// matching reply has been consumed. Any error or dropped future drops the
/// connection instead.
pub(crate) struct Connection {
    key: PoolKey,
    kind: ConnectionKind,
    seqid: i32,
    dirty: bool,
    created_at: Instant,
    /// The concurrent-request slot held while this connection is in use.
    ///
    /// The pool drops this permit after the connection is returned, so an
    /// idle connection does not consume a slot and a waiter can check it out.
    connection_permit: Option<OwnedSemaphorePermit>,
    /// Catalog capability observed on this exact connection.
    ///
    /// The client probes `get_catalogs` before the first non-default catalog
    /// RPC on a connection. A reconnect starts a new `Connection` with `None`,
    /// so a failover to a Hive 2.3 endpoint cannot reuse a capability learned
    /// from another endpoint.
    catalog_support: Option<bool>,
    /// Hive 4 statistics-capability observed on this exact connection.
    ///
    /// The client probes a Hive 4-only read RPC before sending a statistics
    /// request that carries an engine or snapshot precondition. A reconnect
    /// starts a new `Connection` with `None`, so a failover to a Hive 3
    /// endpoint cannot reuse a capability learned from another endpoint.
    hive4_stats_support: Option<bool>,
}

// This impl exists only to report dirty drops. Keep it out of builds without
// the tracing feature so a default build carries no instrumentation-only drop
// glue.
#[cfg(feature = "tracing")]
impl Drop for Connection {
    fn drop(&mut self) {
        if self.dirty {
            trace_event!(
                warn,
                endpoint = %self.key.endpoint(),
                reason = "dirty",
                "hms.connection.dropped"
            );
        }
    }
}

impl Connection {
    pub(crate) fn new(key: PoolKey, kind: ConnectionKind, created_at: Instant) -> Self {
        Self {
            key,
            kind,
            seqid: 0,
            dirty: false,
            created_at,
            connection_permit: None,
            catalog_support: None,
            hive4_stats_support: None,
        }
    }

    pub(crate) fn key(&self) -> &PoolKey {
        &self.key
    }

    pub(crate) fn created_at(&self) -> Instant {
        self.created_at
    }

    pub(crate) fn is_clean(&self) -> bool {
        !self.dirty
    }

    /// Attaches the concurrent-request slot acquired for this connection.
    pub(crate) fn attach_permit(&mut self, permit: OwnedSemaphorePermit) {
        self.connection_permit = Some(permit);
    }

    /// Removes the concurrent-request slot, releasing it when the returned
    /// value is dropped.
    pub(crate) fn take_permit(&mut self) -> Option<OwnedSemaphorePermit> {
        self.connection_permit.take()
    }

    /// Returns whether an idle connection can serve another request without
    /// writing into a peer that has already closed it.
    ///
    /// This is a single non-blocking poll. Pending means the peer has not sent
    /// anything and the connection is reusable. EOF, an I/O error, unsolicited
    /// readable bytes, or a partially consumed transport all mean the
    /// connection must be discarded. No application bytes are consumed by the
    /// plain-TCP check.
    pub(crate) fn is_reusable(&mut self) -> bool {
        if !self.is_clean() {
            return false;
        }
        match &mut self.kind {
            ConnectionKind::Buffered(transport) => transport.is_idle_reusable(),
            ConnectionKind::Framed(transport) => transport.is_idle_reusable(),
            ConnectionKind::Authenticated(transport) => transport.is_reusable(),
        }
    }

    /// Returns the catalog capability observed on this connection.
    pub(crate) fn catalog_support(&self) -> Option<bool> {
        self.catalog_support
    }

    /// Records the catalog capability for this connection.
    pub(crate) fn set_catalog_support(&mut self, supported: bool) {
        self.catalog_support = Some(supported);
    }

    /// Returns the sequence id for the next request on this connection.
    pub(crate) fn next_seqid(&self) -> i32 {
        self.seqid
    }

    /// Marks the connection dirty before the first possible write.
    pub(crate) fn begin_request(&mut self) {
        self.dirty = true;
    }

    /// Returns the Hive 4 statistics capability observed on this connection.
    pub(crate) fn hive4_stats_support(&self) -> Option<bool> {
        self.hive4_stats_support
    }

    /// Records the Hive 4 statistics capability for this connection.
    pub(crate) fn set_hive4_stats_support(&mut self, supported: bool) {
        self.hive4_stats_support = Some(supported);
    }

    /// Marks the connection clean after the complete matching reply.
    pub(crate) fn complete_reply(&mut self) {
        self.seqid = self.seqid.wrapping_add(1);
        self.dirty = false;
    }

    /// Writes one encoded Thrift message.
    pub(crate) async fn send(&mut self, payload: &[u8]) -> Result<(), SendError> {
        match &mut self.kind {
            ConnectionKind::Buffered(transport) => {
                write_counted(
                    transport,
                    payload,
                    WriteMode::Direct {
                        tls: transport.is_tls(),
                    },
                )
                .await
            }
            ConnectionKind::Framed(transport) => {
                write_counted(transport, payload, WriteMode::Framed).await
            }
            ConnectionKind::Authenticated(transport) => transport.send_message(payload).await,
        }
    }

    /// Reads and validates one complete reply.
    pub(crate) async fn receive<Res>(
        &mut self,
        config: WireConfig,
        method: &str,
        seqid: i32,
    ) -> Result<Reply<Res::Success, Res::Declared>, ReceiveError>
    where
        Res: ThriftResult,
    {
        match &mut self.kind {
            ConnectionKind::Buffered(transport) => {
                read_response::<_, Res>(transport, config, method, seqid)
                    .await
                    .map_err(classify_receive_error)
            }
            ConnectionKind::Framed(transport) => {
                let Some(mut frame) = transport.next_frame().await.map_err(|err| ReceiveError {
                    error: Error::from(TransportError::new(TransportStage::Read, err)),
                    definitive: false,
                })?
                else {
                    return Err(ReceiveError {
                        error: Error::from(TransportError::new(
                            TransportStage::Read,
                            io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "the server closed the connection before sending a reply",
                            ),
                        )),
                        definitive: false,
                    });
                };
                let frame_len = frame.frame_len();
                read_response_framed::<_, Res>(&mut frame, config, method, seqid, frame_len)
                    .await
                    .map_err(classify_receive_error)
            }
            ConnectionKind::Authenticated(transport) => {
                let payload = transport
                    .receive_message()
                    .await
                    .map_err(|error| ReceiveError {
                        error,
                        definitive: false,
                    })?;
                read_response_payload::<Res>(&payload, config, method, seqid)
                    .await
                    .map_err(classify_receive_error)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum WriteMode {
    /// Writes go directly to the socket. `tls` records whether a zero
    /// plaintext byte count still proves that no byte reached the wire.
    Direct { tls: bool },
    /// Writes are buffered in memory until flush; only flush may reach the
    /// socket.
    Framed,
}

impl WriteMode {
    /// Returns whether a write-phase error may already have reached the peer.
    fn may_have_sent_after_write_error(self, written: usize) -> bool {
        match self {
            Self::Direct { tls } => tls || written > 0,
            // `Framed::write` only appends to its in-memory frame buffer.
            Self::Framed => false,
        }
    }
}

async fn write_counted<W>(writer: &mut W, payload: &[u8], mode: WriteMode) -> Result<(), SendError>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut written = 0usize;
    while written < payload.len() {
        match writer.write(&payload[written..]).await {
            Ok(0) => {
                return Err(SendError::new(
                    Error::from(TransportError::new(
                        TransportStage::Write,
                        io::ErrorKind::WriteZero.into(),
                    )),
                    mode.may_have_sent_after_write_error(written),
                ));
            }
            Ok(n) => written += n,
            Err(err) => {
                return Err(SendError::new(
                    Error::from(TransportError::new(TransportStage::Write, err)),
                    mode.may_have_sent_after_write_error(written),
                ));
            }
        }
    }

    match writer.flush().await {
        Ok(()) => Ok(()),
        Err(err) => Err(SendError::new(
            Error::from(TransportError::new(TransportStage::Flush, err)),
            // Framed writes buffer the payload; a flush failure may have sent a
            // prefix or part of the frame. Direct writes already reached the
            // socket through the loop above.
            match mode {
                WriteMode::Direct { tls } => tls || written > 0,
                WriteMode::Framed => true,
            },
        )),
    }
}

/// Maps a wire error observed while encoding to the public error model.
pub(crate) fn map_encode_error(error: WireError) -> Error {
    match error {
        WireError::EncodeMessageLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("encoded message exceeds the {limit}-byte write budget"),
        )),
        WireError::AllocationLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("encoded message exceeds the {limit}-byte allocation budget"),
        )),
        WireError::FieldBytesLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("a request field exceeds the {limit}-byte budget"),
        )),
        WireError::ContainerLengthLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("a request container exceeds the {limit}-element budget"),
        )),
        WireError::DepthLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("the request exceeds the {limit}-level nesting budget"),
        )),
        other => Error::from(ProtocolError::new(
            ProtocolErrorKind::Malformed,
            other.to_string(),
        )),
    }
}

/// Classifies a reply-read failure, preserving a fully decoded
/// `UNKNOWN_METHOD` application exception for capability detection.
fn classify_receive_error(error: WireError) -> ReceiveError {
    match error {
        WireError::ApplicationException { kind, message } => ReceiveError {
            error: Error::from(ProtocolError::application_exception(kind.as_i32(), message)),
            definitive: kind == ApplicationExceptionKind::UnknownMethod,
        },
        other => ReceiveError {
            error: map_wire_error(other),
            definitive: false,
        },
    }
}

fn map_wire_error(error: WireError) -> Error {
    match error {
        WireError::Io(err) => Error::from(TransportError::new(TransportStage::Read, err)),
        WireError::UnexpectedEof => Error::from(TransportError::new(
            TransportStage::Read,
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the server closed the connection before the reply was complete",
            ),
        )),
        WireError::ApplicationException { kind, message } => {
            Error::from(ProtocolError::application_exception(kind.as_i32(), message))
        }
        WireError::MethodMismatch {
            expected_len,
            actual,
        } => Error::from(ProtocolError::new(
            ProtocolErrorKind::MethodMismatch,
            format!("expected a {expected_len}-byte method name, got {actual:?}"),
        )),
        WireError::SeqIdMismatch { expected, actual } => Error::from(ProtocolError::new(
            ProtocolErrorKind::SequenceMismatch,
            format!("expected sequence id {expected}, got {actual}"),
        )),
        WireError::MissingResult { method } => Error::from(ProtocolError::new(
            ProtocolErrorKind::MissingResult,
            format!("the reply for {method} has no result"),
        )),
        WireError::UnrecognizedResult { method } => Error::from(ProtocolError::new(
            ProtocolErrorKind::Malformed,
            format!("the reply for {method} has no recognized result and only unknown fields"),
        )),
        WireError::InvalidMessageVersion { version } => Error::from(ProtocolError::new(
            ProtocolErrorKind::Envelope,
            format!("unsupported Thrift message version {version:#010x}"),
        )),
        WireError::LegacyMessageDisallowed => Error::from(ProtocolError::new(
            ProtocolErrorKind::Envelope,
            "the server used an unversioned Thrift message header",
        )),
        WireError::InvalidMessageType { value } => Error::from(ProtocolError::new(
            ProtocolErrorKind::Envelope,
            format!("invalid Thrift message type {value}"),
        )),
        WireError::UnexpectedMessageType { expected, actual } => Error::from(ProtocolError::new(
            ProtocolErrorKind::Envelope,
            format!("expected a Thrift {expected} message, got {actual}"),
        )),
        WireError::FrameBoundaryViolation { expected, actual } => Error::from(ProtocolError::new(
            ProtocolErrorKind::Envelope,
            format!(
                "the reply frame is {expected} bytes but the decoded message is {actual} bytes"
            ),
        )),
        WireError::MessageBytesLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("the reply exceeds the {limit}-byte read budget"),
        )),
        WireError::FieldBytesLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("a reply field exceeds the {limit}-byte budget"),
        )),
        WireError::ContainerLengthLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("a reply container exceeds the {limit}-element budget"),
        )),
        WireError::DepthLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("the reply exceeds the {limit}-level nesting budget"),
        )),
        WireError::UnknownRetentionLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("retained unknown reply fields exceed the {limit}-byte budget"),
        )),
        WireError::AllocationLimitExceeded { limit } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("the reply exceeds the {limit}-byte allocation budget"),
        )),
        WireError::AllocationFailed { what, size } => Error::from(ProtocolError::new(
            ProtocolErrorKind::ResourceLimit,
            format!("failed to allocate {size} bytes for {what}"),
        )),
        other => Error::from(ProtocolError::new(
            ProtocolErrorKind::Malformed,
            other.to_string(),
        )),
    }
}

impl Connection {
    /// Encodes and writes `args` as one request, returning the sequence id.
    ///
    /// This helper exists for connection-level setup requests such as
    /// `set_ugi`.
    pub(crate) async fn send_request<Args>(
        &mut self,
        config: WireConfig,
        method: &str,
        args: &Args,
    ) -> Result<i32, SendError>
    where
        Args: crate::wire::ThriftValue,
    {
        let seqid = self.next_seqid();
        let payload = encode_message(config, method, MessageType::Call, seqid, args)
            .map_err(|err| SendError::new(map_encode_error(err), false))?;
        self.begin_request();
        self.send(&payload).await?;
        Ok(seqid)
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::AsyncWrite;

    use super::*;

    struct FailingWriter;

    impl AsyncWrite for FailingWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Err(io::Error::other("deterministic write failure")))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn buffered_tls_zero_byte_write_error_is_ambiguous() {
        let mut writer = FailingWriter;
        let error = write_counted(&mut writer, b"request", WriteMode::Direct { tls: true })
            .await
            .expect_err("write must fail");
        assert!(error.may_have_sent);
    }

    #[tokio::test]
    async fn buffered_plain_zero_byte_write_error_is_proven_pre_send() {
        let mut writer = FailingWriter;
        let error = write_counted(&mut writer, b"request", WriteMode::Direct { tls: false })
            .await
            .expect_err("write must fail");
        assert!(!error.may_have_sent);
    }

    #[tokio::test]
    async fn framed_write_buffer_error_is_proven_pre_send() {
        let mut writer = FailingWriter;
        let error = write_counted(&mut writer, b"request", WriteMode::Framed)
            .await
            .expect_err("write must fail");
        assert!(!error.may_have_sent);
    }

    #[test]
    fn protocol_errors_keep_their_category() {
        let error = map_wire_error(WireError::SeqIdMismatch {
            expected: 1,
            actual: 2,
        });
        let protocol = error
            .protocol_error()
            .unwrap_or_else(|| panic!("unexpected error: {error}"));
        assert_eq!(protocol.kind(), ProtocolErrorKind::SequenceMismatch);
    }

    #[test]
    fn resource_errors_are_reported_as_resource_limits() {
        let error = map_wire_error(WireError::DepthLimitExceeded { limit: 4 });
        let protocol = error
            .protocol_error()
            .unwrap_or_else(|| panic!("unexpected error: {error}"));
        assert_eq!(protocol.kind(), ProtocolErrorKind::ResourceLimit);
    }
}
