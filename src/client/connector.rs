//! Connection establishment boundary.
//!
//! The client owns endpoint selection, deadlines, pooling and retry policy. A
//! connector owns turning one endpoint into a ready transport. The built-in
//! connector uses the non-authenticated transport stack; the SASL layer plugs
//! into the same seam without changing client behaviour on failover.

use std::sync::Arc;

use crate::error::Error;
use crate::transport::{AuthMode, Transport, TransportConfig};

use super::connection::{BoxFuture, ConnectionKind};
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
