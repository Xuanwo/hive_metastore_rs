//! Client-entry tests for pre-send vs possibly-sent authenticated failures.

use std::sync::Arc;

use crate::client::Endpoint;
use crate::client::connection::{
    AuthenticatedMessageTransport, BoxFuture, ConnectionKind, SendError,
};
use crate::client::connector::{Connector, NoAuthConnector};
use crate::error::{Error, TransportError, TransportStage};
use crate::transport::{AuthMode, Framing, TransportConfig};

use super::fake::FakeHms;
use super::{builder, write_once};

struct RejectingTransport {
    may_have_sent: bool,
}

impl AuthenticatedMessageTransport for RejectingTransport {
    fn send_message<'a>(&'a mut self, _payload: &'a [u8]) -> BoxFuture<'a, Result<(), SendError>> {
        let may_have_sent = self.may_have_sent;
        Box::pin(async move {
            Err(SendError {
                error: Error::Transport(TransportError::new(
                    TransportStage::Write,
                    std::io::Error::other("deterministic authenticated write rejection"),
                )),
                may_have_sent,
            })
        })
    }

    fn receive_message<'a>(&'a mut self) -> BoxFuture<'a, Result<Vec<u8>, Error>> {
        Box::pin(async move {
            Err(Error::Transport(TransportError::new(
                TransportStage::Read,
                std::io::Error::other("unexpected read after a failed send"),
            )))
        })
    }
}

struct StageConnector {
    failing: Endpoint,
    may_have_sent: bool,
    inner: NoAuthConnector,
}

impl Connector for StageConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::NoAuth
    }

    fn identity(&self) -> Arc<str> {
        Arc::from("send-stage-test")
    }

    fn connect<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        Box::pin(async move {
            if endpoint == &self.failing {
                Ok(ConnectionKind::Authenticated(Box::new(
                    RejectingTransport {
                        may_have_sent: self.may_have_sent,
                    },
                )))
            } else {
                self.inner.connect(endpoint).await
            }
        })
    }
}

fn client_with_failing_endpoint(secondary: &FakeHms, may_have_sent: bool) -> crate::client::Client {
    let failing = Endpoint::new("127.0.0.1", 1).expect("unused endpoint");
    builder(&[&failing.to_string(), &secondary.uri()])
        .connector(Arc::new(StageConnector {
            failing,
            may_have_sent,
            inner: NoAuthConnector::new(TransportConfig::default()),
        }))
        .build()
        .expect("client")
}

#[tokio::test]
async fn pre_send_authenticated_rejection_fails_over_without_uncertainty() {
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = client_with_failing_endpoint(&secondary, false);

    write_once(&client, "lock")
        .await
        .expect("a proven pre-send failure must fail over");

    assert_eq!(secondary.accepts(), 1);
    assert_eq!(secondary.write_calls(), 1);
}

#[tokio::test]
async fn possible_send_rejection_is_uncertain_and_never_replays() {
    let secondary = FakeHms::start(Framing::Buffered).await;
    let client = client_with_failing_endpoint(&secondary, true);

    let error = write_once(&client, "lock")
        .await
        .expect_err("an ambiguous send must be uncertain");
    assert!(matches!(error, Error::UncertainOutcome(_)));

    assert_eq!(secondary.accepts(), 0);
    assert_eq!(secondary.write_calls(), 0);
}
