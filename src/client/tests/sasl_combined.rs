//! Combined client + real TSASL transport tests.
//!
//! These tests exercise the boundary between the #40 execution core and the
//! #41 `SaslTransport`: real TSASL handshake, record-bounded messages,
//! identity-preserving failover, post-write uncertain outcomes and cancellation.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, duplex,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};

use crate::client::connection::{BoxFuture, ConnectionKind};
use crate::client::connector::{Connector, SaslConnector, authenticated_sasl};
use crate::client::{ClientBuilder, Endpoint, RpcSemantics};
use crate::error::{AuthErrorKind, ConfigError, Error};
use crate::sasl::{
    LinkSecurity, PlainMechanism, Qop, QopPolicy, SaslConfig, SaslLimits, SaslTransport,
};
use crate::transport::{AuthMode, TransportConfig};
use crate::wire::{MessageType, ThriftValue, WireConfig, encode_message, read_request_payload};

use super::models::{EchoResult, TestArgs, VoidResult, args};
use super::{builder, echo, lock};

const START: u8 = 0x01;
const BAD: u8 = 0x03;
const COMPLETE: u8 = 0x05;

fn sasl_client(uris: &[&str]) -> ClientBuilder {
    builder(uris).sasl(SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    ))
}

async fn read_sasl_message<S>(stream: &mut S) -> io::Result<(u8, Vec<u8>)>
where
    S: AsyncRead + Unpin,
{
    let mut header = [0u8; 5];
    stream.read_exact(&mut header).await?;
    let length = i32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    if length < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "negative TSASL length",
        ));
    }
    let mut payload = vec![0u8; length as usize];
    stream.read_exact(&mut payload).await?;
    Ok((header[0], payload))
}

async fn write_sasl_message<S>(stream: &mut S, status: u8, payload: &[u8]) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    stream.write_all(&[status]).await?;
    stream
        .write_all(&(payload.len() as i32).to_be_bytes())
        .await?;
    stream.write_all(payload).await?;
    stream.flush().await
}

async fn write_frame<T>(
    stream: &mut TcpStream,
    method: &str,
    seqid: i32,
    result: &T,
) -> io::Result<()>
where
    T: ThriftValue,
{
    let payload = encode_message(
        WireConfig::default(),
        method,
        MessageType::Reply,
        seqid,
        result,
    )
    .map_err(io::Error::other)?;
    let length = i32::try_from(payload.len())
        .map_err(|_| io::Error::other("combined test reply is too large"))?;
    stream.write_all(&length.to_be_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await
}

struct SaslFakeHms {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    echo_calls: Arc<AtomicUsize>,
    write_calls: Arc<AtomicUsize>,
    echo_delay: Arc<AtomicU64>,
    reject_handshake: Arc<AtomicBool>,
    hang_seen: Arc<Notify>,
    supervisor: Option<JoinHandle<()>>,
}

impl SaslFakeHms {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind combined fake HMS");
        let addr = listener.local_addr().expect("combined fake HMS address");
        let accepts = Arc::new(AtomicUsize::new(0));
        let echo_calls = Arc::new(AtomicUsize::new(0));
        let write_calls = Arc::new(AtomicUsize::new(0));
        let echo_delay = Arc::new(AtomicU64::new(0));
        let reject_handshake = Arc::new(AtomicBool::new(false));
        let hang_seen = Arc::new(Notify::new());

        let state = SaslState {
            echo_calls: echo_calls.clone(),
            write_calls: write_calls.clone(),
            echo_delay: echo_delay.clone(),
            reject_handshake: reject_handshake.clone(),
            hang_seen: hang_seen.clone(),
        };
        let accept_count = accepts.clone();
        let supervisor = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                accept_count.fetch_add(1, Ordering::SeqCst);
                                let state = state.clone();
                                tasks.spawn(async move {
                                    serve_connection(stream, state).await;
                                });
                            }
                            Err(_) => break,
                        }
                    }
                    Some(_) = tasks.join_next() => {}
                }
            }
        });

        Self {
            addr,
            accepts,
            echo_calls,
            write_calls,
            echo_delay,
            reject_handshake,
            hang_seen,
            supervisor: Some(supervisor),
        }
    }

    fn uri(&self) -> String {
        format!("thrift://127.0.0.1:{}", self.addr.port())
    }

    fn accepts(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }

    fn echo_calls(&self) -> usize {
        self.echo_calls.load(Ordering::SeqCst)
    }

    fn write_calls(&self) -> usize {
        self.write_calls.load(Ordering::SeqCst)
    }

    fn reject_handshake(&self, reject: bool) {
        self.reject_handshake.store(reject, Ordering::SeqCst);
    }

    fn set_echo_delay(&self, delay: Duration) {
        self.echo_delay
            .store(delay.as_millis() as u64, Ordering::SeqCst);
    }

    fn hang_notified(&self) -> impl std::future::Future<Output = ()> + '_ {
        self.hang_seen.notified()
    }
}

impl Drop for SaslFakeHms {
    fn drop(&mut self) {
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.abort();
        }
    }
}

#[derive(Clone)]
struct SaslState {
    echo_calls: Arc<AtomicUsize>,
    write_calls: Arc<AtomicUsize>,
    echo_delay: Arc<AtomicU64>,
    reject_handshake: Arc<AtomicBool>,
    hang_seen: Arc<Notify>,
}

async fn serve_connection(mut stream: TcpStream, state: SaslState) {
    let Ok((status, mechanism)) = read_sasl_message(&mut stream).await else {
        return;
    };
    if status != START || mechanism != b"PLAIN" {
        return;
    }

    let Ok((status, credentials)) = read_sasl_message(&mut stream).await else {
        return;
    };
    if status != COMPLETE || credentials != b"\0alice\0secret" {
        let _ = write_sasl_message(&mut stream, BAD, b"bad credentials").await;
        return;
    }

    if state.reject_handshake.load(Ordering::SeqCst) {
        let _ = write_sasl_message(&mut stream, BAD, b"rejected").await;
        return;
    }
    if write_sasl_message(&mut stream, COMPLETE, &[])
        .await
        .is_err()
    {
        return;
    }

    loop {
        let mut header = [0u8; 4];
        if stream.read_exact(&mut header).await.is_err() {
            break;
        }
        let length = i32::from_be_bytes(header);
        if length <= 0 {
            break;
        }
        let mut payload = vec![0u8; length as usize];
        if stream.read_exact(&mut payload).await.is_err() {
            break;
        }
        let Ok((message, args)) =
            read_request_payload::<TestArgs>(&payload, WireConfig::default()).await
        else {
            break;
        };

        match message.method.as_str() {
            "echo" => {
                state.echo_calls.fetch_add(1, Ordering::SeqCst);
                let delay = state.echo_delay.load(Ordering::SeqCst);
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                let result = EchoResult::success(args.text);
                if write_frame(&mut stream, &message.method, message.seqid, &result)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            "write_once" => {
                state.write_calls.fetch_add(1, Ordering::SeqCst);
                if write_frame(
                    &mut stream,
                    &message.method,
                    message.seqid,
                    &VoidResult::empty(),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            "lock" => {
                // Execute the lock and drop the reply after the request record
                // was fully received.
                state.write_calls.fetch_add(1, Ordering::SeqCst);
                return;
            }
            "hang" => {
                state.hang_seen.notify_one();
                std::future::pending::<()>().await;
            }
            _ => break,
        }
    }
}

#[tokio::test]
async fn sasl_client_reuses_one_authenticated_connection() {
    let server = SaslFakeHms::start().await;
    let client = sasl_client(&[&server.uri()]).build().expect("client");

    assert_eq!(echo(&client, "one").await.expect("echo"), "one");
    assert_eq!(echo(&client, "two").await.expect("echo"), "two");
    assert_eq!(server.accepts(), 1);
    assert_eq!(server.echo_calls(), 2);
}

#[tokio::test]
async fn sasl_handshake_failure_fails_over_without_downgrade() {
    let primary = SaslFakeHms::start().await;
    primary.reject_handshake(true);
    let secondary = SaslFakeHms::start().await;

    let client = sasl_client(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert_eq!(primary.accepts(), 1);
    assert_eq!(primary.echo_calls(), 0);
    assert_eq!(secondary.accepts(), 1);
    assert_eq!(secondary.echo_calls(), 1);
}

#[tokio::test]
async fn sasl_post_write_lock_drop_is_uncertain_and_not_retried() {
    let primary = SaslFakeHms::start().await;
    let secondary = SaslFakeHms::start().await;
    let client = sasl_client(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    let error = lock(&client, "lock").await.expect_err("must be uncertain");
    let Some(uncertain) = error.uncertain_outcome() else {
        panic!("expected UncertainOutcome, got {error}");
    };
    assert_eq!(uncertain.operation(), "lock");
    assert_eq!(primary.write_calls(), 1);
    assert_eq!(secondary.accepts(), 0);

    assert_eq!(echo(&client, "after").await.expect("echo"), "after");
    assert_eq!(primary.accepts(), 2);
    assert_eq!(primary.write_calls(), 1);
}

#[tokio::test]
async fn sasl_cancelled_read_discards_the_connection() {
    let server = SaslFakeHms::start().await;
    let client = sasl_client(&[&server.uri()]).build().expect("client");

    let notified = server.hang_notified();
    let call = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .execute::<TestArgs, EchoResult>("hang", &args("first"), RpcSemantics::ReadOnly)
                .await
        }
    });
    notified.await;
    call.abort();
    let _ = call.await;

    assert_eq!(echo(&client, "second").await.expect("echo"), "second");
    assert_eq!(server.accepts(), 2);
}

#[tokio::test]
async fn sasl_attempt_timeout_fails_over() {
    let primary = SaslFakeHms::start().await;
    primary.set_echo_delay(Duration::from_secs(30));
    let secondary = SaslFakeHms::start().await;
    let client = sasl_client(&[&primary.uri(), &secondary.uri()])
        .attempt_timeout(Duration::from_millis(400))
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert_eq!(primary.accepts(), 1);
    assert_eq!(primary.echo_calls(), 1);
    assert_eq!(secondary.accepts(), 1);
    assert_eq!(secondary.echo_calls(), 1);
}

/// A duplex IO whose data writes fail after the handshake completes.
struct FailingIo {
    inner: DuplexStream,
    fail: Arc<AtomicBool>,
}

impl AsyncRead for FailingIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for FailingIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.fail.load(Ordering::SeqCst) {
            return Poll::Ready(Err(io::Error::other(
                "deterministic post-handshake write failure",
            )));
        }
        Pin::new(&mut this.inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Completes a PLAIN handshake over a duplex.
///
/// `fail` is set before the final COMPLETE when the test wants the next data
/// write to fail. The client never writes after receiving that COMPLETE, so
/// the failure is deterministically a business-record send failure.
async fn plain_handshake(mut io: DuplexStream, fail: Option<Arc<AtomicBool>>) {
    let Ok((status, mechanism)) = read_sasl_message(&mut io).await else {
        return;
    };
    if status != START || mechanism != b"PLAIN" {
        return;
    }
    let Ok((status, credentials)) = read_sasl_message(&mut io).await else {
        return;
    };
    if status != COMPLETE || credentials != b"\0alice\0secret" {
        return;
    }

    if let Some(fail) = fail {
        fail.store(true, Ordering::SeqCst);
    }
    if write_sasl_message(&mut io, COMPLETE, &[]).await.is_err() {
        return;
    }

    let mut byte = [0u8; 1];
    let _ = io.read(&mut byte).await;
}

#[derive(Clone, Copy)]
enum JointFailure {
    /// The outgoing plaintext cap rejects the request before any write.
    PreWriteCap,
    /// The length prefix/body write fails after the handshake.
    IoStarted,
}

struct JointConnector {
    failing: Endpoint,
    failure: JointFailure,
    small: SaslConfig,
    normal: SaslConfig,
    transport: TransportConfig,
    handshakes: Arc<AtomicUsize>,
}

impl Connector for JointConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::Sasl
    }

    fn identity(&self) -> Arc<str> {
        Arc::from(format!("joint-sasl:{}", self.normal.limits()))
    }

    fn connect<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        Box::pin(async move {
            if endpoint == &self.failing {
                let (client_io, server_io) = duplex(64 * 1024);
                let transport = match self.failure {
                    JointFailure::PreWriteCap => {
                        tokio::spawn(plain_handshake(server_io, None));
                        SaslTransport::over_io(
                            client_io,
                            "test",
                            LinkSecurity::Plaintext,
                            &self.small,
                        )
                        .await?
                    }
                    JointFailure::IoStarted => {
                        let fail = Arc::new(AtomicBool::new(false));
                        tokio::spawn(plain_handshake(server_io, Some(fail.clone())));
                        let io = FailingIo {
                            inner: client_io,
                            fail,
                        };
                        SaslTransport::over_io(io, "test", LinkSecurity::Plaintext, &self.normal)
                            .await?
                    }
                };
                self.handshakes.fetch_add(1, Ordering::SeqCst);
                return Ok(authenticated_sasl(transport));
            }

            let transport = SaslTransport::connect(
                &self.transport,
                endpoint.host(),
                endpoint.port(),
                &self.normal,
            )
            .await?;
            Ok(authenticated_sasl(transport))
        })
    }
}

fn joint_client(
    secondary: &SaslFakeHms,
    failure: JointFailure,
) -> (crate::client::Client, Arc<AtomicUsize>) {
    let failing = Endpoint::new("127.0.0.1", 1).expect("unused endpoint");
    let handshakes = Arc::new(AtomicUsize::new(0));
    let normal = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    );
    let small = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    )
    .with_limits(SaslLimits::new(
        16,
        64 * 1024 * 1024,
        64 * 1024 * 1024,
        64 * 1024 * 1024,
    ));

    let client = builder(&[&failing.to_string(), &secondary.uri()])
        .connector(Arc::new(JointConnector {
            failing,
            failure,
            small,
            normal,
            transport: TransportConfig::builder()
                .auth(AuthMode::Sasl)
                .build()
                .expect("SASL transport"),
            handshakes: handshakes.clone(),
        }))
        .build()
        .expect("client");
    (client, handshakes)
}

#[tokio::test]
async fn sasl_pre_write_cap_rejection_fails_over_without_uncertainty() {
    let secondary = SaslFakeHms::start().await;
    let (client, handshakes) = joint_client(&secondary, JointFailure::PreWriteCap);

    super::write_once(&client, "lock")
        .await
        .expect("a local pre-write rejection must fail over");

    assert_eq!(handshakes.load(Ordering::SeqCst), 1);
    assert_eq!(secondary.accepts(), 1);
    assert_eq!(secondary.write_calls(), 1);
}

#[tokio::test]
async fn sasl_io_started_send_failure_is_uncertain_and_never_replays() {
    let secondary = SaslFakeHms::start().await;
    let (client, handshakes) = joint_client(&secondary, JointFailure::IoStarted);

    let error = super::write_once(&client, "lock")
        .await
        .expect_err("a send failure after IO started must be uncertain");
    assert!(error.is_uncertain());
    assert_eq!(handshakes.load(Ordering::SeqCst), 1);

    assert_eq!(secondary.accepts(), 0);
    assert_eq!(secondary.write_calls(), 0);
}

#[test]
fn public_sasl_builder_rejects_ugi() {
    let error = sasl_client(&["thrift://localhost:9083"])
        .ugi("alice", Vec::<String>::new())
        .build()
        .expect_err("set_ugi with public SASL configuration must be rejected");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::UgiWithSasl)
    ));
}

#[test]
fn sasl_pool_identity_includes_directional_and_handshake_caps() {
    let transport = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .expect("SASL transport");
    let normal = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    );
    let limited = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    )
    .with_limits(SaslLimits::new(1, 2, 3, 4))
    .with_max_handshake_payload(5);

    let normal = SaslConnector::new(transport.clone(), normal);
    let limited = SaslConnector::new(transport, limited);
    assert_ne!(normal.identity(), limited.identity());

    let identity = limited.identity().to_string();
    assert!(identity.contains("limits=out-plaintext=1 out-protected=2 in-wire=3 in-plaintext=4"));
    assert!(identity.ends_with("handshake=5"));
}

#[test]
fn sasl_pool_identity_includes_the_qop_policy() {
    let transport = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .expect("SASL transport");
    let config = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    );

    let negotiated = SaslConnector::new(transport.clone(), config.clone());
    let at_least_auth = SaslConnector::new(
        transport,
        config.with_qop_policy(QopPolicy::AtLeast(Qop::Auth)),
    );

    assert_ne!(negotiated.identity(), at_least_auth.identity());
    assert!(negotiated.identity().contains("qop=negotiated"));
    assert!(at_least_auth.identity().contains("qop=at-least-auth"));
}

#[test]
fn sasl_qop_policy_is_rejected_before_any_endpoint_is_contacted() {
    let error = builder(&["thrift://127.0.0.1:1"])
        .sasl(
            SaslConfig::new(
                PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
            )
            .with_qop_policy(QopPolicy::AtLeast(Qop::AuthConf)),
        )
        .build()
        .expect_err("PLAIN cannot negotiate auth-conf");
    let Some(error) = error.auth_error() else {
        panic!("expected an authentication error, got {error}");
    };
    assert_eq!(error.kind(), AuthErrorKind::QualityOfProtection);
}
