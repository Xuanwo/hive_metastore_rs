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
use super::{builder, echo, echo_routed, lock, write_once, write_routed};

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
    let Some(uncertain) = error.uncertain_outcome() else {
        panic!("expected UncertainOutcome, got {error}");
    };
    assert_eq!(uncertain.operation(), "lock");
    assert!(
        uncertain
            .to_string()
            .contains("may or may not have been executed")
    );
    // The typed cause is the drop transport failure, not a deadline.
    assert!(uncertain.error().is_transport());
    assert!(!uncertain.error().is_timeout());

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
    assert!(error.is_uncertain());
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
    let Some(uncertain) = error.uncertain_outcome() else {
        panic!("expected UncertainOutcome, got {error}");
    };
    assert_eq!(uncertain.operation(), "write_once");
    // The typed cause is the send deadline, not a transport failure.
    assert!(uncertain.error().is_timeout());
    assert!(!uncertain.error().is_transport());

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
    assert!(error.is_timeout());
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
        let protocol = error
            .protocol_error()
            .unwrap_or_else(|| panic!("expected the original protocol error, got {error}"));
        assert_eq!(protocol.kind(), ProtocolErrorKind::ApplicationException);
        assert_eq!(protocol.application_error_code(), Some(1));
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
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::NoEndpoints)
    ));

    let error = Client::builder()
        .uri("thrift://localhost:9083")
        .request_timeout(Duration::ZERO)
        .build()
        .expect_err("zero request timeout");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::ZeroTimeout {
            field: "request_timeout"
        })
    ));
}

#[test]
fn sasl_transport_without_sasl_config_fails_at_build() {
    let error = Client::builder()
        .uri(dead_endpoint().to_string())
        .transport(
            TransportConfig::builder()
                .auth(AuthMode::Sasl)
                .build()
                .expect("SASL transport"),
        )
        .build()
        .expect_err("a SASL transport without a SASL configuration must fail at build");

    // `ClientBuilder::sasl` is the single source of SASL mode, so this
    // mismatch is reported without attempting a connection to the dead port.
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::SaslHandshakeRequired)
    ));
}

#[tokio::test]
async fn explicit_catalog_read_skips_hive_2_3_endpoint() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.set_catalog_support(false);
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    assert_eq!(
        echo_routed(&client, "analytics", "hello")
            .await
            .expect("routed echo"),
        "hello"
    );
    assert_eq!(primary.catalogs_calls(), 1);
    assert_eq!(primary.echo_calls(), 0);
    assert_eq!(secondary.catalogs_calls(), 1);
    assert_eq!(secondary.echo_calls(), 1);
}

#[tokio::test]
async fn explicit_catalog_write_is_never_sent_to_hive_2_3_endpoint() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.set_catalog_support(false);
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    write_routed(&client, "analytics", "write_once", "value")
        .await
        .expect("routed write");
    assert_eq!(primary.catalogs_calls(), 1);
    assert_eq!(primary.write_calls(), 0);
    assert_eq!(secondary.catalogs_calls(), 1);
    assert_eq!(secondary.write_calls(), 1);
}

#[tokio::test]
async fn catalog_probe_transient_failure_fails_over_before_business_request() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.set_catalog_support(true);
    primary.drop_catalogs(true);
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    assert_eq!(
        echo_routed(&client, "analytics", "hello")
            .await
            .expect("routed echo"),
        "hello"
    );
    assert_eq!(primary.catalogs_calls(), 1);
    assert_eq!(primary.echo_calls(), 0);
    assert_eq!(secondary.catalogs_calls(), 1);
    assert_eq!(secondary.echo_calls(), 1);
}

#[tokio::test]
async fn catalog_listing_fails_over_past_hive_2_3_endpoint() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.set_catalog_support(false);
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    assert_eq!(
        client.get_catalogs().await.expect("catalog listing"),
        vec!["hive".to_owned()]
    );
    assert_eq!(primary.catalogs_calls(), 1);
    assert_eq!(secondary.catalogs_calls(), 1);
}

#[tokio::test]
async fn post_probe_write_drop_is_uncertain_and_not_replayed() {
    let primary = FakeHms::start(Framing::Buffered).await;
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    let error = write_routed(&client, "analytics", "lock", "value")
        .await
        .expect_err("must be uncertain");
    assert!(error.is_uncertain());
    assert_eq!(primary.catalogs_calls(), 1);
    assert_eq!(primary.write_calls(), 1);
    assert_eq!(secondary.catalogs_calls(), 0);
    assert_eq!(secondary.write_calls(), 0);
}

#[tokio::test]
async fn catalog_probe_is_cached_per_connection() {
    let primary = FakeHms::start(Framing::Buffered).await;
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    assert_eq!(
        echo_routed(&client, "analytics", "one")
            .await
            .expect("first routed echo"),
        "one"
    );
    assert_eq!(
        echo_routed(&client, "analytics", "two")
            .await
            .expect("second routed echo"),
        "two"
    );
    assert_eq!(primary.catalogs_calls(), 1);
    assert_eq!(primary.echo_calls(), 2);
    assert_eq!(secondary.catalogs_calls(), 0);
    assert_eq!(secondary.echo_calls(), 0);
}

#[tokio::test]
async fn reconnect_probes_catalog_support_again() {
    let primary = FakeHms::start(Framing::Buffered).await;
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&primary.uri(), &secondary.uri()])
        .build()
        .expect("client");

    assert_eq!(
        echo_routed(&client, "analytics", "one")
            .await
            .expect("first routed echo"),
        "one"
    );
    assert_eq!(primary.catalogs_calls(), 1);

    // The read reply is lost, so the read-only request fails over and the
    // primary connection is discarded.
    primary.drop_echo(true);
    assert_eq!(
        echo_routed(&client, "analytics", "two")
            .await
            .expect("failover routed echo"),
        "two"
    );
    assert_eq!(primary.echo_calls(), 2);
    assert_eq!(secondary.catalogs_calls(), 1);
    assert_eq!(secondary.echo_calls(), 1);

    // The next request reconnects to the primary and probes again; it does not
    // reuse a client-wide capability learned from the old connection.
    primary.drop_echo(false);
    assert_eq!(
        echo_routed(&client, "analytics", "three")
            .await
            .expect("reconnected routed echo"),
        "three"
    );
    assert_eq!(primary.catalogs_calls(), 2);
    assert_eq!(primary.echo_calls(), 3);
    assert_eq!(secondary.echo_calls(), 1);
}

#[cfg(feature = "tracing")]
mod observability {
    use std::io;

    use super::*;
    use crate::error::{TransportError, TransportStage};
    use crate::observe::test_support::capture;

    /// Returns a deterministic pre-send failure for one endpoint.
    ///
    /// The test must not depend on how a host reports a refused connection:
    /// Windows can report a timeout where Linux reports a refusal.
    struct FailingConnector {
        inner: NoAuthConnector,
        failed: Endpoint,
    }

    impl Connector for FailingConnector {
        fn auth_mode(&self) -> AuthMode {
            AuthMode::NoAuth
        }

        fn identity(&self) -> Arc<str> {
            Arc::from("deterministic-failover-test")
        }

        fn connect<'a>(
            &'a self,
            endpoint: &'a Endpoint,
        ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
            Box::pin(async move {
                if endpoint == &self.failed {
                    return Err(Error::from(TransportError::new(
                        TransportStage::Connect,
                        io::Error::other("deterministic connector failure"),
                    )));
                }
                self.inner.connect(endpoint).await
            })
        }
    }

    #[tokio::test]
    async fn failover_event_is_emitted_only_between_endpoints() {
        let server = FakeHms::start(Framing::Buffered).await;
        let failed = Endpoint::new("127.0.0.1", 1).expect("failed endpoint");
        let client = builder(&[&failed.to_string(), &server.uri()])
            .connector(Arc::new(FailingConnector {
                inner: NoAuthConnector::new(TransportConfig::default()),
                failed: failed.clone(),
            }))
            .build()
            .expect("client");

        let (events, guard) = capture();
        assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
        drop(guard);

        let text = events.text();
        let failover_events: Vec<_> = text
            .lines()
            .filter(|line| line.contains("hms.endpoint.failover"))
            .collect();
        assert_eq!(failover_events.len(), 1, "{text}");
        let failover = failover_events[0];
        assert!(
            failover.contains(&format!("from={failed}")),
            "event: {failover}"
        );
        assert!(
            failover.contains(&format!("to={}", server.uri())),
            "event: {failover}"
        );
        assert!(failover.contains("category=transport"), "event: {failover}");
    }

    #[tokio::test]
    async fn last_endpoint_failure_is_not_a_failover() {
        let server = FakeHms::start(Framing::Buffered).await;
        server.drop_echo(true);
        let client = builder(&[&server.uri()]).build().expect("client");

        let (events, guard) = capture();
        let _ = echo(&client, "hello").await;
        drop(guard);

        let text = events.text();
        assert!(!text.contains("hms.endpoint.failover"), "events: {text}");
    }

    #[tokio::test]
    async fn uncertain_outcome_event_has_only_a_safe_category() {
        let server = FakeHms::start(Framing::Buffered).await;
        server.drop_echo(true);
        let client = builder(&[&server.uri()]).build().expect("client");

        let (events, guard) = capture();
        let error = client
            .execute::<TestArgs, EchoResult>("echo", &args("x"), RpcSemantics::Mutating)
            .await
            .expect_err("a post-send drop must be uncertain");
        drop(guard);

        assert!(error.is_uncertain(), "{error}");
        let text = events.text();
        assert!(text.contains("hms.rpc.uncertain_outcome"), "events: {text}");
        assert!(
            text.contains("category=uncertain_outcome"),
            "events: {text}"
        );
        assert!(text.contains("cause=transport"), "events: {text}");
        assert!(!text.contains("error="), "events: {text}");
    }
}
