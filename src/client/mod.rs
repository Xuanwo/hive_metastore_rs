//! Client execution core: endpoints, pooling, failover and retry safety.
//!
//! A [`Client`] is a long-lived handle. It owns:
//!
//! - an ordered set of HMS endpoints for failover,
//! - one connector that establishes the same authentication policy for every
//!   endpoint,
//! - an idle-connection pool keyed by endpoint and authentication identity,
//! - the deadlines and RPC retry policy described below.
//!
//! # Request lifecycle
//!
//! One request exclusively owns one connection. The connection is marked dirty
//! before the first possible write and is returned to the pool only after the
//! complete matching reply has been consumed. Dropping the request future,
//! timing out, or observing any I/O or protocol failure discards the
//! connection instead of returning a possibly desynchronized stream to the
//! pool.
//!
//! # Connection lifecycle
//!
//! Pooled connections are retired by age. [`ClientBuilder::idle_timeout`]
//! evicts a connection that has been idle too long, and
//! [`ClientBuilder::max_lifetime`] retires a connection after the request that
//! is in flight when the limit is reached. Before an idle connection is handed
//! to a new request, the client performs a non-blocking check for a
//! peer-initiated close; a dead socket is discarded and a fresh connection is
//! dialed before the request is encoded. [`ClientBuilder::max_connections_per_endpoint`]
//! bounds concurrent requests and connection setup per endpoint.
//!
//! # Retry safety
//!
//! Retryability is decided from RPC semantics, the stage at which the failure
//! happened and the remaining request deadline:
//!
//! - Connection setup failures happen before a business request is written and
//!   may fail over even for mutating RPCs.
//! - A read-only RPC may fail over after any failure before a complete reply.
//! - A mutating RPC never retries once request bytes may have reached the
//!   server. Such a failure is returned as [`UncertainOutcome`].
//!
//! # Catalog routing
//!
//! The typed RPCs live on [`Client`] and on [`CatalogClient`]. `Client`
//! addresses the server's configured default catalog, or the catalog embedded
//! in the object it is given. `Client::catalog("spark")?` returns an owned
//! handle whose RPCs always name that catalog and reject a request that
//! disagrees with it; an unusable catalog name fails when the handle is built.
//!
//! # Deadlines
//!
//! `connect_timeout` bounds TCP/TLS/authentication setup for one attempt.
//! `attempt_timeout` bounds one attempt's write and reply. `request_timeout`
//! bounds the whole logical call across failover attempts. A failed read-only
//! attempt may use another endpoint only while the overall deadline remains.

mod catalog_client;
mod connection;
mod connector;
mod endpoint;
mod limits;
mod options;
mod pool;
pub(crate) mod rpc;
mod set_ugi;

#[cfg(test)]
mod tests;

pub use catalog_client::CatalogClient;
pub use endpoint::Endpoint;
pub use limits::WireLimits;
pub use options::DropDatabaseOptions;

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;

use crate::error::{
    ConfigError, Error, TimeoutError, TimeoutStage, TransportError, TransportStage,
    UncertainOutcome, Unsupported,
};
use crate::observe::trace_event;
use crate::sasl::SaslConfig;
#[cfg(feature = "tls")]
use crate::transport::TlsConfig;
use crate::transport::{AuthMode, Framing, TransportConfig};
use crate::wire::{MessageType, Reply, ThriftResult, ThriftValue, WireConfig, encode_message};

use connection::{Connection, map_encode_error};
use connector::{Connector, NoAuthConnector, SaslConnector};
use pool::{ConnectionIdentity, Pool, PoolKey};

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_MAX_IDLE_PER_ENDPOINT: usize = 8;

/// The clock used for request deadlines.
trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

#[cfg(test)]
struct TestClock {
    now: std::sync::Mutex<Instant>,
}

#[cfg(test)]
impl TestClock {
    fn new() -> Self {
        Self {
            now: std::sync::Mutex::new(Instant::now()),
        }
    }

    fn advance(&self, duration: Duration) {
        let mut now = self.now.lock().unwrap_or_else(|err| err.into_inner());
        *now += duration;
    }
}

#[cfg(test)]
impl Clock for TestClock {
    fn now(&self) -> Instant {
        *self.now.lock().unwrap_or_else(|err| err.into_inner())
    }
}

/// The user and group identity for non-secure `set_ugi` initialization.
///
/// Hive receives this identity once per new connection, before the connection
/// is pooled. Groups are stored sorted and deduplicated, so the pool key does
/// not depend on the order in which callers supplied them.
///
/// With the `serde` feature, the JSON representation is `{"user": "...",
/// "groups": ["..."]}`. Deserialization goes through [`Ugi::new`], so an
/// application cannot reintroduce unsorted or duplicate groups.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(
    feature = "serde",
    derive(::serde::Serialize, ::serde::Deserialize),
    serde(from = "UgiRepr")
)]
pub struct Ugi {
    user: String,
    groups: Vec<String>,
}

impl Ugi {
    /// Creates a user/group identity.
    ///
    /// Groups are sorted and deduplicated, so the result does not depend on
    /// the order in which they were supplied.
    ///
    /// ```
    /// use hive_metastore::Ugi;
    ///
    /// let ugi = Ugi::new("alice", ["staff", "analytics", "staff"]);
    /// assert_eq!(ugi.user(), "alice");
    /// assert_eq!(ugi.groups(), ["analytics", "staff"]);
    /// ```
    pub fn new(
        user: impl Into<String>,
        groups: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let mut groups: Vec<String> = groups.into_iter().map(Into::into).collect();
        groups.sort();
        groups.dedup();
        Self {
            user: user.into(),
            groups,
        }
    }

    /// Returns the user name sent to `set_ugi`.
    pub fn user(&self) -> &str {
        &self.user
    }

    /// Returns the sorted, deduplicated group names sent to `set_ugi`.
    pub fn groups(&self) -> &[String] {
        &self.groups
    }
}

/// Serde transport for [`Ugi`] that normalizes through [`Ugi::new`].
#[cfg(feature = "serde")]
#[derive(::serde::Deserialize)]
#[serde(rename = "Ugi")]
struct UgiRepr {
    user: String,
    #[serde(default)]
    groups: Vec<String>,
}

#[cfg(feature = "serde")]
impl From<UgiRepr> for Ugi {
    fn from(value: UgiRepr) -> Self {
        Self::new(value.user, value.groups)
    }
}

/// A decoded RPC reply for one result type.
type RoutedReply<Res> = Reply<<Res as ThriftResult>::Success, <Res as ThriftResult>::Declared>;

/// A decoded reply with the catalog capability observed on the serving
/// connection, when the classification probe could run.
type ClassifiedReply<Res> = (RoutedReply<Res>, Option<bool>);

/// Whether an RPC may be retried after request bytes may have reached a peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RpcSemantics {
    /// The RPC only reads server state, so a retry cannot change that state.
    ReadOnly,
    /// The RPC may mutate server state, including lock operations.
    Mutating,
}

/// One endpoint entry supplied to [`ClientBuilder`].
///
/// URI entries are parsed when the client is built so that an invalid URI
/// fails in `build` without changing the order in which endpoints were added.
#[derive(Clone, Debug)]
enum EndpointInput {
    Uri(String),
    Endpoint(Endpoint),
}

/// Builds a [`Client`].
#[derive(Clone)]
pub struct ClientBuilder {
    endpoints: Vec<EndpointInput>,
    transport: TransportConfig,
    connect_timeout: Duration,
    attempt_timeout: Duration,
    request_timeout: Duration,
    max_idle_per_endpoint: usize,
    idle_timeout: Option<Duration>,
    max_lifetime: Option<Duration>,
    max_connections_per_endpoint: Option<usize>,
    ugi: Option<Ugi>,
    sasl: Option<SaslConfig>,
    connector: Option<Arc<dyn Connector>>,
    clock: Option<Arc<dyn Clock>>,
    wire_limits: WireLimits,
}

impl Default for ClientBuilder {
    fn default() -> Self {
        Self {
            endpoints: Vec::new(),
            transport: TransportConfig::default(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            max_idle_per_endpoint: DEFAULT_MAX_IDLE_PER_ENDPOINT,
            idle_timeout: None,
            max_lifetime: None,
            max_connections_per_endpoint: None,
            ugi: None,
            sasl: None,
            connector: None,
            clock: None,
            wire_limits: WireLimits::default(),
        }
    }
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("endpoints", &self.endpoints)
            .field("transport", &self.transport)
            .field("connect_timeout", &self.connect_timeout)
            .field("attempt_timeout", &self.attempt_timeout)
            .field("request_timeout", &self.request_timeout)
            .field("max_idle_per_endpoint", &self.max_idle_per_endpoint)
            .field("idle_timeout", &self.idle_timeout)
            .field("max_lifetime", &self.max_lifetime)
            .field(
                "max_connections_per_endpoint",
                &self.max_connections_per_endpoint,
            )
            .field("ugi", &self.ugi)
            .field("sasl", &self.sasl)
            .field("wire_limits", &self.wire_limits)
            .finish_non_exhaustive()
    }
}

impl ClientBuilder {
    /// Creates a builder with no endpoints.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends one URI or comma-separated URI list.
    ///
    /// Each entry is a `thrift://host:port` URI, or a comma-separated list of
    /// them for compatibility with `hive.metastore.uris`. Endpoints are tried
    /// in the order they were added. Duplicate endpoints are removed at build
    /// time while keeping the first occurrence.
    ///
    /// ```
    /// use hive_metastore::Client;
    ///
    /// # fn example() -> Result<(), hive_metastore::Error> {
    /// let client = Client::builder()
    ///     .uri("thrift://hms-a:9083,thrift://hms-b:9083")
    ///     .build()?;
    /// assert_eq!(client.endpoints().len(), 2);
    /// # Ok(())
    /// # }
    /// ```
    pub fn uri(mut self, uri: impl Into<String>) -> Self {
        self.endpoints.push(EndpointInput::Uri(uri.into()));
        self
    }

    /// Appends many URIs.
    ///
    /// Each item may itself be a comma-separated URI list. Items are appended
    /// in iteration order, and a URI that appears more than once keeps its
    /// first position.
    ///
    /// ```
    /// use hive_metastore::Client;
    ///
    /// # fn example() -> Result<(), hive_metastore::Error> {
    /// let client = Client::builder()
    ///     .uris(["thrift://hms-a:9083", "thrift://hms-b:9083"])
    ///     .build()?;
    /// assert_eq!(client.endpoints().len(), 2);
    /// # Ok(())
    /// # }
    /// ```
    pub fn uris(mut self, uris: impl IntoIterator<Item = impl Into<String>>) -> Self {
        for uri in uris {
            self.endpoints.push(EndpointInput::Uri(uri.into()));
        }
        self
    }

    /// Appends one parsed endpoint.
    ///
    /// Use this when the endpoint was already validated with [`Endpoint::new`]
    /// or parsed from a URI, instead of formatting it back into a string.
    pub fn endpoint(mut self, endpoint: Endpoint) -> Self {
        self.endpoints.push(EndpointInput::Endpoint(endpoint));
        self
    }

    /// Appends many parsed endpoints.
    pub fn endpoints(mut self, endpoints: impl IntoIterator<Item = Endpoint>) -> Self {
        for endpoint in endpoints {
            self.endpoints.push(EndpointInput::Endpoint(endpoint));
        }
        self
    }

    /// Replaces the transport configuration.
    ///
    /// This replaces the whole transport configuration, including any framing,
    /// maximum frame size, or TLS set by [`ClientBuilder::framing`],
    /// [`ClientBuilder::max_frame_size`], or `ClientBuilder::tls` before this
    /// call. Settings applied after this call override only the corresponding
    /// field. The SASL configuration is independent and is not affected.
    ///
    /// This does not select the authentication mode: [`ClientBuilder::sasl`]
    /// is the single source of SASL mode for a client. A transport that still
    /// selects [`AuthMode::Sasl`] is accepted together with a SASL
    /// configuration, and `build` rejects it when the configuration is
    /// missing.
    ///
    /// All transport settings are validated together in
    /// [`ClientBuilder::build`].
    pub fn transport(mut self, transport: TransportConfig) -> Self {
        self.transport = transport;
        self
    }

    /// Selects the transport framing without building a `TransportConfig`.
    ///
    /// This overrides only the framing of the transport currently held by the
    /// builder. A later [`ClientBuilder::transport`] call replaces the whole
    /// transport, while a later call to this method overrides just the
    /// framing. Framing is validated together with authentication in
    /// [`ClientBuilder::build`], where SASL with the framed transport is
    /// rejected.
    ///
    /// ```
    /// use hive_metastore::Client;
    /// use hive_metastore::transport::Framing;
    ///
    /// # fn example() -> Result<(), hive_metastore::Error> {
    /// let client = Client::builder()
    ///     .uri("thrift://127.0.0.1:9083")
    ///     .framing(Framing::Framed)
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    pub fn framing(mut self, framing: Framing) -> Self {
        self.transport = self.transport.with_framing(framing);
        self
    }

    /// Sets the maximum accepted frame size for the framed transport without
    /// building a `TransportConfig`.
    ///
    /// The default is the largest frame the signed four-byte prefix can
    /// describe. Values above `i32::MAX` are clamped to the wire limit, while
    /// smaller values stay effective. This overrides only the frame-size limit
    /// of the transport currently held by the builder, and a later
    /// [`ClientBuilder::transport`] call replaces the whole transport. Zero is
    /// rejected by [`ClientBuilder::build`].
    pub fn max_frame_size(mut self, max_frame_size: usize) -> Self {
        self.transport = self.transport.with_max_frame_size(max_frame_size);
        self
    }

    /// Enables TLS without building a `TransportConfig`.
    ///
    /// This overrides only the TLS configuration of the transport currently
    /// held by the builder, and a later [`ClientBuilder::transport`] call
    /// replaces the whole transport. [`ClientBuilder::build`] validates the
    /// roots and, when a crypto provider is already determined, the client
    /// certificate and key before dialing.
    #[cfg(feature = "tls")]
    #[cfg_attr(docsrs, doc(cfg(feature = "tls")))]
    pub fn tls(mut self, tls: TlsConfig) -> Self {
        self.transport = self.transport.with_tls(tls);
        self
    }

    /// Sets the deadline for TCP, TLS and authentication setup of one attempt.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Sets the deadline for one attempt's request write and reply read.
    pub fn attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = timeout;
        self
    }

    /// Sets the overall deadline for one logical RPC including failover.
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets how many clean connections may stay idle per endpoint and identity.
    ///
    /// Zero disables idle pooling; every request then opens a fresh connection.
    pub fn max_idle_connections_per_endpoint(mut self, max_idle: usize) -> Self {
        self.max_idle_per_endpoint = max_idle;
        self
    }

    /// Sets how long a pooled connection may remain unused before it is
    /// discarded instead of being reused.
    ///
    /// `None` disables idle-timeout eviction. A zero duration evicts a
    /// connection as soon as it becomes idle. Expiration uses the same clock
    /// as request deadlines, so tests can advance it without sleeping.
    pub fn idle_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.idle_timeout = timeout;
        self
    }

    /// Sets the maximum age of a connection.
    ///
    /// A connection older than this is retired after the request that is in
    /// flight when it reaches the limit. It is never handed to another
    /// request. `None` disables lifetime eviction.
    pub fn max_lifetime(mut self, lifetime: Option<Duration>) -> Self {
        self.max_lifetime = lifetime;
        self
    }

    /// Bounds how many requests may concurrently use or establish a
    /// connection to one endpoint.
    ///
    /// Idle pooled connections do not hold a slot, so a waiter can check one
    /// out as soon as it is returned. This prevents a burst of concurrent
    /// requests from opening an unbounded number of sockets. The default is
    /// unlimited; zero and values above `tokio::sync::Semaphore::MAX_PERMITS`
    /// are rejected by [`ClientBuilder::build`].
    pub fn max_connections_per_endpoint(mut self, max_connections: usize) -> Self {
        self.max_connections_per_endpoint = Some(max_connections);
        self
    }

    /// Initializes each new non-secure connection with `set_ugi`.
    ///
    /// This is rejected when [`ClientBuilder::sasl`] configures an
    /// authenticated connection: the authenticated identity must not be mixed
    /// with a non-secure user/group identity.
    pub fn ugi(
        mut self,
        user: impl Into<String>,
        groups: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.ugi = Some(Ugi::new(user, groups));
        self
    }

    /// Authenticates every connection with SASL.
    ///
    /// This is the single source of the client's authentication mode: it
    /// selects SASL on every connection, so callers do not also have to set
    /// [`crate::transport::AuthMode::Sasl`] on [`ClientBuilder::transport`].
    /// The transport configuration still selects framing and TLS.
    ///
    /// [`ClientBuilder::build`] validates the SASL configuration before
    /// dialing. It rejects SASL with the framed transport, `set_ugi` with SASL,
    /// invalid SASL limits, and a mechanism that requires a confidential
    /// transport when TLS is not configured. Each connection gets a fresh
    /// session from the configured mechanism factory.
    pub fn sasl(mut self, sasl: SaslConfig) -> Self {
        self.sasl = Some(sasl);
        self
    }

    /// Replaces the connection connector.
    ///
    /// This is the integration seam for tests and custom transports. It is not
    /// part of the stable public surface yet.
    #[allow(dead_code)]
    pub(crate) fn connector(mut self, connector: Arc<dyn Connector>) -> Self {
        self.connector = Some(connector);
        self
    }

    /// Replaces the per-message wire resource limits.
    ///
    /// The limits apply to every request the client encodes and every reply it
    /// decodes, including connection setup. [`WireLimits::default`] preserves
    /// the built-in budgets, which are suitable for ordinary HMS payloads.
    ///
    /// ```
    /// use hive_metastore::Client;
    /// use hive_metastore::WireLimits;
    ///
    /// # fn example() -> Result<(), hive_metastore::Error> {
    /// let client = Client::builder()
    ///     .uri("thrift://127.0.0.1:9083")
    ///     .wire_limits(WireLimits::default().with_max_message_bytes(128 * 1024 * 1024))
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    pub fn wire_limits(mut self, wire_limits: WireLimits) -> Self {
        self.wire_limits = wire_limits;
        self
    }

    /// Replaces the deadline clock. Test-only.
    #[cfg(test)]
    fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Validates the configuration and creates the client.
    ///
    /// Every statically knowable configuration problem is reported here,
    /// before any connection is attempted: invalid endpoints, deadlines,
    /// framing, TLS, `set_ugi`, SASL, and SASL/TLS combinations. In particular,
    /// [`ClientBuilder::sasl`] selects the authentication mode, so a transport
    /// configured with [`AuthMode::Sasl`] without a SASL configuration is
    /// rejected here instead of failing on the first RPC. Direct users of
    /// [`crate::transport::Transport`] and [`crate::sasl::SaslTransport`] keep
    /// the same guards in those constructors.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use hive_metastore::Client;
    ///
    /// let error = Client::builder()
    ///     .uri("thrift://127.0.0.1:9083")
    ///     .connect_timeout(Duration::ZERO)
    ///     .build()
    ///     .unwrap_err();
    /// assert!(error.is_config());
    /// ```
    pub fn build(self) -> Result<Client, Error> {
        let Self {
            endpoints: endpoint_inputs,
            transport,
            connect_timeout,
            attempt_timeout,
            request_timeout,
            max_idle_per_endpoint,
            idle_timeout,
            max_lifetime,
            max_connections_per_endpoint,
            ugi,
            sasl,
            connector,
            clock,
            wire_limits,
        } = self;

        let endpoints = resolve_endpoints(endpoint_inputs)?;
        validate_timeout("connect_timeout", connect_timeout)?;
        validate_timeout("attempt_timeout", attempt_timeout)?;
        validate_timeout("request_timeout", request_timeout)?;
        if let Some(limit) = max_connections_per_endpoint {
            if limit == 0 {
                return Err(Error::from(ConfigError::ZeroMaxConnectionsPerEndpoint));
            }
            if limit > Semaphore::MAX_PERMITS {
                return Err(Error::from(
                    ConfigError::MaxConnectionsPerEndpointTooLarge {
                        max: Semaphore::MAX_PERMITS,
                    },
                ));
            }
        }

        if let Some(ugi) = &ugi {
            if ugi.user.is_empty() {
                return Err(Error::from(ConfigError::InvalidUgi {
                    reason: "the user name is empty".to_owned(),
                }));
            }
        }

        let connector = match connector {
            // The internal connector takes precedence; it is not reachable
            // through the public builder together with `sasl`.
            Some(connector) => connector,
            None => build_builtin_connector(transport, sasl)?,
        };
        if ugi.is_some() && connector.auth_mode() != AuthMode::NoAuth {
            return Err(Error::from(ConfigError::UgiWithSasl));
        }

        let identity = ConnectionIdentity::new(connector.identity(), ugi.clone());
        let clock = clock.unwrap_or_else(|| Arc::new(SystemClock));
        Ok(Client {
            inner: Arc::new(ClientInner {
                endpoints: endpoints.into(),
                connector,
                identity,
                ugi,
                pool: Pool::new(
                    max_idle_per_endpoint,
                    idle_timeout,
                    max_lifetime,
                    clock.clone(),
                ),
                max_connections_per_endpoint,
                connection_semaphores: Mutex::new(HashMap::new()),
                clock,
                connect_timeout,
                attempt_timeout,
                request_timeout,
                wire_config: wire_limits.into_wire_config(),
            }),
        })
    }
}

/// Builds the connector selected by the public configuration.
///
/// `sasl` is the single source of SASL mode: a configured SASL mechanism turns
/// it on, and a transport that selects it without a configuration is rejected
/// here rather than on the first RPC.
fn build_builtin_connector(
    transport: TransportConfig,
    sasl: Option<SaslConfig>,
) -> Result<Arc<dyn Connector>, Error> {
    transport.validate()?;
    match sasl {
        Some(sasl) => {
            crate::sasl::validate_transport_policy(&transport, &sasl)?;
            Ok(Arc::new(SaslConnector::new(
                transport.with_auth(AuthMode::Sasl),
                sasl,
            )))
        }
        None => {
            if transport.auth() == AuthMode::Sasl {
                return Err(Error::from(ConfigError::SaslHandshakeRequired));
            }
            Ok(Arc::new(NoAuthConnector::new(transport)))
        }
    }
}

/// Resolves the endpoint inputs in the order they were supplied.
///
/// Invalid URIs fail the build, and a duplicate endpoint keeps the position of
/// its first occurrence.
fn resolve_endpoints(inputs: Vec<EndpointInput>) -> Result<Vec<Endpoint>, Error> {
    let mut endpoints: Vec<Endpoint> = Vec::new();
    for input in inputs {
        match input {
            EndpointInput::Uri(value) => {
                if value.trim().is_empty() {
                    return Err(Error::from(ConfigError::InvalidEndpoint {
                        uri: value,
                        reason: "empty endpoint in the URI list".to_owned(),
                    }));
                }
                for endpoint in Endpoint::parse_list(&value)? {
                    if !endpoints.contains(&endpoint) {
                        endpoints.push(endpoint);
                    }
                }
            }
            EndpointInput::Endpoint(endpoint) => {
                if !endpoints.contains(&endpoint) {
                    endpoints.push(endpoint);
                }
            }
        }
    }
    if endpoints.is_empty() {
        return Err(Error::from(ConfigError::NoEndpoints));
    }
    Ok(endpoints)
}

/// A long-lived HMS client handle.
///
/// Cloning a client shares the same endpoints, connector and connection pool.
///
/// ```no_run
/// use hive_metastore::Client;
///
/// # async fn example() -> Result<(), hive_metastore::Error> {
/// let client = Client::builder()
///     .uri("thrift://127.0.0.1:9083")
///     .build()?;
/// let databases = client.get_all_databases().await?;
/// println!("{databases:?}");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Client {
    inner: Arc<ClientInner>,
}

struct ClientInner {
    endpoints: Arc<[Endpoint]>,
    connector: Arc<dyn Connector>,
    identity: ConnectionIdentity,
    ugi: Option<Ugi>,
    pool: Pool,
    max_connections_per_endpoint: Option<usize>,
    connection_semaphores: Mutex<HashMap<Endpoint, Arc<Semaphore>>>,
    clock: Arc<dyn Clock>,
    connect_timeout: Duration,
    attempt_timeout: Duration,
    request_timeout: Duration,
    wire_config: WireConfig,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("endpoints", &self.inner.endpoints)
            .field("identity", &self.inner.identity)
            .finish_non_exhaustive()
    }
}

impl ClientInner {
    fn now(&self) -> Instant {
        self.clock.now()
    }

    /// Returns the shared concurrent-request semaphore for `endpoint`.
    fn connection_semaphore(&self, endpoint: &Endpoint) -> Option<Arc<Semaphore>> {
        let limit = self.max_connections_per_endpoint?;
        let mut semaphores = self
            .connection_semaphores
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        Some(
            semaphores
                .entry(endpoint.clone())
                .or_insert_with(|| Arc::new(Semaphore::new(limit)))
                .clone(),
        )
    }
}

impl Client {
    /// Returns a client builder.
    pub fn builder() -> ClientBuilder {
        ClientBuilder::new()
    }

    /// Returns the configured endpoints in failover order.
    pub fn endpoints(&self) -> &[Endpoint] {
        &self.inner.endpoints
    }

    /// Executes an RPC under an explicit catalog route.
    ///
    /// `CatalogRoute::Default` sends the request exactly as before, without a
    /// catalog name. `CatalogRoute::Explicit` requires catalog support on the
    /// connection that actually serves each attempt.
    pub(crate) async fn execute_routed<Args, Res>(
        &self,
        route: crate::client::rpc::catalog::CatalogRoute<'_>,
        feature: &'static str,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
    ) -> Result<Reply<Res::Success, Res::Declared>, Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        match route {
            crate::client::rpc::catalog::CatalogRoute::Default => {
                self.execute::<Args, Res>(method, args, semantics).await
            }
            crate::client::rpc::catalog::CatalogRoute::Explicit(catalog) => {
                self.execute_in_catalog::<Args, Res>(catalog, feature, method, args, semantics)
                    .await
            }
        }
    }

    /// Executes an RPC that requires Hive 3.1.3+ catalog support.
    pub(crate) async fn execute_requiring_catalog<Args, Res>(
        &self,
        feature: &'static str,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
    ) -> Result<Reply<Res::Success, Res::Declared>, Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        self.execute_impl::<Args, Res>(
            method,
            args,
            semantics,
            Some(CatalogRequirement {
                feature,
                probe: false,
            }),
            None,
        )
        .await
    }

    /// Executes `get_catalogs`, which is itself the capability probe.
    pub(crate) async fn execute_catalog_listing<Args, Res>(
        &self,
        feature: &'static str,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
    ) -> Result<Reply<Res::Success, Res::Declared>, Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        self.execute_impl::<Args, Res>(
            method,
            args,
            semantics,
            Some(CatalogRequirement {
                feature,
                probe: true,
            }),
            None,
        )
        .await
    }

    async fn execute_in_catalog<Args, Res>(
        &self,
        catalog: &str,
        feature: &'static str,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
    ) -> Result<Reply<Res::Success, Res::Declared>, Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        crate::client::rpc::catalog::validate_catalog_name(catalog)?;
        self.execute_impl::<Args, Res>(
            method,
            args,
            semantics,
            Some(CatalogRequirement {
                feature,
                probe: false,
            }),
            None,
        )
        .await
    }

    /// Executes a routed RPC and classifies its ambiguous declared exception
    /// from the serving connection's catalog capability.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_routed_with_classification<Args, Res>(
        &self,
        route: crate::client::rpc::catalog::CatalogRoute<'_>,
        feature: &'static str,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
        classify_declared: fn(&Res::Declared) -> bool,
    ) -> Result<(Reply<Res::Success, Res::Declared>, Option<bool>), Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        let catalog_requirement = match route {
            crate::client::rpc::catalog::CatalogRoute::Default => None,
            crate::client::rpc::catalog::CatalogRoute::Explicit(catalog) => {
                crate::client::rpc::catalog::validate_catalog_name(catalog)?;
                Some(CatalogRequirement {
                    feature,
                    probe: false,
                })
            }
        };
        self.execute_impl_with_evidence::<Args, Res>(
            method,
            args,
            semantics,
            catalog_requirement,
            None,
            Some(classify_declared),
        )
        .await
    }

    /// Executes an RPC under an explicit catalog route and a Hive 4
    /// engine/snapshot precondition.
    ///
    /// Both capabilities are checked on the connection that serves the
    /// business request.
    pub(crate) async fn execute_routed_hive4_stats<Args, Res>(
        &self,
        route: crate::client::rpc::catalog::CatalogRoute<'_>,
        feature: &'static str,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
    ) -> Result<Reply<Res::Success, Res::Declared>, Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        let catalog_requirement = match route {
            crate::client::rpc::catalog::CatalogRoute::Default => None,
            crate::client::rpc::catalog::CatalogRoute::Explicit(catalog) => {
                crate::client::rpc::catalog::validate_catalog_name(catalog)?;
                Some(CatalogRequirement {
                    feature,
                    probe: false,
                })
            }
        };
        self.execute_impl::<Args, Res>(
            method,
            args,
            semantics,
            catalog_requirement,
            Some(Hive4StatsRequirement { feature }),
        )
        .await
    }

    /// Executes one RPC with the configured retry policy.
    ///
    /// This is the execution core used by the typed HMS methods. `semantics`
    /// decides whether a failure after request bytes may have been written can
    /// be retried.
    pub(crate) async fn execute<Args, Res>(
        &self,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
    ) -> Result<Reply<Res::Success, Res::Declared>, Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        self.execute_impl::<Args, Res>(method, args, semantics, None, None)
            .await
    }

    async fn execute_impl<Args, Res>(
        &self,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
        catalog_requirement: Option<CatalogRequirement>,
        hive4_stats: Option<Hive4StatsRequirement>,
    ) -> Result<Reply<Res::Success, Res::Declared>, Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        self.execute_impl_with_evidence::<Args, Res>(
            method,
            args,
            semantics,
            catalog_requirement,
            hive4_stats,
            None,
        )
        .await
        .map(|(reply, _)| reply)
    }

    /// Executes one RPC and returns the catalog capability observed on the
    /// connection that served the successful reply.
    ///
    /// The evidence is used to classify declared exceptions whose field id
    /// changed between Hive versions. It is captured before the connection is
    /// returned to the pool, on the exact connection that answered, and without
    /// sending the business request again.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(
            name = "hms.rpc",
            level = "debug",
            skip(self, args, catalog_requirement, hive4_stats, classify_declared)
        )
    )]
    async fn execute_impl_with_evidence<Args, Res>(
        &self,
        method: &str,
        args: &Args,
        semantics: RpcSemantics,
        catalog_requirement: Option<CatalogRequirement>,
        hive4_stats: Option<Hive4StatsRequirement>,
        classify_declared: Option<fn(&Res::Declared) -> bool>,
    ) -> Result<ClassifiedReply<Res>, Error>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        let overall_deadline = deadline_from(self.inner.now(), self.inner.request_timeout);
        let mut last_error = None;
        // The previous failure is reported only once the loop actually reaches
        // another endpoint. A last-endpoint failure or an expired deadline is
        // not a failover.
        #[cfg(feature = "tracing")]
        let mut previous_failure: Option<(&Endpoint, &'static str)> = None;

        for endpoint in self.inner.endpoints.iter() {
            if deadline_expired(overall_deadline, self.inner.now()) {
                break;
            }
            #[cfg(feature = "tracing")]
            if let Some((failed_endpoint, category)) = previous_failure.take() {
                trace_event!(
                    warn,
                    method = method,
                    from = %failed_endpoint,
                    to = %endpoint,
                    category = category,
                    "hms.endpoint.failover"
                );
            }

            match self
                .attempt::<Args, Res>(
                    endpoint,
                    overall_deadline,
                    method,
                    args,
                    catalog_requirement,
                    hive4_stats,
                    classify_declared,
                )
                .await
            {
                Ok((reply, evidence)) => return Ok((reply, evidence)),
                Err(failure) => {
                    // A complete, identity-matched UNKNOWN_METHOD reply is a
                    // definitive protocol result, not an uncertain transport
                    // failure. Preserve it for capability detection.
                    if failure.definitive {
                        return Err(failure.error);
                    }
                    #[cfg(feature = "tracing")]
                    let category = crate::observe::error_category(&failure.error);
                    if semantics == RpcSemantics::Mutating && failure.may_have_sent {
                        trace_event!(
                            warn,
                            method = method,
                            endpoint = %endpoint,
                            category = "uncertain_outcome",
                            cause = category,
                            "hms.rpc.uncertain_outcome"
                        );
                        return Err(Error::from(UncertainOutcome::new(method, failure.error)));
                    }
                    #[cfg(feature = "tracing")]
                    {
                        previous_failure = Some((endpoint, category));
                    }
                    last_error = Some(failure.error);
                }
            }
        }

        match last_error {
            Some(error) => Err(error),
            None => Err(Error::from(TimeoutError::new(
                TimeoutStage::Connect,
                "the request deadline expired before any connection attempt",
            ))),
        }
    }

    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(
            name = "hms.attempt",
            level = "debug",
            skip(
                self,
                overall_deadline,
                args,
                catalog_requirement,
                hive4_stats,
                classify_declared
            )
        )
    )]
    #[allow(clippy::too_many_arguments)]
    async fn attempt<Args, Res>(
        &self,
        endpoint: &Endpoint,
        overall_deadline: Option<Instant>,
        method: &str,
        args: &Args,
        catalog_requirement: Option<CatalogRequirement>,
        hive4_stats: Option<Hive4StatsRequirement>,
        classify_declared: Option<fn(&Res::Declared) -> bool>,
    ) -> Result<ClassifiedReply<Res>, AttemptFailure>
    where
        Args: ThriftValue,
        Res: ThriftResult,
    {
        let setup_deadline = earlier_deadline(
            overall_deadline,
            deadline_from(self.inner.now(), self.inner.connect_timeout),
        );
        let mut connection = self
            .acquire(endpoint, setup_deadline)
            .await
            .map_err(AttemptFailure::before_send)?;

        let attempt_deadline = earlier_deadline(
            overall_deadline,
            deadline_from(self.inner.now(), self.inner.attempt_timeout),
        );

        // Setup may have consumed the whole deadline. Do not begin any IO in
        // that case: report an ordinary timeout rather than an uncertain write.
        if deadline_expired(attempt_deadline, self.inner.now()) {
            return Err(AttemptFailure::before_send(Error::from(TimeoutError::new(
                TimeoutStage::Write,
                format!("the deadline expired before sending the request to {endpoint}"),
            ))));
        }

        if let Some(requirement) = catalog_requirement {
            if requirement.probe {
                // This request is `get_catalogs` itself. A connection that
                // already rejected it can be skipped; another endpoint may
                // still be a Hive 3.1.3+ server.
                trace_event!(
                    debug,
                    method = method,
                    endpoint = %endpoint,
                    "hms.catalog.probe"
                );
                if connection.catalog_support() == Some(false) {
                    self.inner.pool.put(connection);
                    return Err(AttemptFailure::before_send(
                        crate::client::rpc::catalog::unsupported_catalog_cached(
                            requirement.feature,
                        ),
                    ));
                }
            } else {
                connection = match self
                    .probe_catalog_support(connection, attempt_deadline, requirement)
                    .await
                {
                    Ok(connection) => connection,
                    Err(failure) => {
                        let CatalogProbeFailure {
                            failure,
                            connection,
                        } = *failure;
                        if let Some(connection) = connection {
                            self.inner.pool.put(connection);
                        }
                        return Err(failure);
                    }
                };
            }
        }

        if let Some(requirement) = hive4_stats {
            connection = match self
                .probe_hive4_stats_support(connection, attempt_deadline, requirement)
                .await
            {
                Ok(connection) => connection,
                Err(failure) => {
                    let Hive4StatsProbeFailure {
                        failure,
                        connection,
                    } = *failure;
                    if let Some(connection) = connection {
                        self.inner.pool.put(connection);
                    }
                    return Err(failure);
                }
            };
        }

        // The capability probe consumes part of the attempt deadline. Do not
        // start the business write if it is already gone.
        if deadline_expired(attempt_deadline, self.inner.now()) {
            return Err(AttemptFailure::before_send(Error::from(TimeoutError::new(
                TimeoutStage::Write,
                format!("the deadline expired before sending the request to {endpoint}"),
            ))));
        }

        let seqid = connection.next_seqid();
        let payload = match encode_message(
            self.inner.wire_config,
            method,
            MessageType::Call,
            seqid,
            args,
        ) {
            Ok(payload) => payload,
            Err(error) => {
                return Err(AttemptFailure::before_send(map_encode_error(error)));
            }
        };

        // Encoding can be expensive for a large request. Re-check the deadline
        // immediately before the first possible business write; an expired
        // budget must not turn into a sent request or an uncertain write.
        if deadline_expired(attempt_deadline, self.inner.now()) {
            return Err(AttemptFailure::before_send(Error::from(TimeoutError::new(
                TimeoutStage::Write,
                format!("the deadline expired while encoding the request to {endpoint}"),
            ))));
        }

        connection.begin_request();
        match within_deadline(attempt_deadline, connection.send(&payload)).await {
            Err(()) => {
                return Err(AttemptFailure {
                    error: Error::from(TimeoutError::new(
                        TimeoutStage::Write,
                        format!("sending the request to {endpoint}"),
                    )),
                    // A send timeout may have written a prefix or the whole
                    // request. Never retry a mutating RPC from this state.
                    may_have_sent: true,
                    definitive: false,
                });
            }
            Ok(Err(error)) => {
                return Err(AttemptFailure {
                    error: error.error,
                    may_have_sent: error.may_have_sent,
                    definitive: false,
                });
            }
            Ok(Ok(())) => {}
        }

        match within_deadline(
            attempt_deadline,
            connection.receive::<Res>(self.inner.wire_config, method, seqid),
        )
        .await
        {
            Err(()) => Err(AttemptFailure {
                error: Error::from(TimeoutError::new(
                    TimeoutStage::ReadReply,
                    format!("waiting for the reply from {endpoint}"),
                )),
                may_have_sent: true,
                definitive: false,
            }),
            Ok(Err(receive)) => {
                if receive.definitive {
                    connection.complete_reply();
                    if let Some(requirement) = catalog_requirement {
                        if requirement.probe {
                            // This endpoint is Hive 2.3 for catalog purposes.
                            // The business request was the probe itself, so no
                            // database/table operation was sent. Another
                            // endpoint may still support catalogs.
                            connection.set_catalog_support(false);
                            self.inner.pool.put(connection);
                            return Err(AttemptFailure::before_send(
                                crate::client::rpc::catalog::unsupported_catalog(
                                    requirement.feature,
                                    &receive.error,
                                ),
                            ));
                        }
                    }
                    // The complete reply was consumed and explicitly rejected
                    // the method; the connection is still reusable.
                    self.inner.pool.put(connection);
                }
                Err(AttemptFailure {
                    error: receive.error,
                    may_have_sent: true,
                    definitive: receive.definitive,
                })
            }
            Ok(Ok(reply)) => {
                if let Some(requirement) = catalog_requirement {
                    if requirement.probe {
                        connection.set_catalog_support(true);
                    }
                }
                let mut evidence = connection.catalog_support();
                let needs_classification = evidence.is_none()
                    && match (&reply, classify_declared) {
                        (Reply::Declared(declared), Some(classify)) => classify(declared),
                        _ => false,
                    };
                // The business reply is fully consumed before any optional
                // classification probe, so the probe uses the next sequence id
                // and a clean connection.
                connection.complete_reply();
                if needs_classification {
                    // Classify the already-answered declared reply on the same
                    // connection, using only the remaining attempt budget. The
                    // business RPC is never sent again.
                    if deadline_expired(attempt_deadline, self.inner.now()) {
                        evidence = None;
                    } else {
                        let (classified, returned) = self
                            .classify_catalog_support(connection, attempt_deadline)
                            .await;
                        evidence = classified;
                        match returned {
                            Some(returned) => connection = returned,
                            None => return Ok((reply, evidence)),
                        }
                    }
                }
                self.inner.pool.put(connection);
                Ok((reply, evidence))
            }
        }
    }

    /// Classifies catalog support after a declared business exception on the
    /// same connection.
    ///
    /// This sends only `get_catalogs`; the completed business request is never
    /// replayed. `None` means the remaining deadline or the connection did
    /// not allow a conclusive probe. A declared `get_catalogs` error still
    /// proves the method exists, so it is positive evidence.
    async fn classify_catalog_support(
        &self,
        mut connection: Connection,
        attempt_deadline: Option<Instant>,
    ) -> (Option<bool>, Option<Connection>) {
        if deadline_expired(attempt_deadline, self.inner.now()) {
            return (None, Some(connection));
        }
        trace_event!(
            debug,
            method = "get_catalogs",
            endpoint = %connection.key().endpoint(),
            "hms.catalog.probe"
        );
        let args = crate::client::rpc::catalog::GetCatalogsArgs {
            unknown_fields: Default::default(),
        };
        let seqid = match within_deadline(
            attempt_deadline,
            connection.send_request(self.inner.wire_config, "get_catalogs", &args),
        )
        .await
        {
            Ok(Ok(seqid)) => seqid,
            Ok(Err(_)) | Err(()) => return (None, None),
        };

        match within_deadline(
            attempt_deadline,
            connection.receive::<crate::client::rpc::catalog::GetCatalogsResult>(
                self.inner.wire_config,
                "get_catalogs",
                seqid,
            ),
        )
        .await
        {
            Ok(Ok(Reply::Success(_))) | Ok(Ok(Reply::Declared(_))) => {
                connection.set_catalog_support(true);
                connection.complete_reply();
                trace_event!(
                    debug,
                    supported = true,
                    endpoint = %connection.key().endpoint(),
                    "hms.catalog.probe_result"
                );
                (Some(true), Some(connection))
            }
            Ok(Err(receive)) if receive.definitive => {
                connection.set_catalog_support(false);
                connection.complete_reply();
                trace_event!(
                    debug,
                    supported = false,
                    endpoint = %connection.key().endpoint(),
                    "hms.catalog.probe_result"
                );
                (Some(false), Some(connection))
            }
            Ok(Err(_)) | Err(()) => {
                trace_event!(debug, supported = ?None::<bool>, "hms.catalog.probe_result");
                (None, None)
            }
        }
    }

    /// Probes catalog support on the exact connection that will serve the
    /// business request.
    ///
    /// The probe is a read-only `get_catalogs` sent before the business
    /// request. Its failure can never make a mutating business request
    /// uncertain because the business request has not been encoded or sent.
    /// Returns the same connection on success, or the connection to recycle
    /// when its probe reply was fully consumed.
    async fn probe_catalog_support(
        &self,
        mut connection: Connection,
        attempt_deadline: Option<Instant>,
        requirement: CatalogRequirement,
    ) -> Result<Connection, Box<CatalogProbeFailure>> {
        match connection.catalog_support() {
            Some(true) => return Ok(connection),
            Some(false) => {
                return Err(Box::new(CatalogProbeFailure {
                    failure: AttemptFailure::before_send(
                        crate::client::rpc::catalog::unsupported_catalog_cached(
                            requirement.feature,
                        ),
                    ),
                    connection: Some(connection),
                }));
            }
            None => {}
        }

        trace_event!(
            debug,
            method = "get_catalogs",
            endpoint = %connection.key().endpoint(),
            "hms.catalog.probe"
        );
        let args = crate::client::rpc::catalog::GetCatalogsArgs {
            unknown_fields: Default::default(),
        };
        let seqid = match within_deadline(
            attempt_deadline,
            connection.send_request(self.inner.wire_config, "get_catalogs", &args),
        )
        .await
        {
            Ok(Ok(seqid)) => seqid,
            // The business request was not sent, so failover is safe even for
            // a mutating RPC. The probe may have reached the server, but only
            // the connection is lost.
            Ok(Err(error)) => {
                return Err(Box::new(CatalogProbeFailure {
                    failure: AttemptFailure::before_send(error.error),
                    connection: None,
                }));
            }
            Err(()) => {
                return Err(Box::new(CatalogProbeFailure {
                    failure: AttemptFailure::before_send(Error::from(TimeoutError::new(
                        TimeoutStage::Write,
                        "sending the get_catalogs capability probe",
                    ))),
                    connection: None,
                }));
            }
        };

        match within_deadline(
            attempt_deadline,
            connection.receive::<crate::client::rpc::catalog::GetCatalogsResult>(
                self.inner.wire_config,
                "get_catalogs",
                seqid,
            ),
        )
        .await
        {
            Err(()) => Err(Box::new(CatalogProbeFailure {
                failure: AttemptFailure::before_send(Error::from(TimeoutError::new(
                    TimeoutStage::ReadReply,
                    "waiting for the get_catalogs capability probe",
                ))),
                connection: None,
            })),
            Ok(Err(receive)) => {
                if receive.definitive {
                    connection.set_catalog_support(false);
                    connection.complete_reply();
                    trace_event!(
                        debug,
                        supported = false,
                        endpoint = %connection.key().endpoint(),
                        "hms.catalog.probe_result"
                    );
                    Err(Box::new(CatalogProbeFailure {
                        failure: AttemptFailure::before_send(
                            crate::client::rpc::catalog::unsupported_catalog(
                                requirement.feature,
                                &receive.error,
                            ),
                        ),
                        connection: Some(connection),
                    }))
                } else {
                    // The connection may be desynchronized after a transport
                    // or protocol failure; do not reuse it.
                    trace_event!(
                        debug,
                        supported = ?None::<bool>,
                        endpoint = %connection.key().endpoint(),
                        "hms.catalog.probe_result"
                    );
                    Err(Box::new(CatalogProbeFailure {
                        failure: AttemptFailure::before_send(receive.error),
                        connection: None,
                    }))
                }
            }
            Ok(Ok(Reply::Success(_))) => {
                connection.set_catalog_support(true);
                connection.complete_reply();
                trace_event!(
                    debug,
                    supported = true,
                    endpoint = %connection.key().endpoint(),
                    "hms.catalog.probe_result"
                );
                Ok(connection)
            }
            Ok(Ok(Reply::Declared(crate::client::rpc::catalog::GetCatalogsError::Meta(
                exception,
            )))) => {
                // The method exists and returned a declared exception, so the
                // server is catalog-capable even though this probe failed.
                connection.set_catalog_support(true);
                connection.complete_reply();
                trace_event!(
                    debug,
                    supported = true,
                    outcome = "declared_error",
                    endpoint = %connection.key().endpoint(),
                    "hms.catalog.probe_result"
                );
                Err(Box::new(CatalogProbeFailure {
                    failure: AttemptFailure::before_send(crate::client::rpc::server_error(
                        exception,
                    )),
                    connection: Some(connection),
                }))
            }
        }
    }

    async fn probe_hive4_stats_support(
        &self,
        mut connection: Connection,
        attempt_deadline: Option<Instant>,
        requirement: Hive4StatsRequirement,
    ) -> Result<Connection, Box<Hive4StatsProbeFailure>> {
        match connection.hive4_stats_support() {
            Some(true) => return Ok(connection),
            Some(false) => {
                return Err(Box::new(Hive4StatsProbeFailure {
                    failure: AttemptFailure::before_send(unsupported_hive4_stats_cached(
                        requirement.feature,
                    )),
                    connection: Some(connection),
                }));
            }
            None => {}
        }

        trace_event!(
            debug,
            method = "get_database_req",
            endpoint = %connection.key().endpoint(),
            "hms.hive4_stats.probe"
        );
        let args = crate::client::rpc::GetDatabaseProbeArgs {
            req: crate::client::rpc::GetDatabaseProbeRequest {
                name: "__hive_metastore_rs_hive4_stats_probe__".to_owned(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        let seqid = match within_deadline(
            attempt_deadline,
            connection.send_request(self.inner.wire_config, "get_database_req", &args),
        )
        .await
        {
            Err(()) => {
                return Err(Box::new(Hive4StatsProbeFailure {
                    failure: AttemptFailure::before_send(Error::from(TimeoutError::new(
                        TimeoutStage::Write,
                        "sending the Hive 4 statistics capability probe",
                    ))),
                    connection: None,
                }));
            }
            Ok(Err(error)) => {
                return Err(Box::new(Hive4StatsProbeFailure {
                    failure: AttemptFailure::before_send(error.error),
                    connection: None,
                }));
            }
            Ok(Ok(seqid)) => seqid,
        };

        match within_deadline(
            attempt_deadline,
            connection.receive::<crate::client::rpc::GetDatabaseProbeResult>(
                self.inner.wire_config,
                "get_database_req",
                seqid,
            ),
        )
        .await
        {
            Err(()) => Err(Box::new(Hive4StatsProbeFailure {
                failure: AttemptFailure::before_send(Error::from(TimeoutError::new(
                    TimeoutStage::ReadReply,
                    "waiting for the Hive 4 statistics capability probe",
                ))),
                connection: None,
            })),
            Ok(Err(receive)) => {
                if receive.definitive {
                    connection.set_hive4_stats_support(false);
                    connection.complete_reply();
                    trace_event!(
                        debug,
                        supported = false,
                        endpoint = %connection.key().endpoint(),
                        "hms.hive4_stats.probe_result"
                    );
                    Err(Box::new(Hive4StatsProbeFailure {
                        failure: AttemptFailure::before_send(unsupported_hive4_stats(
                            requirement.feature,
                            &receive.error,
                        )),
                        connection: Some(connection),
                    }))
                } else {
                    trace_event!(
                        debug,
                        supported = ?None::<bool>,
                        endpoint = %connection.key().endpoint(),
                        "hms.hive4_stats.probe_result"
                    );
                    Err(Box::new(Hive4StatsProbeFailure {
                        failure: AttemptFailure::before_send(receive.error),
                        connection: None,
                    }))
                }
            }
            Ok(Ok(_reply)) => {
                connection.set_hive4_stats_support(true);
                connection.complete_reply();
                trace_event!(
                    debug,
                    supported = true,
                    endpoint = %connection.key().endpoint(),
                    "hms.hive4_stats.probe_result"
                );
                Ok(connection)
            }
        }
    }

    async fn acquire(
        &self,
        endpoint: &Endpoint,
        setup_deadline: Option<Instant>,
    ) -> Result<Connection, Error> {
        let key = PoolKey::new(endpoint.clone(), self.inner.identity.clone());
        let mut permit = match self.inner.connection_semaphore(endpoint) {
            Some(semaphore) => {
                match within_deadline(setup_deadline, semaphore.acquire_owned()).await {
                    Err(()) => {
                        return Err(Error::from(TimeoutError::new(
                            TimeoutStage::Connect,
                            format!("waiting for a connection slot to {endpoint}"),
                        )));
                    }
                    Ok(Err(_)) => {
                        return Err(Error::from(TransportError::new(
                            TransportStage::Connect,
                            io::Error::other("the connection limit was closed"),
                        )));
                    }
                    Ok(Ok(permit)) => Some(permit),
                }
            }
            None => None,
        };

        // Waiting for a permit is part of connection setup. Tokio's deadline
        // may race with a permit becoming available, so check the setup
        // deadline again before taking a pooled connection or dialing. This
        // keeps an expired connect phase from ever reaching a request send.
        if deadline_expired(setup_deadline, self.inner.now()) {
            return Err(Error::from(TimeoutError::new(
                TimeoutStage::Connect,
                format!("the connect deadline expired before connecting to {endpoint}"),
            )));
        }

        // A pooled connection may have been closed by the server or by a load
        // balancer while it was idle. Discard every stale socket before the
        // request is encoded, so a mutating RPC is still sent (if at all) on a
        // fresh connection and no request bytes reach a dead peer.
        while let Some(mut connection) = self.inner.pool.take(&key) {
            if connection.is_reusable() {
                // The liveness probe is part of checkout setup. A probe that
                // consumed the remaining setup budget must not proceed to a
                // request write.
                if deadline_expired(setup_deadline, self.inner.now()) {
                    return Err(Error::from(TimeoutError::new(
                        TimeoutStage::Connect,
                        format!(
                            "the connect deadline expired while checking the idle connection to \
                             {endpoint}"
                        ),
                    )));
                }
                trace_event!(
                    debug,
                    endpoint = %endpoint,
                    "hms.connection.reused"
                );
                if let Some(permit) = permit.take() {
                    connection.attach_permit(permit);
                }
                return Ok(connection);
            }
            trace_event!(
                debug,
                endpoint = %endpoint,
                reason = "stale",
                "hms.pool.evicted"
            );
            // A probe can spend setup budget even when it decides to discard.
            // Stop before another checkout candidate or before dialing.
            if deadline_expired(setup_deadline, self.inner.now()) {
                return Err(Error::from(TimeoutError::new(
                    TimeoutStage::Connect,
                    format!(
                        "the connect deadline expired while checking idle connections to \
                         {endpoint}"
                    ),
                )));
            }
        }

        if deadline_expired(setup_deadline, self.inner.now()) {
            return Err(Error::from(TimeoutError::new(
                TimeoutStage::Connect,
                format!("the connect deadline expired before dialing {endpoint}"),
            )));
        }

        let kind =
            match within_deadline(setup_deadline, self.inner.connector.connect(endpoint)).await {
                Err(()) => {
                    trace_event!(
                        warn,
                        endpoint = %endpoint,
                        category = "timeout",
                        "hms.connection.dial_failed"
                    );
                    return Err(Error::from(TimeoutError::new(
                        TimeoutStage::Connect,
                        format!("connecting to {endpoint}"),
                    )));
                }
                Ok(Err(error)) => {
                    trace_event!(
                        warn,
                        endpoint = %endpoint,
                        category = crate::observe::error_category(&error),
                        "hms.connection.dial_failed"
                    );
                    return Err(error);
                }
                Ok(Ok(kind)) => kind,
            };
        trace_event!(debug, endpoint = %endpoint, "hms.connection.dialed");

        let mut connection = Connection::new(key, kind, self.inner.now());
        if let Some(permit) = permit.take() {
            connection.attach_permit(permit);
        }
        if let Some(ugi) = &self.inner.ugi {
            set_ugi::initialize(
                &mut connection,
                &ugi.user,
                &ugi.groups,
                self.inner.wire_config,
                setup_deadline,
            )
            .await?;
        }
        Ok(connection)
    }
}

#[derive(Clone, Copy)]
struct CatalogRequirement {
    feature: &'static str,
    /// True when the business request is `get_catalogs` itself.
    probe: bool,
}

struct CatalogProbeFailure {
    failure: AttemptFailure,
    connection: Option<Connection>,
}

struct AttemptFailure {
    error: Error,
    may_have_sent: bool,
    definitive: bool,
}

impl AttemptFailure {
    fn before_send(error: Error) -> Self {
        Self {
            error,
            may_have_sent: false,
            definitive: false,
        }
    }
}

#[derive(Clone, Copy)]
struct Hive4StatsRequirement {
    feature: &'static str,
}

struct Hive4StatsProbeFailure {
    failure: AttemptFailure,
    connection: Option<Connection>,
}

fn unsupported_hive4_stats(feature: &str, error: &Error) -> Error {
    Error::from(Unsupported::new(
        feature,
        format!(
            "the connected Hive Metastore does not implement the Hive 4 statistics features \
             needed for this request; refusing to silently drop the engine or snapshot \
             precondition (server: {error})"
        ),
    ))
}

fn unsupported_hive4_stats_cached(feature: &str) -> Error {
    Error::from(Unsupported::new(
        feature,
        "the connected Hive Metastore previously rejected the Hive 4 statistics capability \
         probe; refusing to silently drop the engine or snapshot precondition",
    ))
}

fn validate_timeout(field: &'static str, value: Duration) -> Result<(), Error> {
    if value.is_zero() {
        return Err(Error::from(ConfigError::ZeroTimeout { field }));
    }
    if Instant::now().checked_add(value).is_none() {
        return Err(Error::from(ConfigError::TimeoutTooLarge { field }));
    }
    Ok(())
}

fn deadline_from(now: Instant, timeout: Duration) -> Option<Instant> {
    now.checked_add(timeout)
}

fn deadline_expired(deadline: Option<Instant>, now: Instant) -> bool {
    deadline.is_some_and(|deadline| now >= deadline)
}

fn earlier_deadline(first: Option<Instant>, second: Option<Instant>) -> Option<Instant> {
    match (first, second) {
        (Some(first), Some(second)) => Some(first.min(second)),
        (Some(deadline), None) | (None, Some(deadline)) => Some(deadline),
        (None, None) => None,
    }
}

pub(crate) async fn within_deadline<F>(
    deadline: Option<Instant>,
    future: F,
) -> Result<F::Output, ()>
where
    F: Future,
{
    match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline.into(), future)
            .await
            .map_err(|_| ()),
        None => Ok(future.await),
    }
}
