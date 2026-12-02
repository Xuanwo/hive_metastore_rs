//! Strongly-typed errors for the `hive_metastore` client.
//!
//! The error model keeps the failure categories that callers must handle
//! differently apart:
//!
//! - [`Error::Config`]: an invalid client, transport, or caller-supplied
//!   request that was rejected before any connection was attempted.
//! - [`Error::Transport`]: byte-level I/O failures on a connection.
//! - [`Error::Timeout`]: a deadline expired while an operation was in flight.
//! - [`Error::Protocol`]: a wire or RPC envelope violation.
//! - [`Error::Auth`]: authentication or SASL negotiation failure.
//! - [`Error::Tls`]: TLS configuration, handshake or certificate failure.
//! - [`Error::Server`]: a typed exception returned by the HMS server.
//! - [`Error::Unsupported`]: the requested behavior is not available on the
//!   connected HMS version or flavor.
//! - [`Error::UncertainOutcome`]: the connection failed after a request may
//!   have reached the server, so the server may or may not have executed it.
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
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The client, transport, or caller-supplied request is invalid.
    Config(ConfigError),
    /// A byte-level transport operation failed.
    Transport(TransportError),
    /// A timeout or deadline expired.
    Timeout(TimeoutError),
    /// The peer sent data that violates the wire or RPC protocol.
    Protocol(ProtocolError),
    /// Authentication or SASL negotiation failed.
    Auth(AuthError),
    /// TLS configuration or handshake failed.
    Tls(TlsError),
    /// The HMS server returned a typed exception.
    Server(ServerError),
    /// The requested behavior is not supported by the connected HMS.
    Unsupported(Unsupported),
    /// A request may have reached the server before the failure.
    UncertainOutcome(UncertainOutcome),
}

impl Error {
    /// Returns `true` when the failure happened after a write may have
    /// started, so the request outcome is unknown.
    ///
    /// This is a description of what happened, not a retry decision: callers
    /// must combine it with the RPC semantics and the remaining deadline.
    pub fn is_uncertain(&self) -> bool {
        matches!(self, Self::UncertainOutcome(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(err) => write!(f, "invalid configuration: {err}"),
            Self::Transport(err) => write!(f, "transport error: {err}"),
            Self::Timeout(err) => write!(f, "operation timed out: {err}"),
            Self::Protocol(err) => write!(f, "protocol error: {err}"),
            Self::Auth(err) => write!(f, "authentication error: {err}"),
            Self::Tls(err) => write!(f, "TLS error: {err}"),
            Self::Server(err) => write!(f, "HMS server error: {err}"),
            Self::Unsupported(err) => write!(f, "unsupported: {err}"),
            Self::UncertainOutcome(err) => write!(f, "uncertain outcome: {err}"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Config(err) => Some(err),
            Self::Transport(err) => Some(err),
            Self::Timeout(err) => Some(err),
            Self::Protocol(err) => Some(err),
            Self::Auth(err) => Some(err),
            Self::Tls(err) => Some(err),
            Self::Server(err) => Some(err),
            Self::Unsupported(err) => Some(err),
            Self::UncertainOutcome(err) => Some(err),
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
    /// TLS was enabled without a trusted root certificate.
    MissingTlsRoots,
    /// A client identity was configured without a certificate chain.
    MissingClientCertificate,
    /// SASL was requested on a transport configuration that does not select
    /// the SASL authentication mode.
    SaslAuthModeRequired,
    /// A transport configuration selects SASL, but the caller used the
    /// unauthenticated transport constructor.
    SaslHandshakeRequired,
    /// The SASL mechanism requires a confidential transport, but the
    /// connection is not protected by trusted TLS and the mechanism did not
    /// explicitly opt in to plaintext credentials.
    SaslRequiresTls,
    /// No HMS endpoint was configured.
    NoEndpoints,
    /// An HMS URI could not be parsed.
    InvalidEndpoint { uri: String, reason: String },
    /// A configured deadline was zero.
    ZeroTimeout { field: &'static str },
    /// A configured deadline cannot be represented as an `Instant`.
    TimeoutTooLarge { field: &'static str },
    /// The non-secure `set_ugi` identity is invalid.
    InvalidUgi { reason: String },
    /// A lock request is internally inconsistent and was rejected before
    /// connecting.
    ///
    /// Hive derives the actual lock scope from the level plus the supplied
    /// object names. A `TABLE` lock without a table name or a `PARTITION` lock
    /// without both the table and partition names cannot be validated safely,
    /// so the client rejects it locally instead of asking the server to lock a
    /// wider or unintended scope.
    InvalidLockRequest { reason: String },
    /// An alter-table conditional update is incomplete and was rejected before
    /// connecting.
    ///
    /// Hive checks `expectedParameterKey`/`Value` only when both are present.
    /// Sending only one side would silently downgrade the update to an
    /// unconditional alter.
    InvalidAlterTableCondition { reason: String },
    /// A catalog-scoped request cannot be routed safely.
    ///
    /// This covers an empty or delimiter-containing catalog name and an empty
    /// database name, which Hive's `@catalog#database` wire form would parse as
    /// a different request than the caller intended.
    InvalidCatalogRoute { reason: String },
    /// A partition batch mixes tables, databases, or catalogs.
    ///
    /// Hive's `add_partitions` and `alter_partitions` determine the target
    /// table from the first partition and ignore the rest. Sending a mixed
    /// batch would silently operate on the wrong table.
    InvalidPartitionBatch { reason: String },
    /// A column-statistics update is incomplete and was rejected before
    /// connecting.
    ///
    /// The Hive 4 transactional update RPCs accept exactly one statistics
    /// object, reject `needMerge`, and treat `writeId` plus
    /// `validWriteIdList` as one atomic precondition. Sending only one side
    /// would let HMS silently run without the intended snapshot check.
    InvalidColumnStatisticsRequest { reason: String },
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
                "the transport configuration selects SASL; connect through the SASL transport \
                 instead of the unauthenticated transport"
            ),
            Self::SaslRequiresTls => write!(
                f,
                "the SASL mechanism requires a confidential transport; configure trusted TLS or \
                 explicitly allow plaintext credentials"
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
    MetaException { message: String },
    /// `UnknownTableException`.
    UnknownTableException { message: String },
    /// `UnknownDBException`.
    UnknownDbException { message: String },
    /// `AlreadyExistsException`.
    AlreadyExistsException { message: String },
    /// `InvalidPartitionException`.
    InvalidPartitionException { message: String },
    /// `UnknownPartitionException`.
    UnknownPartitionException { message: String },
    /// `InvalidObjectException`.
    InvalidObjectException { message: String },
    /// `NoSuchObjectException`.
    NoSuchObjectException { message: String },
    /// `IndexAlreadyExistsException`.
    IndexAlreadyExistsException { message: String },
    /// `InvalidOperationException`.
    InvalidOperationException { message: String },
    /// `ConfigValSecurityException`.
    ConfigValSecurityException { message: String },
    /// `InvalidInputException`.
    InvalidInputException { message: String },
    /// `NoSuchTxnException`.
    NoSuchTxnException { message: String },
    /// `TxnAbortedException`.
    TxnAbortedException { message: String },
    /// `TxnOpenException`.
    TxnOpenException { message: String },
    /// `NoSuchLockException`.
    NoSuchLockException { message: String },
    /// A declared server exception this client does not model yet.
    Unknown { name: String, message: String },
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
#[derive(Debug)]
pub struct UncertainOutcome {
    operation: String,
    source: Box<dyn StdError + Send + Sync>,
}

impl UncertainOutcome {
    /// Creates an uncertain outcome for `operation` caused by `source`.
    pub fn new(
        operation: impl Into<String>,
        source: impl StdError + Send + Sync + 'static,
    ) -> Self {
        Self {
            operation: operation.into(),
            source: Box::new(source),
        }
    }

    /// Returns the operation whose outcome is unknown.
    pub fn operation(&self) -> &str {
        &self.operation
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
        Some(self.source.as_ref())
    }
}
