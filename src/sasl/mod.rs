//! Pure-Rust Thrift SASL (TSASL) client transport.
//!
//! Hadoop's Hive Metastore speaks the Thrift SASL framing protocol when
//! `hive.metastore.sasl.enabled` is on. This module implements the client
//! half of that protocol without any C or system SASL dependency:
//!
//! 1. The client sends `START` with the mechanism name.
//! 2. The client sends its initial response as `OK`, or as `COMPLETE` when
//!    the mechanism is already done (PLAIN).
//! 3. Both sides exchange `OK` challenges and responses until the client is
//!    complete. The final client token is sent as `COMPLETE` unless the server
//!    already completed the negotiation with its challenge.
//! 4. The server confirms with `COMPLETE`.
//! 5. Data messages use four-byte big-endian length framing. When the
//!    negotiated quality of protection is `auth-int` or `auth-conf`, each
//!    payload is protected with the mechanism's `wrap`/`unwrap` before it is
//!    framed.
//!
//! A handshake message is one status byte (`START`, `OK`, `BAD`, `ERROR`, or
//! `COMPLETE`), a four-byte big-endian payload length, and the payload. `BAD`
//! and `ERROR` carry a server message and fail the connection.
//!
//! # NoAuth
//!
//! `NoAuth` does not use this module at all. It uses the direct
//! [`Transport`](crate::transport::Transport) from the transport layer, which
//! never writes a TSASL status byte. [`SaslTransport::connect`] rejects a
//! [`TransportConfig`] that does not select
//! the SASL authentication mode instead of silently sending an unauthenticated
//! connection.
//!
//! # Extensibility
//!
//! [`SaslMechanismFactory`] creates one fresh [`SaslSession`] per connection.
//! The Kerberos companion crate and custom mechanisms implement these traits;
//! the core crate only ships [`PlainMechanism`].
//!
//! # PLAIN
//!
//! [`PlainMechanism`] sends the username and credential as the PLAIN initial
//! response. It requires a TLS transport by default; plaintext credentials are
//! only sent when the caller explicitly opts in with
//! [`PlainMechanism::with_allow_plaintext_credentials`]. A TLS transport is
//! one whose handshake completed with the configured roots and server name,
//! as reported by [`Transport::is_tls`](crate::transport::Transport::is_tls).
//!
//! # Blocking mechanisms
//!
//! A mechanism can report [`SaslMechanismFactory::blocking_io`] when session
//! creation or a token step performs blocking system calls, as Kerberos
//! GSSAPI does for credential acquisition and KDC exchanges. The transport
//! runs those three steps on Tokio's blocking pool, so they do not occupy an
//! async worker and a connection deadline can cancel the connection future
//! while the call finishes in the background. [`SaslConfig::max_blocking_tasks`]
//! bounds the number of outstanding calls per configuration, including calls
//! whose connection attempt already timed out, so retries cannot accumulate
//! unbounded work.
//!
//! # Buffer and frame caps
//!
//! [`SaslConfig::limits`] and [`SaslSession`] bound four independent sizes:
//! outgoing plaintext, outgoing protected, incoming wire, and incoming
//! plaintext. The transport applies the smaller config/session value in each
//! direction. This matters for GSSAPI, where RFC 4752 negotiates the maximum
//! output token each side can receive: a reply may legally unwrap to a larger
//! plaintext than the largest message this side is able to wrap. Incoming wire
//! lengths are checked before allocation, and a record that exceeds a cap
//! fails the connection.
//!
//! Handshake tokens use a separate [`SaslConfig::max_handshake_payload`] cap
//! (one MiB by default and as a hard ceiling), so a small application record
//! limit does not reject a large Kerberos ticket or PLAIN credential. Both
//! handshake directions are bounded before I/O or allocation.

mod plain;
#[cfg(test)]
mod tests;
mod transport;
#[cfg(feature = "__internal")]
pub(crate) use transport::fuzz_handshake_stream;

pub use plain::PlainMechanism;
pub use transport::{SaslSendError, SaslTransport};

use std::fmt;
use std::sync::Arc;

use tokio::sync::Semaphore;

use crate::error::{AuthError, AuthErrorKind, ConfigError, Error};
use crate::transport::{Framing, TransportConfig};

/// Default wire record limit.
///
/// This leaves room for one maximum-size wire message plus mechanism wrapping
/// overhead. A hostile or misconfigured peer cannot force an unbounded
/// allocation before the transport checks the configured limit.
const DEFAULT_MAX_FRAME_SIZE: usize = 128 * 1024 * 1024;

/// Default bound on concurrent blocking SASL setup tasks per client.
const DEFAULT_MAX_BLOCKING_TASKS: usize = 8;

/// Hard ceiling on one handshake payload.
///
/// Handshake tokens are small (Kerberos tickets, PLAIN credentials, digest
/// challenges); one MiB is far above any legitimate negotiation and keeps a
/// hostile server from allocating an arbitrary buffer before authentication
/// completes.
pub(crate) const HANDSHAKE_MAX_PAYLOAD: usize = 1024 * 1024;

/// The SASL quality of protection negotiated for a connection.
///
/// The variants are ordered from weakest to strongest. [`QopPolicy::AtLeast`]
/// uses that order when it enforces a minimum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[non_exhaustive]
pub enum Qop {
    /// Authentication only: data is not integrity or confidentiality
    /// protected.
    #[default]
    Auth,
    /// Authentication with integrity protection.
    AuthInt,
    /// Authentication with integrity and confidentiality protection.
    AuthConf,
}

impl Qop {
    /// Returns the SASL name of this quality of protection.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::AuthInt => "auth-int",
            Self::AuthConf => "auth-conf",
        }
    }
}

impl fmt::Display for Qop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The minimum quality of protection a connection must negotiate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum QopPolicy {
    /// Accept the quality of protection chosen by the mechanism.
    #[default]
    AllowNegotiated,
    /// Require at least this quality of protection.
    ///
    /// The check runs after the handshake, before any business message is
    /// sent. A weaker negotiation fails with
    /// [`AuthErrorKind::QualityOfProtection`].
    AtLeast(Qop),
}

impl QopPolicy {
    pub(crate) fn check(self, negotiated: Qop) -> Result<(), Error> {
        match self {
            Self::AllowNegotiated => Ok(()),
            Self::AtLeast(required) if negotiated >= required => Ok(()),
            Self::AtLeast(required) => Err(Error::from(AuthError::new(
                AuthErrorKind::QualityOfProtection,
                format!(
                    "the SASL mechanism negotiated `{negotiated}`, but the connection requires \
                     at least `{required}`"
                ),
            ))),
        }
    }
}

/// Directional byte limits for one SASL connection.
///
/// The four limits are independent because SASL protection is not symmetric.
/// RFC 4752, for example, negotiates the maximum `output_token` each side can
/// receive: the peer's advertised value bounds outbound protected records,
/// while the value we advertise bounds inbound records. Wrapping also changes
/// the plaintext-to-protected size by a mechanism-specific amount, so one
/// direction can accept a larger plaintext than the other can wrap.
///
/// A [`SaslConfig`] supplies application policy limits; a [`SaslSession`]
/// supplies mechanism and negotiation limits. The transport applies the
/// smaller value in each direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SaslLimits {
    max_outgoing_plaintext: usize,
    max_outgoing_protected: usize,
    max_incoming_wire: usize,
    max_incoming_plaintext: usize,
}

impl SaslLimits {
    /// Creates directional limits.
    ///
    /// Each value is clamped to `i32::MAX`, the largest record the signed
    /// four-byte SASL length prefix can describe.
    pub fn new(
        max_outgoing_plaintext: usize,
        max_outgoing_protected: usize,
        max_incoming_wire: usize,
        max_incoming_plaintext: usize,
    ) -> Self {
        Self {
            max_outgoing_plaintext: clamp_limit(max_outgoing_plaintext),
            max_outgoing_protected: clamp_limit(max_outgoing_protected),
            max_incoming_wire: clamp_limit(max_incoming_wire),
            max_incoming_plaintext: clamp_limit(max_incoming_plaintext),
        }
    }

    /// Creates limits with the same value in all four directions.
    pub fn symmetric(max: usize) -> Self {
        Self::new(max, max, max, max)
    }

    /// Returns the largest outbound plaintext message.
    pub const fn max_outgoing_plaintext(&self) -> usize {
        self.max_outgoing_plaintext
    }

    /// Returns the largest protected record this side may emit.
    pub const fn max_outgoing_protected(&self) -> usize {
        self.max_outgoing_protected
    }

    /// Returns the largest protected record this side may receive.
    pub const fn max_incoming_wire(&self) -> usize {
        self.max_incoming_wire
    }

    /// Returns the largest plaintext this side may restore from one record.
    pub const fn max_incoming_plaintext(&self) -> usize {
        self.max_incoming_plaintext
    }

    /// Sets the largest outbound plaintext message.
    pub fn with_max_outgoing_plaintext(mut self, max: usize) -> Self {
        self.max_outgoing_plaintext = clamp_limit(max);
        self
    }

    /// Sets the largest protected record this side may emit.
    pub fn with_max_outgoing_protected(mut self, max: usize) -> Self {
        self.max_outgoing_protected = clamp_limit(max);
        self
    }

    /// Sets the largest protected record this side may receive.
    pub fn with_max_incoming_wire(mut self, max: usize) -> Self {
        self.max_incoming_wire = clamp_limit(max);
        self
    }

    /// Sets the largest plaintext this side may restore from one record.
    pub fn with_max_incoming_plaintext(mut self, max: usize) -> Self {
        self.max_incoming_plaintext = clamp_limit(max);
        self
    }

    pub(crate) fn has_zero_limit(&self) -> bool {
        self.max_outgoing_plaintext == 0
            || self.max_outgoing_protected == 0
            || self.max_incoming_wire == 0
            || self.max_incoming_plaintext == 0
    }
}

impl Default for SaslLimits {
    fn default() -> Self {
        Self::symmetric(DEFAULT_MAX_FRAME_SIZE)
    }
}

impl fmt::Display for SaslLimits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "out-plaintext={} out-protected={} in-wire={} in-plaintext={}",
            self.max_outgoing_plaintext,
            self.max_outgoing_protected,
            self.max_incoming_wire,
            self.max_incoming_plaintext
        )
    }
}

fn clamp_limit(limit: usize) -> usize {
    limit.min(i32::MAX as usize)
}

/// The confidentiality of a byte stream handed to [`SaslTransport::over_io`].
///
/// `Confidential` means the caller has completed TLS (or an equivalent
/// authenticated encryption layer). It is not a hint: mechanisms such as PLAIN
/// use it to decide whether credentials may cross the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkSecurity {
    /// Unprotected bytes, such as a plain TCP connection.
    Plaintext,
    /// A verified TLS connection or an equivalent confidential channel.
    Confidential,
}

impl LinkSecurity {
    pub(crate) fn is_confidential(self) -> bool {
        matches!(self, Self::Confidential)
    }
}

/// The per-connection inputs available when a mechanism creates a session.
///
/// The core owns the configured [`QopPolicy`] so a mechanism cannot carry a
/// second, conflicting policy. The same value is used to validate static
/// configuration before connecting and to select the security layer during
/// the handshake.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct SaslSessionContext<'a> {
    host: &'a str,
    qop_policy: QopPolicy,
}

impl<'a> SaslSessionContext<'a> {
    /// Creates a context for one endpoint.
    ///
    /// `host` is the unbracketed endpoint host, before TLS server-name or SASL
    /// service-principal expansion.
    pub fn new(host: &'a str, qop_policy: QopPolicy) -> Self {
        Self { host, qop_policy }
    }

    /// Returns the unbracketed endpoint host for this connection.
    pub fn host(&self) -> &'a str {
        self.host
    }

    /// Returns the quality-of-protection policy configured on [`SaslConfig`].
    pub fn qop_policy(&self) -> QopPolicy {
        self.qop_policy
    }
}

/// Creates an independent SASL session for each connection.
///
/// A factory is shared by all connections of a client. Implementations must
/// therefore keep per-connection negotiation state in the returned
/// [`SaslSession`], never in the factory itself.
pub trait SaslMechanismFactory: Send + Sync {
    /// Returns the IANA mechanism name sent in the `START` message.
    fn mechanism_name(&self) -> &str;

    /// Returns a stable, non-secret description of the authenticated identity.
    ///
    /// Connection pools use it to avoid sharing connections between
    /// identities. Implementations must not include passwords, tokens, or
    /// other secrets. The default is the mechanism name.
    fn identity(&self) -> String {
        self.mechanism_name().to_owned()
    }

    /// Returns whether this mechanism must run over a confidential transport.
    ///
    /// PLAIN returns `true` unless the caller explicitly allowed plaintext
    /// credentials. [`SaslTransport::connect`] checks this before the TCP
    /// connection is opened, and [`SaslTransport::handshake`] checks it before
    /// writing the first handshake byte.
    fn requires_confidential_transport(&self) -> bool {
        false
    }

    /// Returns whether session creation and handshake steps perform blocking
    /// system calls.
    ///
    /// Kerberos GSSAPI is the canonical example: it may read a keytab or
    /// credential cache and contact a KDC. When this returns `true`, the
    /// transport runs [`SaslMechanismFactory::create_session`],
    /// [`SaslSession::initial_response`], and
    /// [`SaslSession::evaluate_challenge`] on Tokio's blocking pool instead of
    /// an async worker. The number of outstanding blocking calls is bounded by
    /// [`SaslConfig::max_blocking_tasks`], so a cancelled connection cannot
    /// leave unbounded work behind on retries.
    ///
    /// The default is `false`; pure-Rust mechanisms such as PLAIN do not need
    /// the blocking pool.
    fn blocking_io(&self) -> bool {
        false
    }

    /// Validates configuration that is known before any connection is opened.
    ///
    /// The default accepts every configuration. Mechanisms with statically
    /// checkable inputs, such as non-empty PLAIN credentials, override this so
    /// client building and a direct [`SaslTransport::connect`] can reject an
    /// invalid configuration before any socket is opened. `qop_policy` is the
    /// same policy carried by [`SaslConfig`] and later enforced after the
    /// handshake; PLAIN uses it to reject a policy that its `auth`-only
    /// negotiation can never satisfy. This method must not perform I/O or
    /// inspect the peer or endpoint.
    fn validate_config(&self, qop_policy: QopPolicy) -> Result<(), Error> {
        let _ = qop_policy;
        Ok(())
    }

    /// Returns the smallest handshake payload limit this configured mechanism
    /// needs, when it is statically known.
    ///
    /// The value is a size, never payload bytes or credentials. PLAIN returns
    /// the exact initial-response size; mechanisms that build tokens
    /// dynamically, such as Kerberos GSSAPI, return `None` and leave the size
    /// check to the handshake. Implementations must not perform I/O or create a
    /// session.
    fn required_handshake_payload(&self) -> Option<usize> {
        None
    }

    /// Creates a fresh session for one connection.
    ///
    /// The context carries the unbracketed endpoint host and the configured
    /// [`QopPolicy`]. Mechanisms that expand `_HOST` use the host; others can
    /// ignore it. The policy is the same value already passed to
    /// [`SaslMechanismFactory::validate_config`], so implementations should not
    /// keep a second policy on the factory.
    ///
    /// When [`SaslMechanismFactory::blocking_io`] returns `true`, the
    /// transport calls this method on Tokio's blocking pool. Implementations
    /// must therefore keep per-session state in the returned session and must
    /// not assume they run on an async worker thread.
    fn create_session(&self, ctx: &SaslSessionContext<'_>) -> Result<Box<dyn SaslSession>, Error>;
}

/// One connection's SASL mechanism state.
///
/// The transport creates a new session through
/// [`SaslMechanismFactory::create_session`] for every connection, so a
/// session never observes the state of another connection. Methods return
/// [`AuthError`] for negotiation, challenge, QOP, and message-protection
/// failures.
///
/// The directional limits below are consulted for `auth-int` and `auth-conf`,
/// where records are wrapped. `auth` does not wrap, so its only bounds are the
/// configured transport limits.
pub trait SaslSession: Send {
    /// Returns the initial response sent after the `START` message.
    ///
    /// Returning an empty vector sends an empty initial response. When the
    /// mechanism becomes complete while producing it (PLAIN does), the
    /// transport sends it with the `COMPLETE` status.
    fn initial_response(&mut self) -> Result<Vec<u8>, Error>;

    /// Processes one server challenge and returns the next client token.
    ///
    /// The final client token is returned from this method with
    /// [`SaslSession::is_complete`] returning `true`; the transport sends it
    /// as `COMPLETE`.
    fn evaluate_challenge(&mut self, challenge: &[u8]) -> Result<Vec<u8>, Error>;

    /// Returns whether the client side of the negotiation is complete.
    fn is_complete(&self) -> bool;

    /// Returns the quality of protection negotiated by the mechanism.
    ///
    /// The transport calls this once after the handshake completes and
    /// enforces the configured [`QopPolicy`].
    fn negotiated_qop(&self) -> Result<Qop, Error>;

    /// Returns the largest outbound plaintext message this session can wrap.
    ///
    /// For GSSAPI this is derived from the peer's RFC 4752 receive limit with
    /// `GSS_Wrap_size_limit`, so it can be smaller than
    /// [`SaslSession::max_incoming_plaintext`]. The transport takes the smaller
    /// of this value and the configured outbound plaintext limit. The default
    /// imposes no mechanism cap.
    fn max_outgoing_plaintext(&self) -> usize {
        usize::MAX
    }

    /// Returns the largest protected record this session may emit.
    ///
    /// For GSSAPI this is the peer's advertised maximum `output_token` from
    /// RFC 4752. The transport takes the smaller of this value and the
    /// configured outbound protected limit. The default imposes no mechanism
    /// cap.
    fn max_outgoing_protected(&self) -> usize {
        usize::MAX
    }

    /// Returns the largest protected record this session may receive.
    ///
    /// For GSSAPI this is the maximum `output_token` we advertised to the peer
    /// during RFC 4752 negotiation. It bounds the wire length before any
    /// allocation. The default imposes no mechanism cap.
    fn max_incoming_wire(&self) -> usize {
        usize::MAX
    }

    /// Returns the largest plaintext this session may restore from one record.
    ///
    /// This is deliberately independent of
    /// [`SaslSession::max_outgoing_plaintext`]: if the peer may send larger
    /// protected records than this side can produce, the unwrapped plaintext
    /// may be larger than what this side can wrap. The default imposes no
    /// mechanism cap.
    fn max_incoming_plaintext(&self) -> usize {
        usize::MAX
    }

    /// Protects one outbound message for `auth-int` or `auth-conf`.
    ///
    /// This is only called when [`SaslSession::negotiated_qop`] returned
    /// something stronger than [`Qop::Auth`].
    fn wrap(&mut self, _message: &[u8]) -> Result<Vec<u8>, Error> {
        Err(message_protection_error(
            "the SASL mechanism does not implement message wrapping",
        ))
    }

    /// Restores one inbound message for `auth-int` or `auth-conf`.
    ///
    /// This is only called when [`SaslSession::negotiated_qop`] returned
    /// something stronger than [`Qop::Auth`].
    fn unwrap(&mut self, _message: &[u8]) -> Result<Vec<u8>, Error> {
        Err(message_protection_error(
            "the SASL mechanism does not implement message unwrapping",
        ))
    }
}

pub(crate) fn message_protection_error(message: impl Into<String>) -> Error {
    Error::from(AuthError::new(AuthErrorKind::MessageProtection, message))
}

/// A validated SASL configuration shared by every connection of a client.
///
/// The configuration owns the mechanism factory, the minimum quality of
/// protection, the directional data limits, and the handshake payload cap.
/// It is cheap to clone because the factory is shared; every connection still
/// gets its own session.
#[derive(Clone)]
pub struct SaslConfig {
    factory: Arc<dyn SaslMechanismFactory>,
    qop_policy: QopPolicy,
    limits: SaslLimits,
    max_handshake_payload: usize,
    max_blocking_tasks: usize,
    blocking_limit: Arc<Semaphore>,
}

impl SaslConfig {
    /// Creates a configuration from an owned mechanism factory.
    pub fn new(factory: impl SaslMechanismFactory + 'static) -> Self {
        Self::from_shared(Arc::new(factory))
    }

    /// Creates a configuration from a shared mechanism factory.
    pub fn from_shared(factory: Arc<dyn SaslMechanismFactory>) -> Self {
        Self {
            factory,
            qop_policy: QopPolicy::default(),
            limits: SaslLimits::default(),
            max_handshake_payload: HANDSHAKE_MAX_PAYLOAD,
            max_blocking_tasks: DEFAULT_MAX_BLOCKING_TASKS,
            blocking_limit: Arc::new(Semaphore::new(DEFAULT_MAX_BLOCKING_TASKS)),
        }
    }

    /// Sets the minimum negotiated quality of protection.
    pub fn with_qop_policy(mut self, policy: QopPolicy) -> Self {
        self.qop_policy = policy;
        self
    }

    /// Sets all four directional limits and the handshake payload cap to the
    /// same value.
    ///
    /// This is a convenient starting point for peers whose protection is
    /// symmetric. Use [`SaslConfig::with_limits`] and
    /// [`SaslConfig::with_max_handshake_payload`] when those policies differ.
    /// Each data value is clamped to `i32::MAX` and the handshake value to the
    /// one MiB hard ceiling; zero is rejected when a client is built or a
    /// connection is opened.
    pub fn with_max_frame_size(mut self, max_frame_size: usize) -> Self {
        self.limits = SaslLimits::symmetric(max_frame_size);
        self.max_handshake_payload = max_frame_size.min(HANDSHAKE_MAX_PAYLOAD);
        self
    }

    /// Sets the directional data limits.
    ///
    /// This does not change the handshake payload cap; use
    /// [`SaslConfig::with_max_handshake_payload`] for that. The default
    /// handshake cap is one MiB, which is also the hard ceiling.
    pub fn with_limits(mut self, limits: SaslLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Sets the maximum payload of one handshake message.
    ///
    /// Values above the one MiB hard ceiling are clamped. Zero is rejected
    /// when a client is built or a connection is opened, and a value smaller
    /// than the mechanism name or a statically known handshake payload is
    /// rejected at the same point. Handshake limits are separate from data
    /// record limits so a small post-authentication record cap does not reject
    /// a large Kerberos ticket or PLAIN credential.
    pub fn with_max_handshake_payload(mut self, max_handshake_payload: usize) -> Self {
        self.max_handshake_payload = max_handshake_payload.min(HANDSHAKE_MAX_PAYLOAD);
        self
    }

    /// Sets how many blocking SASL setup tasks one client may run at once.
    ///
    /// Only mechanisms whose [`SaslMechanismFactory::blocking_io`] returns
    /// `true` use this pool. A permit is held until the blocking call really
    /// finishes, even when the connection future was cancelled by a deadline;
    /// retries therefore wait for capacity instead of accumulating unbounded
    /// work. The valid range is `1..=Semaphore::MAX_PERMITS`; zero is treated
    /// as one and values above the semaphore maximum are clamped to that
    /// maximum.
    pub fn with_max_blocking_tasks(mut self, max_blocking_tasks: usize) -> Self {
        let max_blocking_tasks = max_blocking_tasks.clamp(1, Semaphore::MAX_PERMITS);
        self.max_blocking_tasks = max_blocking_tasks;
        self.blocking_limit = Arc::new(Semaphore::new(max_blocking_tasks));
        self
    }

    /// Returns the blocking SASL setup concurrency limit.
    pub fn max_blocking_tasks(&self) -> usize {
        self.max_blocking_tasks
    }

    /// Returns the mechanism name sent in the `START` message.
    pub fn mechanism_name(&self) -> &str {
        self.factory.mechanism_name()
    }

    /// Returns the non-secret identity discriminator for connection pooling.
    pub fn identity(&self) -> String {
        self.factory.identity()
    }

    /// Returns the configured quality-of-protection policy.
    pub fn qop_policy(&self) -> QopPolicy {
        self.qop_policy
    }

    /// Returns whether the mechanism requires a confidential transport.
    pub fn requires_confidential_transport(&self) -> bool {
        self.factory.requires_confidential_transport()
    }

    /// Returns the configured directional data limits.
    ///
    /// The transport applies the smaller of these and the session limits in
    /// each direction.
    pub fn limits(&self) -> SaslLimits {
        self.limits
    }

    /// Returns the configured handshake payload cap.
    pub fn max_handshake_payload(&self) -> usize {
        self.max_handshake_payload
    }

    pub(crate) fn factory(&self) -> &dyn SaslMechanismFactory {
        self.factory.as_ref()
    }

    pub(crate) fn shared_factory(&self) -> Arc<dyn SaslMechanismFactory> {
        self.factory.clone()
    }

    pub(crate) fn blocking_io(&self) -> bool {
        self.factory.blocking_io()
    }

    pub(crate) fn blocking_limit(&self) -> Arc<Semaphore> {
        self.blocking_limit.clone()
    }

    /// Validates every SASL value that is known before a connection is
    /// opened.
    ///
    /// The client builder and the direct SASL entry points call this so the
    /// same static policy applies everywhere. The checks cover the
    /// configured limits, the mechanism name, and mechanism-specific
    /// configuration through [`SaslMechanismFactory::validate_config`]. Peer
    /// negotiation and per-connection session state stay at handshake time.
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.limits.has_zero_limit() || self.max_handshake_payload == 0 {
            return Err(Error::from(ConfigError::ZeroMaxFrameSize));
        }
        let mechanism = self.mechanism_name();
        validate_mechanism_name(mechanism)?;
        let static_payload = self
            .factory
            .required_handshake_payload()
            .unwrap_or(mechanism.len());
        let required = static_payload.max(mechanism.len());
        if required > self.max_handshake_payload {
            return Err(Error::from(ConfigError::SaslHandshakeLimitTooSmall {
                mechanism: mechanism.to_owned(),
                required,
                limit: self.max_handshake_payload,
            }));
        }
        self.factory.validate_config(self.qop_policy)
    }
}

/// Validates the static SASL and transport policy shared by clients and the
/// direct SASL transport.
///
/// This covers settings that are known before any connection is opened: the
/// SASL configuration itself, the mutual exclusion with the plain framed
/// transport, and the mechanism's confidentiality requirement. It does not
/// inspect the peer; server verification and per-connection state stay at
/// handshake time.
pub(crate) fn validate_transport_policy(
    transport: &TransportConfig,
    sasl: &SaslConfig,
) -> Result<(), Error> {
    sasl.validate()?;
    if transport.framing() == Framing::Framed {
        return Err(Error::from(ConfigError::SaslWithFramedTransport));
    }
    if sasl.requires_confidential_transport() && !transport.is_confidential() {
        return Err(Error::from(ConfigError::SaslRequiresTls));
    }
    Ok(())
}

/// Validates an IANA SASL mechanism name for the TSASL `START` message.
pub(crate) fn validate_mechanism_name(name: &str) -> Result<(), Error> {
    if name.is_empty() {
        return Err(Error::from(AuthError::new(
            AuthErrorKind::UnsupportedMechanism,
            "the SASL mechanism name is empty",
        )));
    }
    if name.len() > 255 || !name.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Error::from(AuthError::new(
            AuthErrorKind::UnsupportedMechanism,
            format!("`{name}` is not a valid SASL mechanism name"),
        )));
    }
    Ok(())
}

impl fmt::Debug for SaslConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaslConfig")
            .field("mechanism", &self.mechanism_name())
            .field("identity", &self.identity())
            .field("qop_policy", &self.qop_policy)
            .field("limits", &self.limits)
            .field("max_handshake_payload", &self.max_handshake_payload)
            .field("max_blocking_tasks", &self.max_blocking_tasks)
            .finish()
    }
}
