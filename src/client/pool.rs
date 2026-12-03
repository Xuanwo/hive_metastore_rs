//! Identity-isolated idle connection pool.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use super::Ugi;
use super::connection::Connection;
use super::endpoint::Endpoint;
use crate::observe::trace_event;

/// The authentication identity a connection belongs to.
///
/// The authentication component is supplied by the connector. It must include
/// every setting that changes what the connection is authorized to do, for
/// example the SASL mechanism, principal, QOP policy and confidentiality
/// requirement. The user/group identity is kept separate so a non-secure
/// `set_ugi` identity can never share a connection with another identity.
#[derive(Clone, Eq, Hash, PartialEq)]
pub(crate) struct ConnectionIdentity {
    auth: Arc<str>,
    ugi: Option<Ugi>,
}

impl ConnectionIdentity {
    pub(crate) fn new(auth: Arc<str>, ugi: Option<Ugi>) -> Self {
        Self { auth, ugi }
    }
}

impl fmt::Debug for ConnectionIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionIdentity")
            .field("auth", &self.auth)
            .field("ugi", &self.ugi)
            .finish()
    }
}

/// The key of one idle-connection bucket.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct PoolKey {
    endpoint: Endpoint,
    identity: ConnectionIdentity,
}

impl PoolKey {
    pub(crate) fn new(endpoint: Endpoint, identity: ConnectionIdentity) -> Self {
        Self { endpoint, identity }
    }

    /// Returns the endpoint this key belongs to.
    ///
    /// Only read by observability events, so it is unused in a build without
    /// the `tracing` feature.
    #[allow(dead_code)]
    pub(crate) fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
}

/// A per-endpoint, per-identity idle connection pool.
///
/// A connection is moved out of the pool for the duration of one request and
/// is inserted back only after the complete matching reply was consumed. A
/// dropped request future therefore drops its connection instead of returning
/// a possibly desynchronized one to the pool.
pub(crate) struct Pool {
    max_idle: usize,
    state: Mutex<HashMap<PoolKey, Vec<Connection>>>,
}

impl Pool {
    pub(crate) fn new(max_idle: usize) -> Self {
        Self {
            max_idle,
            state: Mutex::new(HashMap::new()),
        }
    }

    /// Takes one clean idle connection for `key`, if any.
    pub(crate) fn take(&self, key: &PoolKey) -> Option<Connection> {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        let idle = state.get_mut(key)?;
        let connection = idle.pop();
        if idle.is_empty() {
            state.remove(key);
        }
        debug_assert!(
            connection.as_ref().is_none_or(|conn| conn.is_clean()),
            "a dirty connection must never be in the idle pool"
        );
        connection
    }

    /// Returns a fully consumed, clean connection to the pool.
    ///
    /// The connection is closed instead when the pool is disabled or the
    /// bucket is already at its idle limit. A dirty connection is never pooled.
    pub(crate) fn put(&self, connection: Connection) {
        if self.max_idle == 0 {
            trace_event!(
                debug,
                endpoint = %connection.key().endpoint(),
                reason = "pool_disabled",
                "hms.pool.evicted"
            );
            return;
        }
        if !connection.is_clean() {
            debug_assert!(false, "a dirty connection must not be pooled");
            return;
        }

        let key = connection.key().clone();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        let idle = state.entry(key).or_default();
        if idle.len() < self.max_idle {
            idle.push(connection);
        } else {
            trace_event!(
                debug,
                endpoint = %connection.key().endpoint(),
                reason = "idle_limit",
                "hms.pool.evicted"
            );
        }
    }
}

#[cfg(test)]
mod tests {

    use tokio::net::TcpListener;

    use super::*;
    use crate::client::connector::{Connector, NoAuthConnector};
    use crate::transport::TransportConfig;

    async fn connected(endpoint: &Endpoint) -> Connection {
        let connector = NoAuthConnector::new(TransportConfig::default());
        let kind = connector.connect(endpoint).await.expect("connect");
        Connection::new(
            PoolKey::new(
                endpoint.clone(),
                ConnectionIdentity::new(Arc::from("noauth"), None),
            ),
            kind,
        )
    }

    #[tokio::test]
    async fn identities_and_endpoints_never_share_idle_connections() {
        // Both endpoints accept connections for the duration of the test.
        let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let second = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let first = Endpoint::new("127.0.0.1", first.local_addr().unwrap().port()).unwrap();
        let second = Endpoint::new("127.0.0.1", second.local_addr().unwrap().port()).unwrap();

        let pool = Pool::new(4);
        let identity = ConnectionIdentity::new(Arc::from("noauth"), None);
        let other_identity = ConnectionIdentity::new(Arc::from("other-auth"), None);
        let alice = PoolKey::new(first.clone(), identity.clone());
        let bob = PoolKey::new(first.clone(), other_identity);
        let elsewhere = PoolKey::new(second, identity);

        pool.put(connected(&first).await);
        assert!(pool.take(&bob).is_none());
        assert!(pool.take(&elsewhere).is_none());
        assert!(pool.take(&alice).is_some());
    }

    #[tokio::test]
    async fn idle_limit_closes_extra_connections() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let key = PoolKey::new(
            endpoint.clone(),
            ConnectionIdentity::new(Arc::from("noauth"), None),
        );

        let pool = Pool::new(1);
        pool.put(connected(&endpoint).await);
        pool.put(connected(&endpoint).await);
        assert!(pool.take(&key).is_some());
        assert!(pool.take(&key).is_none());
    }

    #[tokio::test]
    async fn zero_idle_limit_disables_pooling() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let key = PoolKey::new(
            endpoint.clone(),
            ConnectionIdentity::new(Arc::from("noauth"), None),
        );

        let pool = Pool::new(0);
        pool.put(connected(&endpoint).await);
        assert!(pool.take(&key).is_none());
    }
}
