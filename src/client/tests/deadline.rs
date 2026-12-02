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
            Err(Error::Transport(TransportError::new(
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
        error,
        Error::Timeout(ref timeout) if timeout.stage() == TimeoutStage::Write
    ));
    assert_eq!(writes.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unexpired_deadline_still_starts_business_io() {
    let (client, writes) = clocked_client(Duration::ZERO);

    let error = client
        .execute::<TestArgs, VoidResult>("write", &args("x"), RpcSemantics::Mutating)
        .await
        .expect_err("the recording transport has no reply");
    assert!(matches!(error, Error::UncertainOutcome(_)));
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
        error,
        Error::Timeout(ref timeout) if timeout.stage() == TimeoutStage::Write
    ));
}
