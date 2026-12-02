//! Failover, retry-safety and deadline tests.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::client::connection::{BoxFuture, ConnectionKind};
use crate::client::connector::{Connector, NoAuthConnector};
use crate::client::{Client, Endpoint, RpcSemantics};
use crate::error::{ConfigError, Error, ProtocolErrorKind};
use crate::transport::{AuthMode, Framing, TransportConfig};

use super::fake::FakeHms;
use super::models::{EchoResult, TestArgs, args};
use super::{builder, echo, lock, write_once};

fn dead_endpoint() -> Endpoint {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind a temporary port");
    let port = listener.local_addr().expect("temporary address").port();
    drop(listener);
    Endpoint::new("127.0.0.1", port).expect("dead endpoint")
}

struct SlowHandshakeConnector {
    inner: NoAuthConnector,
    slow: Endpoint,
}

impl Connector for SlowHandshakeConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::NoAuth
    }

    fn identity(&self) -> Arc<str> {
        Arc::from("slow-handshake-test")
    }

    fn connect<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        Box::pin(async move {
            let kind = self.inner.connect(endpoint).await?;
            if endpoint == &self.slow {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            Ok(kind)
        })
    }
}

#[tokio::test]
async fn primary_refusal_fails_over_to_the_next_endpoint() {
    let server = FakeHms::start(Framing::Buffered).await;
    let dead = dead_endpoint();
    let client = builder(&[&dead.to_string(), &server.uri()])
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert_eq!(server.accepts(), 1);
}

#[tokio::test]
async fn setup_handshake_timeout_fails_over() {
    let primary = FakeHms::start(Framing::Buffered).await;
    let secondary = FakeHms::start(Framing::Buffered).await;
    let connector = Arc::new(SlowHandshakeConnector {
        inner: NoAuthConnector::new(TransportConfig::default()),
        slow: primary.endpoint(),
    });

    let client = builder(&[&primary.uri(), &secondary.uri()])
        .connect_timeout(Duration::from_millis(500))
        .connector(connector)
        .build()
        .expect("client");

    let started = Instant::now();
    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(primary.accepts(), 1);
    assert_eq!(secondary.accepts(), 1);
}

#[tokio::test]
async fn read_failure_fails_over_and_reuses_the_secondary_connection() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.drop_echo(true);
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert_eq!(primary.accepts(), 1);
    assert_eq!(primary.echo_calls(), 1);
    assert_eq!(secondary.accepts(), 1);

    assert_eq!(echo(&client, "again").await.expect("echo"), "again");
    assert_eq!(secondary.accepts(), 1);
    assert_eq!(secondary.echo_calls(), 2);
}

#[tokio::test]
async fn read_attempt_timeout_fails_over() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.set_echo_delay(Duration::from_secs(30));
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .attempt_timeout(Duration::from_millis(400))
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert_eq!(primary.accepts(), 1);
    assert_eq!(primary.echo_calls(), 1);
    assert_eq!(secondary.accepts(), 1);
    assert_eq!(secondary.echo_calls(), 1);
}

#[tokio::test]
async fn post_write_drop_is_uncertain_executes_once_and_never_retries() {
    let primary = FakeHms::start(Framing::Buffered).await;
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    let error = lock(&client, "lock").await.expect_err("must be uncertain");
    let Error::UncertainOutcome(uncertain) = error else {
        panic!("expected UncertainOutcome, got {error}");
    };
    assert_eq!(uncertain.operation(), "lock");
    assert!(
        uncertain
            .to_string()
            .contains("may or may not have been executed")
    );

    assert_eq!(primary.write_calls(), 1);
    assert_eq!(secondary.accepts(), 0);
    assert_eq!(secondary.write_calls(), 0);

    assert_eq!(echo(&client, "after").await.expect("echo"), "after");
    assert_eq!(primary.accepts(), 2);
    assert_eq!(primary.write_calls(), 1);
}

#[tokio::test]
async fn framed_post_write_drop_is_uncertain_and_never_retries() {
    let primary = FakeHms::start(Framing::Framed).await;
    let secondary = FakeHms::start(Framing::Framed).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .transport(super::framed_transport())
        .build()
        .expect("client");

    let error = lock(&client, "lock").await.expect_err("must be uncertain");
    assert!(matches!(error, Error::UncertainOutcome(_)));
    assert_eq!(primary.write_calls(), 1);
    assert_eq!(secondary.accepts(), 0);
    assert_eq!(secondary.write_calls(), 0);

    assert_eq!(echo(&client, "after").await.expect("echo"), "after");
    assert_eq!(primary.accepts(), 2);
    assert_eq!(primary.write_calls(), 1);
}

#[tokio::test]
async fn write_attempt_timeout_is_uncertain_and_never_retries() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.set_write_delay(Duration::from_secs(30));
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .attempt_timeout(Duration::from_millis(400))
        .build()
        .expect("client");

    let error = write_once(&client, "lock")
        .await
        .expect_err("must be uncertain");
    let Error::UncertainOutcome(uncertain) = &error else {
        panic!("expected UncertainOutcome, got {error}");
    };
    assert_eq!(uncertain.operation(), "write_once");

    assert_eq!(primary.write_calls(), 1);
    assert_eq!(secondary.accepts(), 0);
    assert_eq!(secondary.write_calls(), 0);
}

#[tokio::test]
async fn overall_deadline_caps_the_last_attempt() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.set_echo_delay(Duration::from_secs(30));
    let secondary = FakeHms::start(Framing::Buffered).await;
    secondary.set_echo_delay(Duration::from_secs(30));
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .attempt_timeout(Duration::from_millis(400))
        .request_timeout(Duration::from_millis(500))
        .build()
        .expect("client");

    let started = Instant::now();
    let error = echo(&client, "nope").await.expect_err("must time out");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(matches!(error, Error::Timeout(_)));
    assert_eq!(primary.accepts(), 1);
    assert_eq!(secondary.accepts(), 1);
}

#[tokio::test]
async fn unknown_method_reply_is_definitive_and_reuses_the_connection() {
    let primary = FakeHms::start(Framing::Buffered).await;
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    for semantics in [RpcSemantics::ReadOnly, RpcSemantics::Mutating] {
        let error = client
            .execute::<TestArgs, EchoResult>("unsupported_method", &args("x"), semantics)
            .await
            .expect_err("the server must reject the method");
        match error {
            Error::Protocol(error) => {
                assert_eq!(error.kind(), ProtocolErrorKind::ApplicationException);
                assert_eq!(error.application_error_code(), Some(1));
            }
            other => panic!("expected the original protocol error, got {other}"),
        }
    }

    // The complete exception reply left the connection protocol-clean, and
    // the definitive result did not fail over.
    assert_eq!(primary.accepts(), 1);
    assert_eq!(secondary.accepts(), 0);
    assert_eq!(echo(&client, "after").await.expect("echo"), "after");
    assert_eq!(primary.accepts(), 1);
}

#[test]
fn builder_rejects_empty_endpoints_and_zero_timeouts() {
    let error = Client::builder().build().expect_err("empty endpoints");
    assert!(matches!(error, Error::Config(ConfigError::NoEndpoints)));

    let error = Client::builder()
        .uri("thrift://localhost:9083")
        .request_timeout(Duration::ZERO)
        .build()
        .expect_err("zero request timeout");
    assert!(matches!(
        error,
        Error::Config(ConfigError::ZeroTimeout {
            field: "request_timeout"
        })
    ));
}
