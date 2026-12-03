//! Identity-isolated idle connection pool.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::Clock;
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

/// An idle connection and the instant it entered the pool.
struct IdleConnection {
    connection: Connection,
    idle_since: Instant,
}

/// A per-endpoint, per-identity idle connection pool.
///
/// A connection is moved out of the pool for the duration of one request and
/// is inserted back only after the complete matching reply was consumed. A
/// dropped request future therefore drops its connection instead of returning
/// a possibly desynchronized one to the pool.
///
/// Idle connections expire from the pool by age. A connection that has been
/// idle longer than `idle_timeout`, or that is older than `max_lifetime`, is
/// dropped instead of being handed to another request. The clock is supplied
/// by the client so tests can advance time without sleeping.
pub(crate) struct Pool {
    max_idle: usize,
    idle_timeout: Option<Duration>,
    max_lifetime: Option<Duration>,
    clock: Arc<dyn Clock>,
    state: Mutex<HashMap<PoolKey, Vec<IdleConnection>>>,
}

impl Pool {
    pub(crate) fn new(
        max_idle: usize,
        idle_timeout: Option<Duration>,
        max_lifetime: Option<Duration>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            max_idle,
            idle_timeout,
            max_lifetime,
            clock,
            state: Mutex::new(HashMap::new()),
        }
    }

    /// Takes one unexpired idle connection for `key`, if any.
    ///
    /// Expired connections are dropped while looking for a reusable one, so a
    /// bucket may yield nothing even when it was not empty.
    pub(crate) fn take(&self, key: &PoolKey) -> Option<Connection> {
        let now = self.clock.now();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        let idle = state.get_mut(key)?;
        // Prune every expired entry, not only the newest ones visited before
        // the first live connection. Otherwise an expired socket can stay
        // hidden behind a live LIFO entry and remain in the pool indefinitely.
        self.prune_expired(idle, now);
        let connection = idle.pop().map(|entry| entry.connection);
        if idle.is_empty() {
            state.remove(key);
        }
        let connection = connection?;
        debug_assert!(
            connection.is_clean(),
            "a dirty connection must never be in the idle pool"
        );
        Some(connection)
    }

    /// Returns a fully consumed, clean connection to the pool.
    ///
    /// The connection is closed instead when the pool is disabled, the bucket
    /// is already at its idle limit, or the connection has reached its maximum
    /// lifetime. A dirty connection is never pooled.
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

        let now = self.clock.now();
        if self
            .max_lifetime
            .is_some_and(|lifetime| expired(connection.created_at(), lifetime, now))
        {
            trace_event!(
                debug,
                endpoint = %connection.key().endpoint(),
                reason = "max_lifetime",
                "hms.pool.evicted"
            );
            return;
        }
        // A zero idle TTL means the connection must be closed immediately, not
        // stored and pruned on the next checkout.
        if self.idle_timeout.is_some_and(|timeout| timeout.is_zero()) {
            trace_event!(
                debug,
                endpoint = %connection.key().endpoint(),
                reason = "idle_timeout",
                "hms.pool.evicted"
            );
            return;
        }

        let key = connection.key().clone();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        let idle = state.entry(key).or_default();
        self.prune_expired(idle, now);
        if idle.len() < self.max_idle {
            idle.push(IdleConnection {
                connection,
                idle_since: now,
            });
            // The connection is now idle, so it no longer consumes a
            // concurrent-request slot. Drop the permit only after the entry is
            // visible so a waiter can immediately check it out again.
            if let Some(entry) = idle.last_mut() {
                drop(entry.connection.take_permit());
            }
        } else {
            trace_event!(
                debug,
                endpoint = %connection.key().endpoint(),
                reason = "idle_limit",
                "hms.pool.evicted"
            );
        }
    }

    fn expiry_reason(&self, entry: &IdleConnection, now: Instant) -> Option<&'static str> {
        if self
            .idle_timeout
            .is_some_and(|timeout| expired(entry.idle_since, timeout, now))
        {
            return Some("idle_timeout");
        }
        if self
            .max_lifetime
            .is_some_and(|lifetime| expired(entry.connection.created_at(), lifetime, now))
        {
            return Some("max_lifetime");
        }
        None
    }

    fn prune_expired(&self, idle: &mut Vec<IdleConnection>, now: Instant) {
        idle.retain(|entry| {
            let Some(reason) = self.expiry_reason(entry, now) else {
                return true;
            };
            #[cfg(not(feature = "tracing"))]
            let _ = reason;
            trace_event!(
                debug,
                endpoint = %entry.connection.key().endpoint(),
                reason = reason,
                "hms.pool.evicted"
            );
            false
        });
    }
}

/// Returns whether `since + ttl` has been reached at `now`.
///
/// An unrepresentable deadline is treated as never expiring.
fn expired(since: Instant, ttl: Duration, now: Instant) -> bool {
    since
        .checked_add(ttl)
        .is_some_and(|deadline| now >= deadline)
}

#[cfg(test)]
mod tests {

    use tokio::net::TcpListener;

    use super::*;
    use crate::client::connector::{Connector, NoAuthConnector};
    use crate::client::{Clock, TestClock};
    use crate::transport::TransportConfig;

    async fn connected(endpoint: &Endpoint, created_at: Instant) -> Connection {
        let connector = NoAuthConnector::new(TransportConfig::default());
        let kind = connector.connect(endpoint).await.expect("connect");
        Connection::new(
            PoolKey::new(
                endpoint.clone(),
                ConnectionIdentity::new(Arc::from("noauth"), None),
            ),
            kind,
            created_at,
        )
    }

    fn test_clock() -> Arc<TestClock> {
        Arc::new(TestClock::new())
    }

    #[tokio::test]
    async fn identities_and_endpoints_never_share_idle_connections() {
        // Both endpoints accept connections for the duration of the test.
        let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let second = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let first = Endpoint::new("127.0.0.1", first.local_addr().unwrap().port()).unwrap();
        let second = Endpoint::new("127.0.0.1", second.local_addr().unwrap().port()).unwrap();

        let clock = test_clock();
        let pool = Pool::new(4, None, None, clock.clone());
        let identity = ConnectionIdentity::new(Arc::from("noauth"), None);
        let other_identity = ConnectionIdentity::new(Arc::from("other-auth"), None);
        let alice = PoolKey::new(first.clone(), identity.clone());
        let bob = PoolKey::new(first.clone(), other_identity);
        let elsewhere = PoolKey::new(second, identity);

        pool.put(connected(&first, clock.now()).await);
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

        let clock = test_clock();
        let pool = Pool::new(1, None, None, clock.clone());
        pool.put(connected(&endpoint, clock.now()).await);
        pool.put(connected(&endpoint, clock.now()).await);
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

        let clock = test_clock();
        let pool = Pool::new(0, None, None, clock.clone());
        pool.put(connected(&endpoint, clock.now()).await);
        assert!(pool.take(&key).is_none());
    }

    #[tokio::test]
    async fn idle_timeout_evicts_after_the_ttl() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let key = PoolKey::new(
            endpoint.clone(),
            ConnectionIdentity::new(Arc::from("noauth"), None),
        );
        let clock = test_clock();
        let pool = Pool::new(4, Some(Duration::from_secs(10)), None, clock.clone());

        pool.put(connected(&endpoint, clock.now()).await);
        clock.advance(Duration::from_secs(10));
        assert!(
            pool.take(&key).is_none(),
            "an expired idle connection must be dropped"
        );
    }

    #[tokio::test]
    async fn idle_timeout_keeps_a_connection_within_the_ttl() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let key = PoolKey::new(
            endpoint.clone(),
            ConnectionIdentity::new(Arc::from("noauth"), None),
        );
        let clock = test_clock();
        let pool = Pool::new(4, Some(Duration::from_secs(10)), None, clock.clone());

        pool.put(connected(&endpoint, clock.now()).await);
        clock.advance(Duration::from_secs(9));
        assert!(pool.take(&key).is_some());
    }

    #[tokio::test]
    async fn max_lifetime_retires_a_connection_after_its_current_request() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let key = PoolKey::new(
            endpoint.clone(),
            ConnectionIdentity::new(Arc::from("noauth"), None),
        );
        let clock = test_clock();
        let pool = Pool::new(4, None, Some(Duration::from_secs(10)), clock.clone());

        let connection = connected(&endpoint, clock.now()).await;
        clock.advance(Duration::from_secs(10));
        pool.put(connection);
        assert!(
            pool.take(&key).is_none(),
            "a connection that reached its maximum age must not be pooled"
        );
    }

    #[tokio::test]
    async fn max_lifetime_keeps_a_young_connection_reusable() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let key = PoolKey::new(
            endpoint.clone(),
            ConnectionIdentity::new(Arc::from("noauth"), None),
        );
        let clock = test_clock();
        let pool = Pool::new(4, None, Some(Duration::from_secs(10)), clock.clone());

        let connection = connected(&endpoint, clock.now()).await;
        clock.advance(Duration::from_secs(9));
        pool.put(connection);
        assert!(pool.take(&key).is_some());
    }

    #[tokio::test]
    async fn zero_idle_timeout_drops_immediately() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let clock = test_clock();
        let pool = Pool::new(4, Some(Duration::ZERO), None, clock.clone());

        pool.put(connected(&endpoint, clock.now()).await);
        assert!(pool.state.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn expired_entries_behind_a_live_connection_are_pruned_on_take() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let key = PoolKey::new(
            endpoint.clone(),
            ConnectionIdentity::new(Arc::from("noauth"), None),
        );
        let clock = test_clock();
        let pool = Pool::new(4, Some(Duration::from_secs(10)), None, clock.clone());

        pool.put(connected(&endpoint, clock.now()).await);
        clock.advance(Duration::from_secs(5));
        pool.put(connected(&endpoint, clock.now()).await);
        for _ in 0..5 {
            clock.advance(Duration::from_secs(1));
            pool.put(pool.take(&key).unwrap());
        }

        assert_eq!(pool.state.lock().unwrap().get(&key).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn expired_entries_are_pruned_when_putting_a_live_connection() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = Endpoint::new("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let key = PoolKey::new(
            endpoint.clone(),
            ConnectionIdentity::new(Arc::from("noauth"), None),
        );
        let clock = test_clock();
        let pool = Pool::new(4, Some(Duration::from_secs(10)), None, clock.clone());

        pool.put(connected(&endpoint, clock.now()).await);
        clock.advance(Duration::from_secs(11));
        pool.put(connected(&endpoint, clock.now()).await);

        assert_eq!(pool.state.lock().unwrap().get(&key).unwrap().len(), 1);
    }
}
