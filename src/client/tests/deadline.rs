//! Deterministic deadline-boundary tests.
//!
//! The test clock makes the "deadline expired after setup but before business
//! IO" window explicit without sleeping or probing a live service.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::client::connection::{
    AuthenticatedMessageTransport, BoxFuture, ConnectionKind, SendError,
};
use crate::client::connector::Connector;
use crate::client::{Endpoint, RpcSemantics, TestClock};
use crate::error::{Error, TimeoutStage, TransportError, TransportStage};
use crate::transport::AuthMode;
use crate::wire::{AsyncBufRead, TBinaryEncoder, ThriftValue, WireError, WireReader, WireType};

use super::builder;
use super::models::{TestArgs, VoidResult, args};

struct NoWriteTransport {
    writes: Arc<AtomicUsize>,
}

impl AuthenticatedMessageTransport for NoWriteTransport {
    fn send_message<'a>(&'a mut self, _payload: &'a [u8]) -> BoxFuture<'a, Result<(), SendError>> {
        Box::pin(async move {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    fn receive_message<'a>(&'a mut self) -> BoxFuture<'a, Result<Vec<u8>, Error>> {
        Box::pin(async move {
            Err(Error::from(TransportError::new(
                TransportStage::Read,
                std::io::Error::other("unexpected reply read in the deadline test"),
            )))
        })
    }
}

struct ClockConnector {
    clock: Arc<TestClock>,
    writes: Arc<AtomicUsize>,
    advance: Duration,
}

impl Connector for ClockConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::NoAuth
    }

    fn identity(&self) -> Arc<str> {
        Arc::from("deadline-test")
    }

    fn connect<'a>(
        &'a self,
        _endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        Box::pin(async move {
            self.clock.advance(self.advance);
            Ok(ConnectionKind::Authenticated(Box::new(NoWriteTransport {
                writes: self.writes.clone(),
            })))
        })
    }
}

fn clocked_client(advance: Duration) -> (crate::client::Client, Arc<AtomicUsize>) {
    let clock = Arc::new(TestClock::new());
    let writes = Arc::new(AtomicUsize::new(0));
    let client = builder(&["thrift://127.0.0.1:19083"])
        .connector(Arc::new(ClockConnector {
            clock: clock.clone(),
            writes: writes.clone(),
            advance,
        }))
        .clock(clock)
        .request_timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(10))
        .attempt_timeout(Duration::from_secs(10))
        .build()
        .expect("client");
    (client, writes)
}

#[tokio::test]
async fn expired_deadline_before_business_io_is_an_ordinary_timeout() {
    let (client, writes) = clocked_client(Duration::from_secs(11));

    let error = client
        .execute::<TestArgs, VoidResult>("write", &args("x"), RpcSemantics::Mutating)
        .await
        .expect_err("the deadline must expire before the write");
    assert!(matches!(
        error.timeout_error(),
        Some(timeout) if timeout.stage() == TimeoutStage::Write
    ));
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}

struct DeadlineExpiringIdleTransport(Arc<TestClock>, NoWriteTransport);

impl AuthenticatedMessageTransport for DeadlineExpiringIdleTransport {
    fn send_message<'a>(&'a mut self, payload: &'a [u8]) -> BoxFuture<'a, Result<(), SendError>> {
        self.1.send_message(payload)
    }

    fn receive_message<'a>(&'a mut self) -> BoxFuture<'a, Result<Vec<u8>, Error>> {
        self.1.receive_message()
    }

    fn is_reusable(&mut self) -> bool {
        self.0.advance(Duration::from_secs(2));
        true
    }
}

#[tokio::test]
async fn expiry_during_checkout_liveness_stops_business_io() {
    use crate::client::{Connection, PoolKey};

    let clock = Arc::new(TestClock::new());
    let writes = Arc::new(AtomicUsize::new(0));
    let client = builder(&["thrift://127.0.0.1:19083"])
        .clock(clock.clone())
        .max_connections_per_endpoint(1)
        .connect_timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let endpoint = &client.endpoints()[0];
    let key = PoolKey::new(endpoint.clone(), client.inner.identity.clone());
    client.inner.pool.put(Connection::new(
        key,
        ConnectionKind::Authenticated(Box::new(DeadlineExpiringIdleTransport(
            clock.clone(),
            NoWriteTransport {
                writes: writes.clone(),
            },
        ))),
        crate::client::Clock::now(clock.as_ref()),
    ));
    let error = client
        .execute::<TestArgs, VoidResult>("write", &args("x"), RpcSemantics::Mutating)
        .await
        .unwrap_err();
    assert_eq!(writes.load(Ordering::SeqCst), 0, "got {error:?}");
    assert_eq!(
        error.timeout_error().unwrap().stage(),
        TimeoutStage::Connect
    );
}

struct ExpiredStaleTransport(Arc<TestClock>);

impl AuthenticatedMessageTransport for ExpiredStaleTransport {
    fn send_message<'a>(&'a mut self, _payload: &'a [u8]) -> BoxFuture<'a, Result<(), SendError>> {
        panic!("stale connection must not be used");
    }

    fn receive_message<'a>(&'a mut self) -> BoxFuture<'a, Result<Vec<u8>, Error>> {
        panic!("stale connection must not be used");
    }

    fn is_reusable(&mut self) -> bool {
        self.0.advance(Duration::from_secs(2));
        false
    }
}

struct CountingClockConnector {
    clock: Arc<TestClock>,
    calls: Arc<AtomicUsize>,
    writes: Arc<AtomicUsize>,
}

impl Connector for CountingClockConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::NoAuth
    }

    fn identity(&self) -> Arc<str> {
        Arc::from("counting-deadline-test")
    }

    fn connect<'a>(
        &'a self,
        _endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            Ok(ConnectionKind::Authenticated(Box::new(NoWriteTransport {
                writes: self.writes.clone(),
            })))
        })
    }
}

#[tokio::test]
async fn stale_probe_spending_setup_budget_stops_before_dialing() {
    use crate::client::{Connection, PoolKey};

    let clock = Arc::new(TestClock::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let writes = Arc::new(AtomicUsize::new(0));
    let client = builder(&["thrift://127.0.0.1:19083"])
        .connector(Arc::new(CountingClockConnector {
            clock: clock.clone(),
            calls: calls.clone(),
            writes: writes.clone(),
        }))
        .clock(clock.clone())
        .connect_timeout(Duration::from_secs(1))
        .request_timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let endpoint = &client.endpoints()[0];
    let key = PoolKey::new(endpoint.clone(), client.inner.identity.clone());
    client.inner.pool.put(Connection::new(
        key,
        ConnectionKind::Authenticated(Box::new(ExpiredStaleTransport(clock.clone()))),
        crate::client::Clock::now(clock.as_ref()),
    ));

    let error = client
        .execute::<TestArgs, VoidResult>("write", &args("x"), RpcSemantics::Mutating)
        .await
        .unwrap_err();
    assert_eq!(writes.load(Ordering::SeqCst), 0, "got {error:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "got {error:?}");
    assert_eq!(
        error.timeout_error().unwrap().stage(),
        TimeoutStage::Connect
    );
}

#[tokio::test]
async fn unexpired_deadline_still_starts_business_io() {
    let (client, writes) = clocked_client(Duration::ZERO);

    let error = client
        .execute::<TestArgs, VoidResult>("write", &args("x"), RpcSemantics::Mutating)
        .await
        .expect_err("the recording transport has no reply");
    assert!(error.is_uncertain());
    assert_eq!(writes.load(Ordering::SeqCst), 1);
}

struct DeadlineExpiringArgs(Arc<TestClock>);

impl ThriftValue for DeadlineExpiringArgs {
    const WIRE_TYPE: WireType = TestArgs::WIRE_TYPE;

    fn encode(&self, encoder: &mut TBinaryEncoder) -> Result<(), WireError> {
        self.0.advance(Duration::from_secs(11));
        args("x").encode(encoder)
    }

    async fn decode<R: AsyncBufRead + Send + Unpin>(
        _reader: &mut WireReader<'_, R>,
    ) -> Result<Self, WireError> {
        unreachable!("these args are used only to send a request")
    }
}

#[tokio::test]
async fn deadline_expiring_during_encode_does_not_start_business_io() {
    let clock = Arc::new(TestClock::new());
    let writes = Arc::new(AtomicUsize::new(0));
    let client = builder(&["thrift://127.0.0.1:19083"])
        .connector(Arc::new(ClockConnector {
            clock: clock.clone(),
            writes: writes.clone(),
            advance: Duration::ZERO,
        }))
        .clock(clock.clone())
        .request_timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(10))
        .attempt_timeout(Duration::from_secs(10))
        .build()
        .expect("client");

    let error = client
        .execute::<DeadlineExpiringArgs, VoidResult>(
            "write",
            &DeadlineExpiringArgs(clock),
            RpcSemantics::Mutating,
        )
        .await
        .expect_err("the deadline must expire before the business write");
    assert_eq!(writes.load(Ordering::SeqCst), 0, "got {error:?}");
    assert!(matches!(
        error.timeout_error(),
        Some(timeout) if timeout.stage() == TimeoutStage::Write
    ));
}
