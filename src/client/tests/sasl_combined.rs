//! Combined client + real TSASL transport tests.
//!
//! These tests exercise the boundary between the #40 execution core and the
//! #41 `SaslTransport`: real TSASL handshake, record-bounded messages,
//! identity-preserving failover, post-write uncertain outcomes and cancellation.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};

use crate::client::{ClientBuilder, RpcSemantics};
use crate::sasl::{PlainMechanism, SaslConfig};
use crate::transport::{AuthMode, TransportConfig};
use crate::wire::{MessageType, ThriftValue, WireConfig, encode_message, read_request_payload};

use super::models::{EchoResult, TestArgs, args};
use super::{builder, echo, lock};

const START: u8 = 0x01;
const BAD: u8 = 0x03;
const COMPLETE: u8 = 0x05;

fn sasl_client(uris: &[&str]) -> ClientBuilder {
    builder(uris)
        .transport(
            TransportConfig::builder()
                .auth(AuthMode::Sasl)
                .build()
                .expect("SASL transport"),
        )
        .sasl(SaslConfig::new(
            PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
        ))
}

async fn read_sasl_message(stream: &mut TcpStream) -> io::Result<(u8, Vec<u8>)> {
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

async fn write_sasl_message(stream: &mut TcpStream, status: u8, payload: &[u8]) -> io::Result<()> {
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
    let crate::error::Error::UncertainOutcome(uncertain) = error else {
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
