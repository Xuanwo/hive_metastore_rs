//! Test-only authenticated message transport.
//!
//! This mirrors the SASL transport boundary that #41 will provide: one whole
//! Thrift message per record, with record framing fully encapsulated. It lets
//! the client tests cover the authenticated path and failover identity before
//! the real TSASL module lands.

use std::io;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::client::connection::{
    AuthenticatedMessageTransport, BoxFuture, ConnectionKind, SendError,
};
use crate::client::connector::Connector;
use crate::client::{Client, Endpoint};
use crate::error::{
    AuthError, AuthErrorKind, ConfigError, Error, ProtocolError, ProtocolErrorKind, TransportError,
    TransportStage,
};
use crate::transport::{AuthMode, Framing, Transport, TransportConfig};

use super::fake::FakeHms;
use super::{builder, echo};

const SASL_IDENTITY: &str = "sasl:PLAIN:alice:auth-conf";

struct RecordTransport {
    inner: Transport,
}

impl AuthenticatedMessageTransport for RecordTransport {
    fn send_message<'a>(&'a mut self, payload: &'a [u8]) -> BoxFuture<'a, Result<(), SendError>> {
        Box::pin(async move {
            let result = async {
                let len = i32::try_from(payload.len()).map_err(|_| {
                    Error::from(ProtocolError::new(
                        ProtocolErrorKind::ResourceLimit,
                        "test SASL record is too large",
                    ))
                })?;
                self.inner
                    .write_all(&len.to_be_bytes())
                    .await
                    .map_err(write_error)?;
                self.inner.write_all(payload).await.map_err(write_error)?;
                self.inner.flush().await.map_err(write_error)?;
                Ok::<(), Error>(())
            }
            .await;

            result.map_err(|error| SendError {
                error,
                may_have_sent: true,
            })
        })
    }

    fn receive_message<'a>(&'a mut self) -> BoxFuture<'a, Result<Vec<u8>, Error>> {
        Box::pin(async move {
            let mut header = [0u8; 4];
            self.inner
                .read_exact(&mut header)
                .await
                .map_err(read_error)?;
            let len = i32::from_be_bytes(header);
            if len <= 0 {
                return Err(Error::from(ProtocolError::new(
                    ProtocolErrorKind::Envelope,
                    format!("invalid test SASL record length {len}"),
                )));
            }
            let mut payload = vec![0u8; len as usize];
            self.inner
                .read_exact(&mut payload)
                .await
                .map_err(read_error)?;
            Ok(payload)
        })
    }
}

fn write_error(error: io::Error) -> Error {
    Error::from(TransportError::new(TransportStage::Write, error))
}

fn read_error(error: io::Error) -> Error {
    Error::from(TransportError::new(TransportStage::Read, error))
}

struct StubSaslConnector {
    transport: TransportConfig,
    fail: Endpoint,
    seen: Arc<Mutex<Vec<(String, String)>>>,
}

impl Connector for StubSaslConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::Sasl
    }

    fn identity(&self) -> Arc<str> {
        Arc::from(SASL_IDENTITY)
    }

    fn connect<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        Box::pin(async move {
            let transport =
                Transport::connect(&self.transport, endpoint.host(), endpoint.port()).await?;
            self.seen
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push((endpoint.authority(), self.identity().to_string()));

            if endpoint == &self.fail {
                return Err(Error::from(AuthError::new(
                    AuthErrorKind::Negotiation,
                    "stub SASL handshake rejected",
                )));
            }

            Ok(ConnectionKind::Authenticated(Box::new(RecordTransport {
                inner: transport,
            })))
        })
    }
}

#[tokio::test]
async fn authenticated_failover_keeps_the_same_identity_and_never_downgrades() {
    let primary = FakeHms::start(Framing::Framed).await;
    let secondary = FakeHms::start(Framing::Framed).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let connector = Arc::new(StubSaslConnector {
        transport: TransportConfig::default(),
        fail: primary.endpoint(),
        seen: seen.clone(),
    });

    let client = builder(&[&primary.uri(), &secondary.uri()])
        .connector(connector)
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert_eq!(primary.accepts(), 1);
    assert_eq!(secondary.accepts(), 1);

    let seen = seen.lock().unwrap_or_else(|err| err.into_inner());
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|(_, identity)| identity == SASL_IDENTITY));
}

#[tokio::test]
async fn authenticated_messages_reuse_one_record_bounded_connection() {
    let server = FakeHms::start(Framing::Framed).await;
    let connector = Arc::new(StubSaslConnector {
        transport: TransportConfig::default(),
        fail: Endpoint::new("127.0.0.1", 1).expect("unused endpoint"),
        seen: Arc::new(Mutex::new(Vec::new())),
    });
    let client: Client = builder(&[&server.uri()])
        .connector(connector)
        .build()
        .expect("client");

    assert_eq!(echo(&client, "one").await.expect("echo"), "one");
    assert_eq!(echo(&client, "two").await.expect("echo"), "two");
    assert_eq!(server.accepts(), 1);
    assert_eq!(server.echo_calls(), 2);
}

#[test]
fn ugi_is_rejected_with_an_authenticated_connector() {
    let connector = Arc::new(StubSaslConnector {
        transport: TransportConfig::default(),
        fail: Endpoint::new("127.0.0.1", 1).expect("unused endpoint"),
        seen: Arc::new(Mutex::new(Vec::new())),
    });
    let error = builder(&["thrift://localhost:9083"])
        .ugi("alice", Vec::<String>::new())
        .connector(connector)
        .build()
        .expect_err("ugi with SASL must be rejected");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::UgiWithSasl)
    ));
}
