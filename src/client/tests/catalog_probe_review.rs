//! Deadline regression tests for the per-connection catalog probe.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::client::Endpoint;
use crate::client::connection::{
    AuthenticatedMessageTransport, BoxFuture, ConnectionKind, SendError,
};
use crate::client::connector::{Connector, NoAuthConnector};
use crate::error::Error;
use crate::transport::{AuthMode, Framing, TransportConfig};

use super::fake::FakeHms;
use super::{builder, write_routed};

struct StalledProbeTransport(Arc<AtomicUsize>);

impl AuthenticatedMessageTransport for StalledProbeTransport {
    fn send_message<'a>(&'a mut self, _payload: &'a [u8]) -> BoxFuture<'a, Result<(), SendError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(pending())
    }

    fn receive_message(&mut self) -> BoxFuture<'_, Result<Vec<u8>, Error>> {
        panic!("the stalled send cannot reach reply processing")
    }
}

struct ProbeConnector {
    blocked_port: u16,
    stalled_sends: Arc<AtomicUsize>,
    fallback: NoAuthConnector,
}

impl Connector for ProbeConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::NoAuth
    }

    fn identity(&self) -> Arc<str> {
        Arc::from("catalog-probe-review")
    }

    fn connect<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        if endpoint.port() == self.blocked_port {
            let transport = StalledProbeTransport(self.stalled_sends.clone());
            Box::pin(async move { Ok(ConnectionKind::Authenticated(Box::new(transport))) })
        } else {
            self.fallback.connect(endpoint)
        }
    }
}

#[tokio::test]
async fn stalled_catalog_probe_send_fails_over_before_a_mutating_rpc() {
    let secondary = FakeHms::start(Framing::Buffered).await;
    let stalled_sends = Arc::new(AtomicUsize::new(0));
    // Pick a loopback port that is not the fake server's port; the connector
    // intercepts it and never dials.
    let primary = if secondary.uri().ends_with(":2") {
        3
    } else {
        2
    };
    let client = builder(&[&format!("thrift://127.0.0.1:{primary}"), &secondary.uri()])
        .attempt_timeout(Duration::from_millis(50))
        .request_timeout(Duration::from_millis(500))
        .connector(Arc::new(ProbeConnector {
            blocked_port: primary,
            stalled_sends: stalled_sends.clone(),
            fallback: NoAuthConnector::new(TransportConfig::builder().build().unwrap()),
        }))
        .build()
        .unwrap();

    let result = tokio::time::timeout(
        Duration::from_secs(1),
        write_routed(&client, "analytics", "write_once", "value"),
    )
    .await;
    assert_eq!(stalled_sends.load(Ordering::SeqCst), 1);
    assert!(
        matches!(result, Ok(Ok(()))),
        "the routed write should succeed on the secondary after the probe send timeout; \
         result={result:?}, secondary probes={}, secondary writes={}",
        secondary.catalogs_calls(),
        secondary.write_calls(),
    );
    assert_eq!(secondary.catalogs_calls(), 1);
    assert_eq!(secondary.write_calls(), 1);
}
