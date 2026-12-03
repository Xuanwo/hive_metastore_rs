//! Test support for the TSASL client: scripted mock mechanisms and a small
//! server-side wire helper.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};

use crate::error::{AuthError, AuthErrorKind, Error};
use crate::sasl::{
    Qop, QopPolicy, SaslLimits, SaslMechanismFactory, SaslSession, SaslSessionContext,
};

pub(crate) const START: u8 = 0x01;
pub(crate) const OK: u8 = 0x02;
pub(crate) const BAD: u8 = 0x03;
pub(crate) const ERROR: u8 = 0x04;
pub(crate) const COMPLETE: u8 = 0x05;

const AUTH_INT_MARKER: u8 = 0xa1;
const AUTH_CONF_MARKER: u8 = 0xa2;

/// A scripted mechanism factory.
///
/// `responses` are returned by successive `evaluate_challenge` calls. The
/// session completes when the last response is consumed. A script whose
/// initial response completes the client side can use
/// [`MockFactory::complete_after_initial`].
pub(crate) struct MockFactory {
    name: &'static str,
    identity: String,
    initial: Vec<u8>,
    responses: Vec<Vec<u8>>,
    complete_after_initial: bool,
    qop: Qop,
    session_limits: SaslLimits,
    requires_tls: bool,
    wrap_fails: bool,
    hosts: Mutex<Vec<String>>,
    qop_policies: Mutex<Vec<QopPolicy>>,
    challenges: Arc<Mutex<Vec<Vec<u8>>>>,
    sessions: Arc<AtomicUsize>,
    wraps: Arc<AtomicUsize>,
    unwraps: Arc<AtomicUsize>,
}

impl MockFactory {
    pub(crate) fn new(
        name: &'static str,
        initial: Vec<u8>,
        responses: Vec<Vec<u8>>,
        qop: Qop,
    ) -> Self {
        Self {
            name,
            identity: name.to_owned(),
            initial,
            responses,
            complete_after_initial: false,
            qop,
            session_limits: SaslLimits::new(usize::MAX, usize::MAX, usize::MAX, usize::MAX),
            requires_tls: false,
            wrap_fails: false,
            hosts: Mutex::new(Vec::new()),
            qop_policies: Mutex::new(Vec::new()),
            challenges: Arc::new(Mutex::new(Vec::new())),
            sessions: Arc::new(AtomicUsize::new(0)),
            wraps: Arc::new(AtomicUsize::new(0)),
            unwraps: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub(crate) fn complete_after_initial(mut self) -> Self {
        self.complete_after_initial = true;
        self
    }

    pub(crate) fn with_session_limits(mut self, limits: SaslLimits) -> Self {
        self.session_limits = limits;
        self
    }

    pub(crate) fn requires_tls(mut self) -> Self {
        self.requires_tls = true;
        self
    }

    pub(crate) fn with_wrap_failure(mut self) -> Self {
        self.wrap_fails = true;
        self
    }

    pub(crate) fn with_identity(mut self, identity: impl Into<String>) -> Self {
        self.identity = identity.into();
        self
    }

    pub(crate) fn sessions(&self) -> usize {
        self.sessions.load(Ordering::SeqCst)
    }

    pub(crate) fn wraps(&self) -> usize {
        self.wraps.load(Ordering::SeqCst)
    }

    pub(crate) fn unwraps(&self) -> usize {
        self.unwraps.load(Ordering::SeqCst)
    }

    pub(crate) fn hosts(&self) -> Vec<String> {
        self.hosts.lock().unwrap().clone()
    }

    pub(crate) fn qop_policies(&self) -> Vec<QopPolicy> {
        self.qop_policies.lock().unwrap().clone()
    }

    pub(crate) fn challenges(&self) -> Vec<Vec<u8>> {
        self.challenges.lock().unwrap().clone()
    }
}

impl SaslMechanismFactory for MockFactory {
    fn mechanism_name(&self) -> &str {
        self.name
    }

    fn identity(&self) -> String {
        self.identity.clone()
    }

    fn requires_confidential_transport(&self) -> bool {
        self.requires_tls
    }

    fn create_session(&self, ctx: &SaslSessionContext<'_>) -> Result<Box<dyn SaslSession>, Error> {
        self.sessions.fetch_add(1, Ordering::SeqCst);
        self.hosts.lock().unwrap().push(ctx.host().to_owned());
        self.qop_policies.lock().unwrap().push(ctx.qop_policy());
        Ok(Box::new(MockSession {
            responses: self.responses.iter().cloned().collect(),
            initial: self.initial.clone(),
            complete_after_initial: self.complete_after_initial,
            complete: false,
            qop: self.qop,
            session_limits: self.session_limits,
            wrap_fails: self.wrap_fails,
            challenges: self.challenges.clone(),
            wraps: self.wraps.clone(),
            unwraps: self.unwraps.clone(),
        }))
    }
}

struct MockSession {
    responses: VecDeque<Vec<u8>>,
    initial: Vec<u8>,
    complete_after_initial: bool,
    complete: bool,
    qop: Qop,
    session_limits: SaslLimits,
    wrap_fails: bool,
    challenges: Arc<Mutex<Vec<Vec<u8>>>>,
    wraps: Arc<AtomicUsize>,
    unwraps: Arc<AtomicUsize>,
}

impl SaslSession for MockSession {
    fn initial_response(&mut self) -> Result<Vec<u8>, Error> {
        if self.complete_after_initial {
            self.complete = true;
        }
        Ok(self.initial.clone())
    }

    fn evaluate_challenge(&mut self, challenge: &[u8]) -> Result<Vec<u8>, Error> {
        self.challenges.lock().unwrap().push(challenge.to_vec());
        let response = self.responses.pop_front().ok_or_else(|| {
            Error::from(AuthError::new(
                AuthErrorKind::Challenge,
                "the mock session has no response left",
            ))
        })?;
        if self.responses.is_empty() {
            self.complete = true;
        }
        Ok(response)
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn negotiated_qop(&self) -> Result<Qop, Error> {
        Ok(self.qop)
    }

    fn max_outgoing_plaintext(&self) -> usize {
        self.session_limits.max_outgoing_plaintext()
    }

    fn max_outgoing_protected(&self) -> usize {
        self.session_limits.max_outgoing_protected()
    }

    fn max_incoming_wire(&self) -> usize {
        self.session_limits.max_incoming_wire()
    }

    fn max_incoming_plaintext(&self) -> usize {
        self.session_limits.max_incoming_plaintext()
    }

    fn wrap(&mut self, message: &[u8]) -> Result<Vec<u8>, Error> {
        if self.wrap_fails {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::MessageProtection,
                "the mock session failed to wrap a message",
            )));
        }
        self.wraps.fetch_add(1, Ordering::SeqCst);
        let marker = match self.qop {
            Qop::AuthConf => AUTH_CONF_MARKER,
            _ => AUTH_INT_MARKER,
        };
        let mut protected = Vec::with_capacity(message.len() + 1);
        protected.push(marker);
        protected.extend_from_slice(message);
        Ok(protected)
    }

    fn unwrap(&mut self, message: &[u8]) -> Result<Vec<u8>, Error> {
        self.unwraps.fetch_add(1, Ordering::SeqCst);
        let expected = match self.qop {
            Qop::AuthConf => AUTH_CONF_MARKER,
            _ => AUTH_INT_MARKER,
        };
        match message.split_first() {
            Some((marker, payload)) if *marker == expected => Ok(payload.to_vec()),
            _ => Err(Error::from(AuthError::new(
                AuthErrorKind::MessageProtection,
                "the mock session could not unwrap the message",
            ))),
        }
    }
}

pub(crate) async fn read_handshake_message<S>(io: &mut S) -> (u8, Vec<u8>)
where
    S: AsyncRead + Unpin,
{
    let mut header = [0u8; 5];
    io.read_exact(&mut header).await.unwrap();
    let length = i32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    assert!(length >= 0, "the server read a negative payload length");
    let mut payload = vec![0u8; length as usize];
    io.read_exact(&mut payload).await.unwrap();
    (header[0], payload)
}

pub(crate) async fn write_handshake_message<S>(io: &mut S, status: u8, payload: &[u8])
where
    S: AsyncWrite + Unpin,
{
    let length = i32::try_from(payload.len()).unwrap();
    io.write_all(&[status]).await.unwrap();
    io.write_all(&length.to_be_bytes()).await.unwrap();
    io.write_all(payload).await.unwrap();
    io.flush().await.unwrap();
}

pub(crate) async fn expect_start<S>(io: &mut S, mechanism: &str)
where
    S: AsyncRead + Unpin,
{
    let (status, payload) = read_handshake_message(io).await;
    assert_eq!(status, START);
    assert_eq!(payload, mechanism.as_bytes());
}

pub(crate) async fn read_frame<S>(io: &mut S) -> Vec<u8>
where
    S: AsyncRead + Unpin,
{
    let mut header = [0u8; 4];
    io.read_exact(&mut header).await.unwrap();
    let length = i32::from_be_bytes(header);
    assert!(length >= 0);
    let mut payload = vec![0u8; length as usize];
    io.read_exact(&mut payload).await.unwrap();
    payload
}

pub(crate) async fn write_frame<S>(io: &mut S, payload: &[u8])
where
    S: AsyncWrite + Unpin,
{
    let length = i32::try_from(payload.len()).unwrap();
    io.write_all(&length.to_be_bytes()).await.unwrap();
    io.write_all(payload).await.unwrap();
    io.flush().await.unwrap();
}

/// Runs the common one-challenge handshake: initial response, one server
/// challenge, and a final client token.
pub(crate) async fn one_round_handshake<S>(
    io: &mut S,
    mechanism: &str,
    initial: &[u8],
    challenge: &[u8],
    final_token: &[u8],
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    expect_start(io, mechanism).await;
    let (status, payload) = read_handshake_message(io).await;
    assert_eq!(status, OK);
    assert_eq!(payload, initial);
    write_handshake_message(io, OK, challenge).await;
    let (status, payload) = read_handshake_message(io).await;
    assert_eq!(status, COMPLETE);
    assert_eq!(payload, final_token);
    write_handshake_message(io, COMPLETE, b"").await;
}

pub(crate) fn auth_error_kind(error: &Error) -> AuthErrorKind {
    error
        .auth_error()
        .unwrap_or_else(|| panic!("expected an authentication error, got {error}"))
        .kind()
}

/// An IO wrapper that can fail a selected write or flush after the handshake.
pub(crate) struct FaultyIo {
    inner: DuplexStream,
    state: Arc<FaultState>,
}

/// Arms and observes a [`FaultyIo`].
pub(crate) struct FaultHandle {
    state: Arc<FaultState>,
}

#[derive(Default)]
struct FaultState {
    write_calls: AtomicUsize,
    fail_on_write: Mutex<Option<usize>>,
    fail_flush: AtomicBool,
}

impl FaultyIo {
    pub(crate) fn new(inner: DuplexStream) -> (Self, FaultHandle) {
        let state = Arc::new(FaultState::default());
        (
            Self {
                inner,
                state: state.clone(),
            },
            FaultHandle { state },
        )
    }
}

impl FaultHandle {
    /// Arms a failure on the `call`-th write after this call.
    pub(crate) fn fail_write(&self, call: usize) {
        self.state.write_calls.store(0, Ordering::SeqCst);
        *self.state.fail_on_write.lock().unwrap() = Some(call);
        self.state.fail_flush.store(false, Ordering::SeqCst);
    }

    /// Arms a failure on the next flush after this call.
    pub(crate) fn fail_flush(&self) {
        self.state.write_calls.store(0, Ordering::SeqCst);
        *self.state.fail_on_write.lock().unwrap() = None;
        self.state.fail_flush.store(true, Ordering::SeqCst);
    }

    /// Clears armed faults and resets the write counter.
    pub(crate) fn reset(&self) {
        self.state.write_calls.store(0, Ordering::SeqCst);
        *self.state.fail_on_write.lock().unwrap() = None;
        self.state.fail_flush.store(false, Ordering::SeqCst);
    }

    pub(crate) fn writes(&self) -> usize {
        self.state.write_calls.load(Ordering::SeqCst)
    }
}

impl AsyncRead for FaultyIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for FaultyIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let call = this.state.write_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if *this.state.fail_on_write.lock().unwrap() == Some(call) {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "injected write failure",
            )));
        }
        Pin::new(&mut this.inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.state.fail_flush.load(Ordering::SeqCst) {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "injected flush failure",
            )));
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}
