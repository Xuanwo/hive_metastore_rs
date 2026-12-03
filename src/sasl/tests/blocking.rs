//! Blocking SASL mechanisms must not occupy async workers.
//!
//! These use a synthetic mechanism only. No Kerberos credential or external
//! service is involved.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::net::TcpListener;

use crate::Client;
use crate::error::{Error, TimeoutStage};
use crate::sasl::{
    LinkSecurity, Qop, QopPolicy, SaslConfig, SaslMechanismFactory, SaslSession,
    SaslSessionContext, SaslTransport,
};
use crate::transport::{AuthMode, TransportConfig};

use super::support::{COMPLETE, expect_start, read_handshake_message, write_handshake_message};

#[derive(Clone)]
struct BlockingFactory {
    create_delay: Duration,
    initial_delay: Duration,
    started: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
    session_dropped: Arc<AtomicBool>,
    qop_policies: Arc<Mutex<Vec<QopPolicy>>>,
}

impl BlockingFactory {
    fn new(create_delay: Duration, initial_delay: Duration) -> Self {
        Self {
            create_delay,
            initial_delay,
            started: Arc::new(AtomicUsize::new(0)),
            active: Arc::new(AtomicUsize::new(0)),
            max_active: Arc::new(AtomicUsize::new(0)),
            session_dropped: Arc::new(AtomicBool::new(false)),
            qop_policies: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn qop_policies(&self) -> Vec<QopPolicy> {
        self.qop_policies.lock().unwrap().clone()
    }
}

impl SaslMechanismFactory for BlockingFactory {
    fn mechanism_name(&self) -> &str {
        "MOCK-BLOCKING"
    }

    fn blocking_io(&self) -> bool {
        true
    }

    fn create_session(&self, ctx: &SaslSessionContext<'_>) -> Result<Box<dyn SaslSession>, Error> {
        self.started.fetch_add(1, Ordering::SeqCst);
        self.qop_policies.lock().unwrap().push(ctx.qop_policy());
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
        std::thread::sleep(self.create_delay);
        self.active.fetch_sub(1, Ordering::SeqCst);
        Ok(Box::new(BlockingSession {
            initial_delay: self.initial_delay,
            dropped: self.session_dropped.clone(),
        }))
    }
}

struct BlockingSession {
    initial_delay: Duration,
    dropped: Arc<AtomicBool>,
}

impl SaslSession for BlockingSession {
    fn initial_response(&mut self) -> Result<Vec<u8>, Error> {
        std::thread::sleep(self.initial_delay);
        Ok(Vec::new())
    }

    fn evaluate_challenge(&mut self, _challenge: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(Vec::new())
    }

    fn is_complete(&self) -> bool {
        true
    }

    fn negotiated_qop(&self) -> Result<Qop, Error> {
        Ok(Qop::Auth)
    }
}

impl Drop for BlockingSession {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

fn duplex_pair() -> (DuplexStream, DuplexStream) {
    duplex(4096)
}

#[tokio::test]
async fn a_blocking_session_receives_the_configured_qop_policy() {
    let factory = BlockingFactory::new(Duration::ZERO, Duration::ZERO);
    let policy = QopPolicy::AtLeast(Qop::Auth);
    let sasl = SaslConfig::new(factory.clone()).with_qop_policy(policy);
    let (client_io, mut server) = duplex_pair();

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK-BLOCKING").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert!(payload.is_empty());
        write_handshake_message(&mut server, COMPLETE, b"").await;
    });

    let transport = SaslTransport::over_io(
        client_io,
        "blocking.example",
        LinkSecurity::Plaintext,
        &sasl,
    )
    .await
    .expect("the blocking handshake completes");
    assert_eq!(transport.qop(), Qop::Auth);
    assert_eq!(factory.qop_policies(), vec![policy]);
    server_task.await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn a_blocking_create_session_does_not_stall_the_executor() {
    let factory = BlockingFactory::new(Duration::from_millis(300), Duration::ZERO);
    let sasl = SaslConfig::new(factory);
    let (client_io, _server_io) = duplex_pair();
    let connect = tokio::spawn(async move {
        let _ = SaslTransport::over_io(client_io, "host", LinkSecurity::Plaintext, &sasl).await;
    });

    let mut ticks = 0;
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        ticks += 1;
    }
    connect.abort();
    assert!(
        ticks >= 8,
        "the current-thread executor stalled while create_session was blocking"
    );
}

#[tokio::test]
async fn a_deadline_cancels_a_blocking_handshake_and_cleans_up_the_session() {
    let factory = BlockingFactory::new(Duration::ZERO, Duration::from_secs(2));
    let dropped = factory.session_dropped.clone();
    let sasl = SaslConfig::new(factory);
    let (client_io, _server_io) = duplex_pair();

    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_millis(50),
        SaslTransport::over_io(client_io, "host", LinkSecurity::Plaintext, &sasl),
    )
    .await;
    assert!(result.is_err(), "the deadline did not cancel the handshake");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "cancellation waited for the blocking call"
    );

    for _ in 0..40 {
        if dropped.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        dropped.load(Ordering::SeqCst),
        "the cancelled handshake leaked its session"
    );
}

#[tokio::test]
async fn the_blocking_limit_bounds_concurrent_setup_work() {
    let factory = BlockingFactory::new(Duration::from_millis(200), Duration::ZERO);
    let started = factory.started.clone();
    let max_active = factory.max_active.clone();
    let sasl = SaslConfig::new(factory).with_max_blocking_tasks(1);
    let (first_io, _first_server) = duplex_pair();
    let (second_io, _second_server) = duplex_pair();

    let first_sasl = sasl.clone();
    let second_sasl = sasl.clone();
    let first = tokio::spawn(async move {
        let _ =
            SaslTransport::over_io(first_io, "host", LinkSecurity::Plaintext, &first_sasl).await;
    });
    let second = tokio::spawn(async move {
        let _ =
            SaslTransport::over_io(second_io, "host", LinkSecurity::Plaintext, &second_sasl).await;
    });

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(started.load(Ordering::SeqCst), 1);
    assert_eq!(max_active.load(Ordering::SeqCst), 1);

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(started.load(Ordering::SeqCst), 2);
    assert_eq!(max_active.load(Ordering::SeqCst), 1);

    first.abort();
    second.abort();
}

#[tokio::test]
async fn client_connect_timeout_returns_while_blocking_setup_runs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            // Hold the connection open without answering; the client's SASL
            // setup is what must be cancellable.
            tokio::spawn(async move {
                let mut buffer = [0u8; 64];
                let _ = socket.read(&mut buffer).await;
                let _ = socket.write_all(&[0u8; 0]).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            });
        }
    });

    let factory = BlockingFactory::new(Duration::from_millis(200), Duration::ZERO);
    let sasl = SaslConfig::new(factory);
    let client = Client::builder()
        .uri(format!("thrift://{address}"))
        .transport(
            TransportConfig::builder()
                .auth(AuthMode::Sasl)
                .build()
                .expect("transport"),
        )
        .sasl(sasl)
        .connect_timeout(Duration::from_millis(30))
        .attempt_timeout(Duration::from_secs(1))
        .request_timeout(Duration::from_secs(2))
        .build()
        .expect("client");

    let started = std::time::Instant::now();
    let error = client.get_all_databases().await.expect_err("timeout");
    assert!(
        matches!(
            error.timeout_error(),
            Some(timeout) if timeout.stage() == TimeoutStage::Connect
        ),
        "expected a connect timeout, got {error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "connect_timeout waited for blocking setup"
    );
}
