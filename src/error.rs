//! Strongly-typed errors for the `hive_metastore` client.
//!
//! [`Error`] is an opaque error value that owns exactly one typed payload. The
//! payload is boxed, so an `Error` stays pointer-sized and does not inflate
//! every `Result` and async state machine in the crate.
//!
//! The typed payloads keep the failure categories that callers must handle
//! differently apart:
//!
//! - [`Error::config_error`]: an invalid client, transport, or caller-supplied
//!   request that was rejected before any connection was attempted.
//! - [`Error::transport_error`]: byte-level I/O failures on a connection.
//! - [`Error::timeout_error`]: a deadline expired while an operation was in
//!   flight.
//! - [`Error::protocol_error`]: a wire or RPC envelope violation.
//! - [`Error::auth_error`]: authentication or SASL negotiation failure.
//! - [`Error::tls_error`]: TLS configuration, handshake or certificate failure.
//! - [`Error::server_error`]: a typed exception returned by the HMS server.
//! - [`Error::unsupported`]: the requested behavior is not available on the
//!   connected HMS version or flavor.
//! - [`Error::uncertain_outcome`]: the connection failed after a request may
//!   have reached the server, so the server may or may not have executed it.
//!
//! The `is_*` predicates cover the categories that callers branch on most
//! often, including [`Error::is_not_found`] and [`Error::is_already_exists`].
//! They classify the typed payload only; they never inspect message text.
//!
//! Retryability is deliberately not encoded here. Whether an operation can be
//! retried depends on the RPC semantics, the stage at which it failed and the
//! remaining deadline, so the connection and RPC layers make that decision.

use std::error::Error as StdError;
use std::fmt;
use std::io;

/// A `Result` whose error type defaults to [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The error type returned by this crate.
///
/// An `Error` owns one typed payload and exposes it through the matching
/// accessor, for example [`Error::server_error`]. The payload is boxed, so the
/// value stays compact; use the accessors or predicates instead of matching on
/// a public enum representation.
///
/// `Display` renders the category and payload. `source()` returns the typed
/// payload, which may itself wrap an underlying I/O, TLS, or authentication
/// failure.
pub struct Error {
    inner: Box<ErrorInner>,
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.inner, f)
    }
}

/// The private representation behind [`Error`].
#[derive(Debug)]
enum ErrorInner {
    Config(ConfigError),
    Transport(TransportError),
    Timeout(TimeoutError),
    Protocol(ProtocolError),
    Auth(AuthError),
    Tls(TlsError),
    Server(ServerError),
    Unsupported(Unsupported),
    UncertainOutcome(UncertainOutcome),
}

impl Error {
    fn new(inner: ErrorInner) -> Self {
        Self {
            inner: Box::new(inner),
        }
    }

    /// Returns `true` when the client rejected the configuration or request
    /// before attempting a connection.
    ///
    /// A zero timeout or an unparsable endpoint is a configuration error, not
    /// a timeout or transport failure.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use hive_metastore::Client;
    ///
    /// let error = Client::builder()
    ///     .uri("thrift://127.0.0.1:9083")
    ///     .request_timeout(Duration::ZERO)
    ///     .build()
    ///     .unwrap_err();
    /// assert!(error.is_config());
    /// assert!(error.config_error().is_some());
    /// assert!(!error.is_transport());
    /// ```
    pub fn is_config(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::Config(_))
    }

    /// Returns `true` when a byte-level transport operation failed.
    pub fn is_transport(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::Transport(_))
    }

    /// Returns `true` when a deadline expired while an operation was in
    /// flight.
    ///
    /// A timeout after a mutating request may have written bytes is reported
    /// as an [`Error::is_uncertain`] outcome instead, with the timeout as its
    /// source. Read-only timeouts, and mutating timeouts before the first
    /// possible business write, remain top-level timeouts.
    pub fn is_timeout(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::Timeout(_))
    }

    /// Returns `true` when the peer sent data that violates the wire or RPC
    /// protocol.
    pub fn is_protocol(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::Protocol(_))
    }

    /// Returns `true` when authentication or SASL negotiation failed.
    pub fn is_auth(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::Auth(_))
    }

    /// Returns `true` when TLS configuration or the TLS handshake failed.
    pub fn is_tls(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::Tls(_))
    }

    /// Returns `true` when the HMS server returned a typed exception.
    pub fn is_server(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::Server(_))
    }

    /// Returns `true` when the requested behavior is not available on the
    /// connected HMS.
    ///
    /// This only matches an explicit [`Error::unsupported`] result. A protocol
    /// `UNKNOWN_METHOD` reply is reported as a protocol error until the
    /// capability layer maps it to this category.
    pub fn is_unsupported(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::Unsupported(_))
    }

    /// Returns `true` when the failure happened after a write may have
    /// started, so the request outcome is unknown.
    ///
    /// This is a description of what happened, not a retry decision: callers
    /// must combine it with the RPC semantics and the remaining deadline.
    pub fn is_uncertain(&self) -> bool {
        matches!(self.inner.as_ref(), ErrorInner::UncertainOutcome(_))
    }

    /// Returns `true` when the server reported that the requested object does
    /// not exist.
    ///
    /// This matches the typed `NoSuchObjectException`,
    /// `UnknownTableException`, `UnknownDbException`,
    /// `UnknownPartitionException`, and `NoSuchLockException` payloads.
    /// Message text is never inspected: a `MetaException` whose message says
    /// "not found", an [`Error::is_uncertain`] outcome, and a
    /// [`ServerError::Unknown`] payload all return `false`.
    pub fn is_not_found(&self) -> bool {
        matches!(
            self.inner.as_ref(),
            ErrorInner::Server(
                ServerError::NoSuchObjectException { .. }
                    | ServerError::UnknownTableException { .. }
                    | ServerError::UnknownDbException { .. }
                    | ServerError::UnknownPartitionException { .. }
                    | ServerError::NoSuchLockException { .. }
            )
        )
    }

    /// Returns `true` when the server reported that the object already
    /// exists.
    ///
    /// This matches `AlreadyExistsException` and
    /// `IndexAlreadyExistsException`. Message text is never inspected, and a
    /// [`ServerError::Unknown`] payload always returns `false`.
    pub fn is_already_exists(&self) -> bool {
        matches!(
            self.inner.as_ref(),
            ErrorInner::Server(
                ServerError::AlreadyExistsException { .. }
                    | ServerError::IndexAlreadyExistsException { .. }
            )
        )
    }

    /// Returns the configuration payload, when this is a configuration error.
    pub fn config_error(&self) -> Option<&ConfigError> {
        match self.inner.as_ref() {
            ErrorInner::Config(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the transport payload, when this is a transport error.
    pub fn transport_error(&self) -> Option<&TransportError> {
        match self.inner.as_ref() {
            ErrorInner::Transport(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the timeout payload, when this is a top-level timeout.
    pub fn timeout_error(&self) -> Option<&TimeoutError> {
        match self.inner.as_ref() {
            ErrorInner::Timeout(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the protocol payload, when this is a protocol error.
    pub fn protocol_error(&self) -> Option<&ProtocolError> {
        match self.inner.as_ref() {
            ErrorInner::Protocol(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the authentication payload, when this is an authentication
    /// error.
    pub fn auth_error(&self) -> Option<&AuthError> {
        match self.inner.as_ref() {
            ErrorInner::Auth(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the TLS payload, when this is a TLS error.
    pub fn tls_error(&self) -> Option<&TlsError> {
        match self.inner.as_ref() {
            ErrorInner::Tls(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the typed server exception, when the HMS server returned one.
    pub fn server_error(&self) -> Option<&ServerError> {
        match self.inner.as_ref() {
            ErrorInner::Server(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the unsupported-feature payload, when this is an unsupported
    /// result.
    pub fn unsupported(&self) -> Option<&Unsupported> {
        match self.inner.as_ref() {
            ErrorInner::Unsupported(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the uncertain-outcome payload, when the operation may or may
    /// not have been executed by the server.
    pub fn uncertain_outcome(&self) -> Option<&UncertainOutcome> {
        match self.inner.as_ref() {
            ErrorInner::UncertainOutcome(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ConfigError> for Error {
    fn from(error: ConfigError) -> Self {
        Self::new(ErrorInner::Config(error))
    }
}

impl From<TransportError> for Error {
    fn from(error: TransportError) -> Self {
        Self::new(ErrorInner::Transport(error))
    }
}

impl From<TimeoutError> for Error {
    fn from(error: TimeoutError) -> Self {
        Self::new(ErrorInner::Timeout(error))
    }
}

impl From<ProtocolError> for Error {
    fn from(error: ProtocolError) -> Self {
        Self::new(ErrorInner::Protocol(error))
    }
}

impl From<AuthError> for Error {
    fn from(error: AuthError) -> Self {
        Self::new(ErrorInner::Auth(error))
    }
}

impl From<TlsError> for Error {
    fn from(error: TlsError) -> Self {
        Self::new(ErrorInner::Tls(error))
    }
}

impl From<ServerError> for Error {
    fn from(error: ServerError) -> Self {
        Self::new(ErrorInner::Server(error))
    }
}

impl From<Unsupported> for Error {
    fn from(error: Unsupported) -> Self {
        Self::new(ErrorInner::Unsupported(error))
    }
}

impl From<UncertainOutcome> for Error {
    fn from(error: UncertainOutcome) -> Self {
        Self::new(ErrorInner::UncertainOutcome(error))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.inner.as_ref() {
            ErrorInner::Config(err) => write!(f, "invalid configuration: {err}"),
            ErrorInner::Transport(err) => write!(f, "transport error: {err}"),
            ErrorInner::Timeout(err) => write!(f, "operation timed out: {err}"),
            ErrorInner::Protocol(err) => write!(f, "protocol error: {err}"),
            ErrorInner::Auth(err) => write!(f, "authentication error: {err}"),
            ErrorInner::Tls(err) => write!(f, "TLS error: {err}"),
            ErrorInner::Server(err) => write!(f, "HMS server error: {err}"),
            ErrorInner::Unsupported(err) => write!(f, "unsupported: {err}"),
            ErrorInner::UncertainOutcome(err) => write!(f, "uncertain outcome: {err}"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self.inner.as_ref() {
            ErrorInner::Config(err) => Some(err),
            ErrorInner::Transport(err) => Some(err),
            ErrorInner::Timeout(err) => Some(err),
            ErrorInner::Protocol(err) => Some(err),
            ErrorInner::Auth(err) => Some(err),
            ErrorInner::Tls(err) => Some(err),
            ErrorInner::Server(err) => Some(err),
            ErrorInner::Unsupported(err) => Some(err),
            ErrorInner::UncertainOutcome(err) => Some(err),
        }
    }
}

/// An invalid client, transport, or caller-supplied request configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    /// SASL was combined with the plain `TFramedTransport`.
    ///
    /// Hive selects SASL and transport framing as mutually exclusive options:
    /// the SASL handshake runs on the raw byte stream, and framing the stream
    /// before the handshake would frame the negotiation itself and frame the
    /// already framed payload a second time.
    SaslWithFramedTransport,
    /// The framed transport was configured with a zero maximum frame size.
    ZeroMaxFrameSize,
    /// The client was configured with a zero concurrent connection limit.
    ///
    /// Zero would prevent every request from obtaining a connection, so the
    /// limit must be positive or left unset.
    ZeroMaxConnectionsPerEndpoint,
    /// The concurrent connection limit exceeds Tokio's semaphore capacity.
    ///
    /// The limit is represented by a `tokio::sync::Semaphore`, which cannot
    /// hold more than [`Semaphore::MAX_PERMITS`](tokio::sync::Semaphore::MAX_PERMITS)
    /// permits.
    MaxConnectionsPerEndpointTooLarge {
        /// The maximum permit count supported by the platform semaphore.
        max: usize,
    },
    /// TLS was enabled without a trusted root certificate.
    MissingTlsRoots,
    /// A client identity was configured without a certificate chain.
    MissingClientCertificate,
    /// SASL was requested on a transport configuration that does not select
    /// the SASL authentication mode.
    ///
    /// [`ClientBuilder::sasl`](crate::ClientBuilder::sasl) selects the mode
    /// itself, so this is reported by direct
    /// [`SaslTransport::connect`](crate::sasl::SaslTransport::connect) callers
    /// that pass a NoAuth transport configuration.
    SaslAuthModeRequired,
    /// A SASL configuration is required but missing.
    ///
    /// A transport configuration selects SASL, but the caller used the
    /// unauthenticated transport constructor, or a
    /// [`ClientBuilder`](crate::ClientBuilder) selects SASL without calling
    /// [`ClientBuilder::sasl`](crate::ClientBuilder::sasl).
    SaslHandshakeRequired,
    /// The SASL mechanism requires a confidential transport, but the
    /// connection is not protected by trusted TLS and the mechanism did not
    /// explicitly opt in to plaintext credentials.
    SaslRequiresTls,
    /// The configured SASL handshake payload limit is smaller than a payload
    /// size that the static mechanism configuration already determines.
    ///
    /// The limit must fit the mechanism name in the TSASL `START` message and
    /// any handshake payload the mechanism builds from configuration alone,
    /// such as the built-in PLAIN initial response. Dynamic mechanism steps
    /// are not invoked during this check.
    SaslHandshakeLimitTooSmall {
        /// The mechanism whose static handshake payload is too large.
        mechanism: String,
        /// The smallest handshake payload limit that fits the mechanism.
        required: usize,
        /// The configured handshake payload limit.
        limit: usize,
    },
    /// No HMS endpoint was configured.
    NoEndpoints,
    /// An HMS URI could not be parsed.
    InvalidEndpoint {
        /// The endpoint or URI text that failed validation.
        uri: String,
        /// Why the endpoint is invalid.
        reason: String,
    },
    /// A configured deadline was zero.
    ZeroTimeout {
        /// The configuration field whose deadline was zero.
        field: &'static str,
    },
    /// A configured deadline cannot be represented as an `Instant`.
    TimeoutTooLarge {
        /// The configuration field whose deadline overflowed `Instant`.
        field: &'static str,
    },
    /// The non-secure `set_ugi` identity is invalid.
    InvalidUgi {
        /// Why the user/group identity is invalid.
        reason: String,
    },
    /// A lock request is internally inconsistent and was rejected before
    /// connecting.
    ///
    /// Hive derives the actual lock scope from the level plus the supplied
    /// object names. A `TABLE` lock without a table name or a `PARTITION` lock
    /// without both the table and partition names cannot be validated safely,
    /// so the client rejects it locally instead of asking the server to lock a
    /// wider or unintended scope.
    InvalidLockRequest {
        /// Why the lock request is inconsistent.
        reason: String,
    },
    /// An alter-table conditional update is incomplete and was rejected before
    /// connecting.
    ///
    /// Hive checks `expectedParameterKey`/`Value` only when both are present.
    /// Sending only one side would silently downgrade the update to an
    /// unconditional alter.
    InvalidAlterTableCondition {
        /// Which part of the conditional alter is missing or invalid.
        reason: String,
    },
    /// A catalog-scoped request cannot be routed safely.
    ///
    /// This covers an empty or delimiter-containing catalog name and an empty
    /// database name, which Hive's `@catalog#database` wire form would parse as
    /// a different request than the caller intended.
    InvalidCatalogRoute {
        /// Why the catalog-scoped request cannot be routed safely.
        reason: String,
    },
    /// A partition batch mixes tables, databases, or catalogs.
    ///
    /// Hive's `add_partitions` and `alter_partitions` determine the target
    /// table from the first partition and ignore the rest. Sending a mixed
    /// batch would silently operate on the wrong table.
    InvalidPartitionBatch {
        /// How the batch mixes scopes.
        reason: String,
    },
    /// A column-statistics update is incomplete and was rejected before
    /// connecting.
    ///
    /// The Hive 4 transactional update RPCs accept exactly one statistics
    /// object, reject `needMerge`, and treat `writeId` plus
    /// `validWriteIdList` as one atomic precondition. Sending only one side
    /// would let HMS silently run without the intended snapshot check.
    InvalidColumnStatisticsRequest {
        /// Why the statistics update is incomplete.
        reason: String,
    },
    /// `set_ugi` was combined with SASL authentication.
    UgiWithSasl,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SaslWithFramedTransport => write!(
                f,
                "SASL and the plain framed transport are mutually exclusive; use the buffered \
                 transport with SASL"
            ),
            Self::ZeroMaxFrameSize => write!(f, "maximum frame size must be greater than zero"),
            Self::ZeroMaxConnectionsPerEndpoint => write!(
                f,
                "max_connections_per_endpoint must be greater than zero when set"
            ),
            Self::MaxConnectionsPerEndpointTooLarge { max } => write!(
                f,
                "max_connections_per_endpoint exceeds the maximum semaphore capacity of {max}"
            ),
            Self::MissingTlsRoots => {
                write!(f, "TLS requires at least one trusted root certificate")
            }
            Self::MissingClientCertificate => write!(
                f,
                "a client identity requires at least one certificate in the chain"
            ),
            Self::SaslAuthModeRequired => write!(
                f,
                "SASL was requested, but the transport configuration does not select the SASL \
                 authentication mode"
            ),
            Self::SaslHandshakeRequired => write!(
                f,
                "the transport configuration selects SASL, but no SASL configuration is \
                 active; configure ClientBuilder::sasl or connect through the SASL \
                 transport instead of the unauthenticated transport"
            ),
            Self::SaslRequiresTls => write!(
                f,
                "the SASL mechanism requires a confidential transport; configure trusted TLS or \
                 explicitly allow plaintext credentials"
            ),
            Self::SaslHandshakeLimitTooSmall {
                mechanism,
                required,
                limit,
            } => write!(
                f,
                "the SASL handshake payload limit of {limit} bytes is smaller than the \
                 {required} bytes required by {mechanism}"
            ),
            Self::NoEndpoints => write!(f, "at least one HMS endpoint is required"),
            Self::InvalidEndpoint { uri, reason } => {
                write!(f, "invalid HMS endpoint {uri:?}: {reason}")
            }
            Self::ZeroTimeout { field } => {
                write!(f, "{field} must be greater than zero")
            }
            Self::TimeoutTooLarge { field } => {
                write!(f, "{field} is too large to represent as a deadline")
            }
            Self::InvalidUgi { reason } => {
                write!(f, "invalid set_ugi identity: {reason}")
            }
            Self::InvalidLockRequest { reason } => {
                write!(f, "invalid lock request: {reason}")
            }
            Self::InvalidAlterTableCondition { reason } => {
                write!(f, "invalid alter table condition: {reason}")
            }
            Self::InvalidCatalogRoute { reason } => {
                write!(f, "invalid catalog route: {reason}")
            }
            Self::InvalidPartitionBatch { reason } => {
                write!(f, "invalid partition batch: {reason}")
            }
            Self::InvalidColumnStatisticsRequest { reason } => {
                write!(f, "invalid column statistics request: {reason}")
            }
            Self::UgiWithSasl => write!(
                f,
                "set_ugi is a non-secure identity and cannot be combined with SASL authentication"
            ),
        }
    }
}

impl StdError for ConfigError {}

/// The stage of a failed transport operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransportStage {
    /// Establishing the TCP connection.
    Connect,
    /// Reading from the connection.
    Read,
    /// Writing to the connection.
    Write,
    /// Flushing buffered writes.
    Flush,
    /// Shutting the connection down.
    Shutdown,
}

impl fmt::Display for TransportStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Connect => "connect",
            Self::Read => "read",
            Self::Write => "write",
            Self::Flush => "flush",
            Self::Shutdown => "shutdown",
        };
        f.write_str(name)
    }
}

/// A byte-level transport failure and the stage that produced it.
#[derive(Debug)]
pub struct TransportError {
    stage: TransportStage,
    source: io::Error,
}

impl TransportError {
    /// Creates a transport error for `stage` with the underlying I/O error.
    pub fn new(stage: TransportStage, source: io::Error) -> Self {
        Self { stage, source }
    }

    /// Returns the stage of the transport operation that failed.
    pub fn stage(&self) -> TransportStage {
        self.stage
    }

    /// Returns the underlying I/O error.
    pub fn io_error(&self) -> &io::Error {
        &self.source
    }

    /// Consumes the error and returns the underlying I/O error.
    pub fn into_io_error(self) -> io::Error {
        self.source
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed: {}", self.stage, self.source)
    }
}

impl StdError for TransportError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&self.source)
    }
}

/// The stage at which a timeout or deadline expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeoutStage {
    /// Establishing the connection.
    Connect,
    /// Completing the TLS handshake.
    TlsHandshake,
    /// Writing the request.
    Write,
    /// Waiting for the complete reply.
    ReadReply,
}

impl fmt::Display for TimeoutStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Connect => "connect",
            Self::TlsHandshake => "TLS handshake",
            Self::Write => "write",
            Self::ReadReply => "read reply",
        };
        f.write_str(name)
    }
}

/// A timeout or an expired deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeoutError {
    stage: TimeoutStage,
    message: String,
}

impl TimeoutError {
    /// Creates a timeout error for `stage`.
    pub fn new(stage: TimeoutStage, message: impl Into<String>) -> Self {
        Self {
            stage,
            message: message.into(),
        }
    }

    /// Returns the stage at which the timeout expired.
    pub fn stage(&self) -> TimeoutStage {
        self.stage
    }

    /// Returns the human-readable detail for this timeout.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for TimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} timed out: {}", self.stage, self.message)
    }
}

impl StdError for TimeoutError {}

/// The category of a protocol error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtocolErrorKind {
    /// The message envelope is malformed, duplicated or uses an unsupported
    /// header format.
    Envelope,
    /// The reply does not belong to the request that was sent.
    MethodMismatch,
    /// The reply sequence id does not match the request.
    SequenceMismatch,
    /// The server replied with a Thrift `TApplicationException`.
    ApplicationException,
    /// A non-void reply carried no result.
    MissingResult,
    /// The wire data is malformed or truncated.
    Malformed,
    /// A configured resource budget was exceeded.
    ResourceLimit,
}

impl fmt::Display for ProtocolErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Envelope => "invalid message envelope",
            Self::MethodMismatch => "reply method mismatch",
            Self::SequenceMismatch => "reply sequence mismatch",
            Self::ApplicationException => "application exception",
            Self::MissingResult => "missing result",
            Self::Malformed => "malformed wire data",
            Self::ResourceLimit => "resource limit exceeded",
        };
        f.write_str(name)
    }
}

/// A wire or RPC envelope violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError {
    kind: ProtocolErrorKind,
    message: String,
    application_error_code: Option<i32>,
}

impl ProtocolError {
    /// Creates a protocol error of `kind`.
    pub fn new(kind: ProtocolErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            application_error_code: None,
        }
    }

    /// Creates a protocol error for a received `TApplicationException`.
    ///
    /// `code` is the Thrift exception type, so callers can distinguish
    /// `UNKNOWN_METHOD`, `INTERNAL_ERROR` and friends.
    pub fn application_exception(code: i32, message: impl Into<String>) -> Self {
        Self {
            kind: ProtocolErrorKind::ApplicationException,
            message: message.into(),
            application_error_code: Some(code),
        }
    }

    /// Returns the protocol error category.
    pub fn kind(&self) -> ProtocolErrorKind {
        self.kind
    }

    /// Returns the human-readable detail for this error.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the `TApplicationException` type, when this error came from one.
    pub fn application_error_code(&self) -> Option<i32> {
        self.application_error_code
    }
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)?;
        if let Some(code) = self.application_error_code {
            write!(f, " (TApplicationException type {code})")?;
        }
        Ok(())
    }
}

impl StdError for ProtocolError {}

/// The category of an authentication failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthErrorKind {
    /// The server does not offer any mechanism the client can use.
    UnsupportedMechanism,
    /// The SASL negotiation failed.
    Negotiation,
    /// A SASL challenge could not be handled.
    Challenge,
    /// The negotiated quality of protection is unacceptable.
    QualityOfProtection,
    /// Wrapping or unwrapping a SASL message failed.
    MessageProtection,
    /// The authenticated identity is invalid for the connection.
    Identity,
}

impl fmt::Display for AuthErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::UnsupportedMechanism => "unsupported mechanism",
            Self::Negotiation => "negotiation failed",
            Self::Challenge => "invalid challenge",
            Self::QualityOfProtection => "unsupported quality of protection",
            Self::MessageProtection => "message protection failed",
            Self::Identity => "invalid identity",
        };
        f.write_str(name)
    }
}

/// An authentication or SASL failure.
#[derive(Debug)]
pub struct AuthError {
    kind: AuthErrorKind,
    message: String,
    source: Option<Box<dyn StdError + Send + Sync>>,
}

impl AuthError {
    /// Creates an authentication error of `kind`.
    pub fn new(kind: AuthErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            source: None,
        }
    }

    /// Attaches the underlying error.
    pub fn with_source(mut self, source: impl StdError + Send + Sync + 'static) -> Self {
        self.source = Some(Box::new(source));
        self
    }

    /// Returns the authentication error category.
    pub fn kind(&self) -> AuthErrorKind {
        self.kind
    }

    /// Returns the human-readable detail for this error.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl StdError for AuthError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.source.as_deref().map(|err| err as _)
    }
}

/// The category of a TLS failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TlsErrorKind {
    /// The TLS configuration could not be built.
    Configuration,
    /// No rustls `CryptoProvider` is available for this process.
    NoCryptoProvider,
    /// The server name could not be derived from the connect host.
    InvalidServerName,
    /// The TLS handshake failed.
    Handshake,
    /// The server certificate could not be verified.
    CertificateVerification,
}

impl fmt::Display for TlsErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Configuration => "invalid configuration",
            Self::NoCryptoProvider => "no crypto provider",
            Self::InvalidServerName => "invalid server name",
            Self::Handshake => "handshake failed",
            Self::CertificateVerification => "certificate verification failed",
        };
        f.write_str(name)
    }
}

/// A TLS configuration or handshake failure.
#[derive(Debug)]
pub struct TlsError {
    kind: TlsErrorKind,
    message: String,
    source: Option<Box<dyn StdError + Send + Sync>>,
}

impl TlsError {
    /// Creates a TLS error of `kind`.
    pub fn new(kind: TlsErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            source: None,
        }
    }

    /// Attaches the underlying error.
    pub fn with_source(mut self, source: impl StdError + Send + Sync + 'static) -> Self {
        self.source = Some(Box::new(source));
        self
    }

    /// Returns the TLS error category.
    pub fn kind(&self) -> TlsErrorKind {
        self.kind
    }

    /// Returns the human-readable detail for this error.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for TlsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl StdError for TlsError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.source.as_deref().map(|err| err as _)
    }
}

/// A typed exception returned by the HMS server.
///
/// Variant names match the exception names in the Hive Metastore Thrift IDL.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ServerError {
    /// `MetaException`.
    MetaException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `UnknownTableException`.
    UnknownTableException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `UnknownDBException`.
    UnknownDbException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `AlreadyExistsException`.
    AlreadyExistsException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `InvalidPartitionException`.
    InvalidPartitionException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `UnknownPartitionException`.
    UnknownPartitionException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `InvalidObjectException`.
    InvalidObjectException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `NoSuchObjectException`.
    NoSuchObjectException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `IndexAlreadyExistsException`.
    IndexAlreadyExistsException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `InvalidOperationException`.
    InvalidOperationException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `ConfigValSecurityException`.
    ConfigValSecurityException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `InvalidInputException`.
    InvalidInputException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `NoSuchTxnException`.
    NoSuchTxnException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `TxnAbortedException`.
    TxnAbortedException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `TxnOpenException`.
    TxnOpenException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// `NoSuchLockException`.
    NoSuchLockException {
        /// The exception message supplied by the server.
        message: String,
    },
    /// A declared server exception this client does not model yet.
    Unknown {
        /// The exception name as it appeared on the wire.
        name: String,
        /// The exception message supplied by the server.
        message: String,
    },
}

impl ServerError {
    /// Returns the exception name as it appears on the wire.
    pub fn name(&self) -> &str {
        match self {
            Self::MetaException { .. } => "MetaException",
            Self::UnknownTableException { .. } => "UnknownTableException",
            Self::UnknownDbException { .. } => "UnknownDBException",
            Self::AlreadyExistsException { .. } => "AlreadyExistsException",
            Self::InvalidPartitionException { .. } => "InvalidPartitionException",
            Self::UnknownPartitionException { .. } => "UnknownPartitionException",
            Self::InvalidObjectException { .. } => "InvalidObjectException",
            Self::NoSuchObjectException { .. } => "NoSuchObjectException",
            Self::IndexAlreadyExistsException { .. } => "IndexAlreadyExistsException",
            Self::InvalidOperationException { .. } => "InvalidOperationException",
            Self::ConfigValSecurityException { .. } => "ConfigValSecurityException",
            Self::InvalidInputException { .. } => "InvalidInputException",
            Self::NoSuchTxnException { .. } => "NoSuchTxnException",
            Self::TxnAbortedException { .. } => "TxnAbortedException",
            Self::TxnOpenException { .. } => "TxnOpenException",
            Self::NoSuchLockException { .. } => "NoSuchLockException",
            Self::Unknown { name, .. } => name.as_str(),
        }
    }

    /// Returns the message reported by the server.
    pub fn message(&self) -> &str {
        match self {
            Self::MetaException { message }
            | Self::UnknownTableException { message }
            | Self::UnknownDbException { message }
            | Self::AlreadyExistsException { message }
            | Self::InvalidPartitionException { message }
            | Self::UnknownPartitionException { message }
            | Self::InvalidObjectException { message }
            | Self::NoSuchObjectException { message }
            | Self::IndexAlreadyExistsException { message }
            | Self::InvalidOperationException { message }
            | Self::ConfigValSecurityException { message }
            | Self::InvalidInputException { message }
            | Self::NoSuchTxnException { message }
            | Self::TxnAbortedException { message }
            | Self::TxnOpenException { message }
            | Self::NoSuchLockException { message }
            | Self::Unknown { message, .. } => message,
        }
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name(), self.message())
    }
}

impl StdError for ServerError {}

/// A behavior that is not supported by the connected HMS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    feature: String,
    detail: String,
}

impl Unsupported {
    /// Creates an `Unsupported` error describing `feature` and why it is not
    /// available.
    pub fn new(feature: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            feature: feature.into(),
            detail: detail.into(),
        }
    }

    /// Returns the name of the unsupported feature.
    pub fn feature(&self) -> &str {
        &self.feature
    }

    /// Returns the reason why the feature is unavailable.
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not supported: {}", self.feature, self.detail)
    }
}

impl StdError for Unsupported {}

/// A failure observed after a request may have reached the server.
///
/// The server may or may not have executed the request. Callers must not
/// blindly retry writes or lock operations; the connection and RPC layers
/// decide retryability from the operation semantics and the remaining
/// deadline.
///
/// The cause is kept as the typed [`Error`] that failed the attempt, so
/// callers can inspect why an uncertain outcome happened (timeout, transport,
/// or protocol) through [`UncertainOutcome::error`] without downcasting the
/// standard error chain.
#[derive(Debug)]
pub struct UncertainOutcome {
    operation: String,
    source: Error,
}

impl UncertainOutcome {
    /// Creates an uncertain outcome for `operation` caused by `source`.
    pub fn new(operation: impl Into<String>, source: impl Into<Error>) -> Self {
        Self {
            operation: operation.into(),
            source: source.into(),
        }
    }

    /// Returns the operation whose outcome is unknown.
    pub fn operation(&self) -> &str {
        &self.operation
    }

    /// Returns the typed failure that made the outcome uncertain.
    ///
    /// The cause keeps its [`Error`] category, so callers can decide how to
    /// handle an uncertain write without walking the standard error chain:
    ///
    /// ```
    /// use hive_metastore::error::{
    ///     Error, TimeoutError, TimeoutStage, UncertainOutcome,
    /// };
    ///
    /// let error = Error::from(UncertainOutcome::new(
    ///     "commit",
    ///     TimeoutError::new(TimeoutStage::Write, "sending the request"),
    /// ));
    ///
    /// let uncertain = error.uncertain_outcome().expect("uncertain payload");
    /// assert_eq!(uncertain.operation(), "commit");
    /// assert!(uncertain.error().is_timeout());
    /// assert!(!uncertain.error().is_transport());
    /// ```
    pub fn error(&self) -> &Error {
        &self.source
    }
}

impl fmt::Display for UncertainOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` may or may not have been executed by the server: {}",
            self.operation, self.source
        )
    }
}

impl StdError for UncertainOutcome {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn server(error: ServerError) -> Error {
        Error::from(error)
    }

    #[test]
    fn error_stays_compact() {
        // The error is one allocation wide, so `Result` does not inflate the
        // async state machines that carry it across await points.
        assert!(
            std::mem::size_of::<Error>() <= 16,
            "Error grew to {} bytes",
            std::mem::size_of::<Error>()
        );
        assert!(
            std::mem::size_of::<Result<(), Error>>() <= 16,
            "Result grew to {} bytes",
            std::mem::size_of::<Result<(), Error>>()
        );
    }

    #[test]
    fn error_is_send_sync() {
        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<Error>();
    }

    #[test]
    fn debug_keeps_the_category_visible() {
        let error = Error::from(ConfigError::NoEndpoints);
        assert_eq!(format!("{error:?}"), "Config(NoEndpoints)");
    }

    #[test]
    fn display_and_source_cover_every_category() {
        let cases = [
            (
                Error::from(ConfigError::NoEndpoints),
                "invalid configuration: ",
            ),
            (
                Error::from(TransportError::new(
                    TransportStage::Read,
                    io::Error::new(io::ErrorKind::ConnectionReset, "connection reset"),
                )),
                "transport error: ",
            ),
            (
                Error::from(TimeoutError::new(TimeoutStage::ReadReply, "reading")),
                "operation timed out: ",
            ),
            (
                Error::from(ProtocolError::new(
                    ProtocolErrorKind::Malformed,
                    "truncated message",
                )),
                "protocol error: ",
            ),
            (
                Error::from(AuthError::new(AuthErrorKind::Negotiation, "denied")),
                "authentication error: ",
            ),
            (
                Error::from(TlsError::new(TlsErrorKind::Handshake, "handshake failed")),
                "TLS error: ",
            ),
            (
                server(ServerError::MetaException {
                    message: "failed".to_owned(),
                }),
                "HMS server error: ",
            ),
            (
                Error::from(Unsupported::new("catalog", "requires Hive 3.1.3")),
                "unsupported: ",
            ),
            (
                Error::from(UncertainOutcome::new(
                    "lock",
                    TimeoutError::new(TimeoutStage::Write, "sending the request"),
                )),
                "uncertain outcome: ",
            ),
        ];

        for (error, prefix) in cases {
            assert!(error.to_string().starts_with(prefix), "{error}");
            assert!(std::error::Error::source(&error).is_some(), "{error}");
        }
    }

    #[test]
    fn source_chain_reaches_the_underlying_failure() {
        let auth = Error::from(
            AuthError::new(AuthErrorKind::Negotiation, "denied")
                .with_source(io::Error::other("socket closed")),
        );
        let auth_source = std::error::Error::source(auth.auth_error().expect("auth payload"))
            .expect("auth source");
        assert_eq!(auth_source.to_string(), "socket closed");

        let uncertain = Error::from(UncertainOutcome::new(
            "lock",
            TimeoutError::new(TimeoutStage::Write, "sending the request"),
        ));
        let payload = uncertain.uncertain_outcome().expect("uncertain payload");
        assert_eq!(payload.operation(), "lock");
        let inner = std::error::Error::source(payload).expect("uncertain source");
        assert!(
            inner.to_string().contains("write timed out"),
            "unexpected source: {inner}"
        );
    }

    #[test]
    fn uncertain_outcome_keeps_the_typed_cause() {
        // The constructor accepts both the opaque `Error` and any typed
        // payload that converts into it.
        for uncertain in [
            Error::from(UncertainOutcome::new(
                "lock",
                Error::from(TimeoutError::new(
                    TimeoutStage::Write,
                    "sending the request",
                )),
            )),
            Error::from(UncertainOutcome::new(
                "lock",
                TimeoutError::new(TimeoutStage::Write, "sending the request"),
            )),
        ] {
            assert!(uncertain.is_uncertain());
            let payload = uncertain.uncertain_outcome().expect("uncertain payload");

            // The cause keeps its category and typed payload; no downcasting
            // or error-chain walking is needed.
            let cause = payload.error();
            assert!(cause.is_timeout());
            assert!(!cause.is_transport());
            let timeout = cause.timeout_error().expect("timeout payload");
            assert_eq!(timeout.stage(), TimeoutStage::Write);

            // The top-level predicates stay mutually exclusive: uncertainty
            // is its own category.
            assert!(!uncertain.is_timeout());
            assert!(!uncertain.is_transport());

            // The standard error chain still reaches the typed payload:
            // Error -> UncertainOutcome -> Error -> TimeoutError.
            let inner = std::error::Error::source(payload).expect("uncertain source");
            assert_eq!(inner.to_string(), cause.to_string());
            let timeout_inner = std::error::Error::source(inner).expect("typed cause source");
            assert!(timeout_inner.to_string().contains("write timed out"));
        }
    }

    #[test]
    fn every_category_has_a_typed_accessor() {
        assert!(
            Error::from(ConfigError::NoEndpoints)
                .config_error()
                .is_some()
        );
        assert!(
            Error::from(TransportError::new(
                TransportStage::Connect,
                io::Error::other("connection refused"),
            ))
            .transport_error()
            .is_some()
        );
        assert!(
            Error::from(TimeoutError::new(TimeoutStage::Connect, "connect"))
                .timeout_error()
                .is_some()
        );
        assert!(
            Error::from(ProtocolError::new(
                ProtocolErrorKind::Malformed,
                "truncated message",
            ))
            .protocol_error()
            .is_some()
        );
        let auth = Error::from(AuthError::new(AuthErrorKind::Negotiation, "denied"));
        assert!(auth.is_auth());
        assert!(auth.auth_error().is_some());
        let tls = Error::from(TlsError::new(TlsErrorKind::Handshake, "handshake failed"));
        assert!(tls.is_tls());
        assert!(tls.tls_error().is_some());
        assert!(
            server(ServerError::MetaException {
                message: "failed".to_owned(),
            })
            .server_error()
            .is_some()
        );
        assert!(
            Error::from(Unsupported::new("catalog", "requires Hive 3.1.3"))
                .unsupported()
                .is_some()
        );
        assert!(
            Error::from(UncertainOutcome::new(
                "lock",
                TimeoutError::new(TimeoutStage::Write, "sending the request"),
            ))
            .uncertain_outcome()
            .is_some()
        );
    }

    #[test]
    fn typed_accessors_expose_only_the_active_payload() {
        let config = Error::from(ConfigError::NoEndpoints);
        assert!(config.is_config());
        assert!(matches!(
            config.config_error(),
            Some(ConfigError::NoEndpoints)
        ));
        assert!(config.server_error().is_none());
        assert!(config.timeout_error().is_none());

        let server_error = server(ServerError::UnknownTableException {
            message: "missing".to_owned(),
        });
        assert!(server_error.is_server());
        assert!(matches!(
            server_error.server_error(),
            Some(ServerError::UnknownTableException { message }) if message == "missing"
        ));
        assert!(server_error.config_error().is_none());
    }

    #[test]
    fn not_found_covers_the_typed_missing_object_exceptions() {
        for error in [
            ServerError::NoSuchObjectException {
                message: String::new(),
            },
            ServerError::UnknownTableException {
                message: String::new(),
            },
            ServerError::UnknownDbException {
                message: String::new(),
            },
            ServerError::UnknownPartitionException {
                message: String::new(),
            },
            ServerError::NoSuchLockException {
                message: String::new(),
            },
        ] {
            assert!(server(error).is_not_found());
        }

        // Message text, uncertainty, and an unclassified exception must not
        // change the typed classification.
        let textual = server(ServerError::MetaException {
            message: "table not found".to_owned(),
        });
        assert!(!textual.is_not_found());

        let unclassified = server(ServerError::Unknown {
            name: "NoSuchObjectException".to_owned(),
            message: "missing".to_owned(),
        });
        assert!(!unclassified.is_not_found());

        let uncertain = Error::from(UncertainOutcome::new(
            "get_table",
            server(ServerError::NoSuchObjectException {
                message: "missing".to_owned(),
            }),
        ));
        assert!(uncertain.is_uncertain());
        assert!(!uncertain.is_not_found());
    }

    #[test]
    fn already_exists_matches_only_the_typed_conflict_exceptions() {
        for error in [
            ServerError::AlreadyExistsException {
                message: String::new(),
            },
            ServerError::IndexAlreadyExistsException {
                message: String::new(),
            },
        ] {
            assert!(server(error).is_already_exists());
        }

        let textual = server(ServerError::MetaException {
            message: "already exists".to_owned(),
        });
        assert!(!textual.is_already_exists());

        let unclassified = server(ServerError::Unknown {
            name: "AlreadyExistsException".to_owned(),
            message: "already exists".to_owned(),
        });
        assert!(!unclassified.is_already_exists());
    }

    #[test]
    fn timeout_excludes_uncertain_and_configuration_failures() {
        let timeout = Error::from(TimeoutError::new(TimeoutStage::Connect, "connect"));
        assert!(timeout.is_timeout());
        assert!(!timeout.is_uncertain());

        let uncertain = Error::from(UncertainOutcome::new(
            "lock",
            TimeoutError::new(TimeoutStage::Write, "sending the request"),
        ));
        assert!(uncertain.is_uncertain());
        assert!(!uncertain.is_timeout());
        assert!(!uncertain.is_transport());

        let transport = Error::from(TransportError::new(
            TransportStage::Write,
            io::Error::new(io::ErrorKind::ConnectionReset, "connection reset"),
        ));
        assert!(transport.is_transport());
        assert!(!transport.is_uncertain());

        let config = Error::from(ConfigError::ZeroTimeout {
            field: "request_timeout",
        });
        assert!(config.is_config());
        assert!(!config.is_timeout());
        assert!(!config.is_transport());
        assert!(!config.is_uncertain());
    }

    #[test]
    fn unsupported_excludes_unknown_method_protocol_errors() {
        let unsupported = Error::from(Unsupported::new("catalog", "requires Hive 3.1.3"));
        assert!(unsupported.is_unsupported());
        assert_eq!(
            unsupported.unsupported().expect("payload").feature(),
            "catalog"
        );

        let unknown_method = Error::from(ProtocolError::application_exception(1, "unknown method"));
        assert!(unknown_method.is_protocol());
        assert!(!unknown_method.is_unsupported());
    }
}
