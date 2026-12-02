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
//! [`TransportConfig`](crate::transport::TransportConfig) that does not select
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
//! # Buffer and frame caps
//!
//! [`SaslConfig::max_frame_size`] caps the wire size of one protected data
//! record and, together with a one MiB hard ceiling, one handshake payload.
//! A mechanism can impose a smaller plaintext cap through
//! [`SaslSession::max_frame_size`]. Incoming lengths are checked before any
//! allocation, and a record that exceeds a cap fails the connection.

mod plain;
#[cfg(test)]
mod tests;
mod transport;

pub use plain::PlainMechanism;
pub use transport::SaslTransport;

use std::fmt;
use std::sync::Arc;

use crate::error::{AuthError, AuthErrorKind, ConfigError, Error};

/// Default wire record limit.
///
/// This leaves room for one maximum-size wire message plus mechanism wrapping
/// overhead. A hostile or misconfigured peer cannot force an unbounded
/// allocation before the transport checks the configured limit.
const DEFAULT_MAX_FRAME_SIZE: usize = 128 * 1024 * 1024;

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
            Self::AtLeast(required) => Err(Error::Auth(AuthError::new(
                AuthErrorKind::QualityOfProtection,
                format!(
                    "the SASL mechanism negotiated `{negotiated}`, but the connection requires \
                     at least `{required}`"
                ),
            ))),
        }
    }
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

    /// Creates a fresh session for one connection.
    ///
    /// `host` is the unbracketed host of the endpoint this connection is
    /// being made to. Mechanisms that expand `_HOST` use it; others can
    /// ignore it.
    fn create_session(&self, host: &str) -> Result<Box<dyn SaslSession>, Error>;
}

/// One connection's SASL mechanism state.
///
/// The transport creates a new session through
/// [`SaslMechanismFactory::create_session`] for every connection, so a
/// session never observes the state of another connection. Methods return
/// [`Error::Auth`] for negotiation, challenge, QOP, and message-protection
/// failures.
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

    /// Returns the largest plaintext message this mechanism can protect.
    ///
    /// The effective plaintext limit is this value capped by
    /// [`SaslConfig::max_frame_size`]. The default imposes no mechanism cap.
    fn max_frame_size(&self) -> usize {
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
    Error::Auth(AuthError::new(AuthErrorKind::MessageProtection, message))
}

/// A validated SASL configuration shared by every connection of a client.
///
/// The configuration owns the mechanism factory, the minimum quality of
/// protection, and the frame limit. It is cheap to clone because the factory
/// is shared; every connection still gets its own session.
#[derive(Clone)]
pub struct SaslConfig {
    factory: Arc<dyn SaslMechanismFactory>,
    qop_policy: QopPolicy,
    max_frame_size: usize,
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
            max_frame_size: DEFAULT_MAX_FRAME_SIZE,
        }
    }

    /// Sets the minimum negotiated quality of protection.
    pub fn with_qop_policy(mut self, policy: QopPolicy) -> Self {
        self.qop_policy = policy;
        self
    }

    /// Sets the maximum wire size of one protected data record.
    ///
    /// The default is 128 MiB. This also caps one handshake payload together
    /// with a one MiB hard ceiling. Values above `i32::MAX` are clamped to the
    /// largest record the signed four-byte length prefix can describe. Zero is
    /// rejected when a connection is opened.
    pub fn with_max_frame_size(mut self, max_frame_size: usize) -> Self {
        self.max_frame_size = max_frame_size.min(i32::MAX as usize);
        self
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

    /// Returns the configured maximum wire record size.
    pub fn max_frame_size(&self) -> usize {
        self.max_frame_size
    }

    pub(crate) fn factory(&self) -> &dyn SaslMechanismFactory {
        self.factory.as_ref()
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.max_frame_size == 0 {
            return Err(Error::Config(ConfigError::ZeroMaxFrameSize));
        }
        Ok(())
    }
}

impl fmt::Debug for SaslConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaslConfig")
            .field("mechanism", &self.mechanism_name())
            .field("identity", &self.identity())
            .field("qop_policy", &self.qop_policy)
            .field("max_frame_size", &self.max_frame_size)
            .finish()
    }
}
