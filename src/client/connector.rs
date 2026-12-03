//! Connection establishment boundary.
//!
//! The client owns endpoint selection, deadlines, pooling and retry policy. A
//! connector owns turning one endpoint into a ready transport. The built-in
//! connector uses the non-authenticated transport stack; the SASL layer plugs
//! into the same seam without changing client behaviour on failover.

use std::sync::Arc;

use crate::error::Error;
use crate::sasl::{QopPolicy, SaslConfig, SaslTransport};
use crate::transport::{AuthMode, Transport, TransportConfig};

use super::connection::{AuthenticatedMessageTransport, BoxFuture, ConnectionKind, SendError};
use super::endpoint::Endpoint;

/// Establishes one ready connection to an endpoint.
///
/// The connector is consulted once per attempt. It must not fall back to a
/// weaker authentication mode when called for a different endpoint: the same
/// connector and its identity are used for every endpoint of a client.
pub(crate) trait Connector: Send + Sync + 'static {
    /// Returns the authentication mode this connector establishes.
    fn auth_mode(&self) -> AuthMode;

    /// Returns a stable, non-secret identity of the authentication policy.
    ///
    /// It is part of the idle-connection pool key. It must include every
    /// setting that changes what a connection is authorized to do, for example
    /// the SASL mechanism, principal, QOP policy and confidentiality
    /// requirement.
    fn identity(&self) -> Arc<str>;

    /// Connects to `endpoint` and returns a ready transport.
    ///
    /// Any failure is before a business request has been written, so the
    /// client may fail over to another endpoint even for a mutating RPC.
    fn connect<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>>;
}

/// The built-in non-authenticated connector.
pub(crate) struct NoAuthConnector {
    transport: TransportConfig,
}

impl NoAuthConnector {
    pub(crate) fn new(transport: TransportConfig) -> Self {
        Self { transport }
    }
}

impl Connector for NoAuthConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::NoAuth
    }

    fn identity(&self) -> Arc<str> {
        Arc::from("noauth")
    }

    fn connect<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        Box::pin(async move {
            let transport =
                Transport::connect(&self.transport, endpoint.host(), endpoint.port()).await?;
            Ok(ConnectionKind::from_transport(transport))
        })
    }
}

/// The built-in SASL connector.
pub(crate) struct SaslConnector {
    transport: TransportConfig,
    sasl: SaslConfig,
    identity: Arc<str>,
}

impl SaslConnector {
    pub(crate) fn new(transport: TransportConfig, sasl: SaslConfig) -> Self {
        // The pool key must include every value that changes the negotiated
        // protection or record limits, not just the authenticated principal.
        let identity: Arc<str> = Arc::from(format!(
            "sasl:{}:{}:qop={}:confidential={}:limits={}:handshake={}",
            sasl.mechanism_name(),
            sasl.identity(),
            qop_policy_label(sasl.qop_policy()),
            sasl.requires_confidential_transport(),
            sasl.limits(),
            sasl.max_handshake_payload(),
        ));
        Self {
            transport,
            sasl,
            identity,
        }
    }
}

impl Connector for SaslConnector {
    fn auth_mode(&self) -> AuthMode {
        AuthMode::Sasl
    }

    fn identity(&self) -> Arc<str> {
        self.identity.clone()
    }

    fn connect<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> BoxFuture<'a, Result<ConnectionKind, Error>> {
        Box::pin(async move {
            let transport = SaslTransport::connect(
                &self.transport,
                endpoint.host(),
                endpoint.port(),
                &self.sasl,
            )
            .await?;
            Ok(authenticated_sasl(transport))
        })
    }
}

/// Wraps a ready `SaslTransport` in the client's authenticated message seam.
pub(crate) fn authenticated_sasl(transport: SaslTransport) -> ConnectionKind {
    ConnectionKind::Authenticated(Box::new(SaslAdapter { inner: transport }))
}

fn qop_policy_label(policy: QopPolicy) -> String {
    match policy {
        QopPolicy::AllowNegotiated => "negotiated".to_owned(),
        QopPolicy::AtLeast(qop) => format!("at-least-{}", qop.as_str()),
    }
}

struct SaslAdapter {
    inner: SaslTransport,
}

impl AuthenticatedMessageTransport for SaslAdapter {
    fn send_message<'a>(&'a mut self, payload: &'a [u8]) -> BoxFuture<'a, Result<(), SendError>> {
        Box::pin(async move {
            self.inner.send_message(payload).await.map_err(|error| {
                // The SASL layer distinguishes local outgoing-cap and wrap
                // failures from IO that may already have started.
                let may_have_sent = error.may_have_sent();
                SendError {
                    error: error.into_error(),
                    may_have_sent,
                }
            })
        })
    }

    fn receive_message<'a>(&'a mut self) -> BoxFuture<'a, Result<Vec<u8>, Error>> {
        Box::pin(self.inner.receive_message())
    }

    fn is_reusable(&mut self) -> bool {
        self.inner.is_idle_reusable()
    }
}
