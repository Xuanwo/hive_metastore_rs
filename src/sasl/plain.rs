//! The built-in SASL `PLAIN` mechanism.

use std::fmt;

use super::{Qop, QopPolicy, SaslMechanismFactory, SaslSession, SaslSessionContext};
use crate::error::{AuthError, AuthErrorKind, Error};

/// The SASL `PLAIN` mechanism (RFC 4616).
///
/// The initial response is `[authorization-id] NUL username NUL credential`. PLAIN
/// provides authentication only, so the negotiated quality of protection is
/// always [`Qop::Auth`].
///
/// Credentials cross the wire in the clear, so this mechanism refuses to run
/// over a non-TLS connection unless the caller explicitly opts in with
/// [`PlainMechanism::with_allow_plaintext_credentials`]. The opt-in exists for
/// local test fixtures; production Hive deployments with PLAIN must configure
/// trusted TLS.
///
/// The factory does not store the initial response: every connection gets a
/// fresh session with its own response buffer.
pub struct PlainMechanism {
    username: String,
    credential: String,
    authorization_id: Option<String>,
    allow_plaintext_credentials: bool,
}

impl PlainMechanism {
    /// Creates a PLAIN mechanism for `username` and `credential`.
    ///
    /// The mechanism requires a TLS transport by default.
    pub fn new(username: impl Into<String>, credential: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            credential: credential.into(),
            authorization_id: None,
            allow_plaintext_credentials: false,
        }
    }

    /// Sets the optional authorization identity.
    ///
    /// An empty string is normalized to no authorization identity, which is
    /// the common case where the authentication identity acts as itself.
    pub fn with_authorization_id(mut self, authorization_id: impl Into<String>) -> Self {
        let authorization_id = authorization_id.into();
        self.authorization_id = if authorization_id.is_empty() {
            None
        } else {
            Some(authorization_id)
        };
        self
    }

    /// Allows PLAIN credentials to cross a plaintext transport.
    ///
    /// This is unsafe against network attackers. It exists for loopback test
    /// fixtures and explicitly trusted links; leave it `false` in production.
    pub fn with_allow_plaintext_credentials(mut self, allow: bool) -> Self {
        self.allow_plaintext_credentials = allow;
        self
    }

    /// Returns the exact RFC 4616 initial-response size.
    fn initial_response_len(&self) -> usize {
        self.authorization_id.as_ref().map_or(0, String::len)
            + self.username.len()
            + self.credential.len()
            + 2
    }

    /// Validates the PLAIN credentials that will be sent on the connection.
    ///
    /// This is the same check that session creation performs, evaluated
    /// before a client is built or a direct [`SaslTransport`] dials.
    ///
    /// [`SaslTransport`]: crate::sasl::SaslTransport
    fn validate_credentials(&self) -> Result<(), Error> {
        if self.username.is_empty() {
            return Err(identity_error("PLAIN requires a non-empty username"));
        }
        check_component("username", &self.username)?;
        check_component("credential", &self.credential)?;
        if let Some(authorization_id) = &self.authorization_id {
            check_component("authorization id", authorization_id)?;
        }
        Ok(())
    }

    /// Rejects a policy that PLAIN's fixed `auth` negotiation cannot satisfy.
    ///
    /// Checking this before connecting avoids sending credentials on the wire
    /// only to fail after the handshake.
    fn validate_qop_policy(&self, qop_policy: QopPolicy) -> Result<(), Error> {
        match qop_policy {
            QopPolicy::AllowNegotiated | QopPolicy::AtLeast(Qop::Auth) => Ok(()),
            QopPolicy::AtLeast(required) => Err(Error::from(AuthError::new(
                AuthErrorKind::QualityOfProtection,
                format!(
                    "PLAIN only provides `auth`, but the connection requires at least `{required}`"
                ),
            ))),
        }
    }
}

impl fmt::Debug for PlainMechanism {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlainMechanism")
            .field("username", &self.username)
            .field("authorization_id", &self.authorization_id)
            .field(
                "allow_plaintext_credentials",
                &self.allow_plaintext_credentials,
            )
            .field("credential", &"<redacted>")
            .finish()
    }
}

impl SaslMechanismFactory for PlainMechanism {
    fn mechanism_name(&self) -> &str {
        "PLAIN"
    }

    fn identity(&self) -> String {
        // Length-prefix the authorization identity so distinct (authzid,
        // username) pairs cannot collide when either value contains `:`.
        let authorization_id = self.authorization_id.as_deref().unwrap_or("");
        format!(
            "PLAIN:{}:{}:{}",
            authorization_id.len(),
            authorization_id,
            self.username
        )
    }

    fn requires_confidential_transport(&self) -> bool {
        !self.allow_plaintext_credentials
    }

    fn validate_config(&self, qop_policy: QopPolicy) -> Result<(), Error> {
        self.validate_credentials()?;
        self.validate_qop_policy(qop_policy)
    }

    fn required_handshake_payload(&self) -> Option<usize> {
        // `[authorization-id] NUL username NUL credential`. Only the size is
        // exposed, never the response bytes.
        Some(self.initial_response_len())
    }

    fn create_session(&self, ctx: &SaslSessionContext<'_>) -> Result<Box<dyn SaslSession>, Error> {
        self.validate_config(ctx.qop_policy())?;

        let mut response = Vec::with_capacity(self.initial_response_len());
        if let Some(authorization_id) = &self.authorization_id {
            response.extend_from_slice(authorization_id.as_bytes());
        }
        response.push(0);
        response.extend_from_slice(self.username.as_bytes());
        response.push(0);
        response.extend_from_slice(self.credential.as_bytes());

        Ok(Box::new(PlainSession {
            response,
            complete: false,
        }))
    }
}

/// Rejects a value that would inject an extra PLAIN field separator.
fn check_component(name: &str, value: &str) -> Result<(), Error> {
    if value.as_bytes().contains(&0) {
        return Err(identity_error(format!(
            "the PLAIN {name} must not contain a NUL byte"
        )));
    }
    Ok(())
}

fn identity_error(message: impl Into<String>) -> Error {
    Error::from(AuthError::new(AuthErrorKind::Identity, message))
}

struct PlainSession {
    response: Vec<u8>,
    complete: bool,
}

impl SaslSession for PlainSession {
    fn initial_response(&mut self) -> Result<Vec<u8>, Error> {
        if self.complete {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::Negotiation,
                "the PLAIN initial response was requested more than once",
            )));
        }
        self.complete = true;
        // The response contains the credential; release it as soon as the
        // transport has written it instead of keeping it for the connection
        // lifetime.
        Ok(std::mem::take(&mut self.response))
    }

    fn evaluate_challenge(&mut self, _challenge: &[u8]) -> Result<Vec<u8>, Error> {
        Err(Error::from(AuthError::new(
            AuthErrorKind::Challenge,
            "PLAIN completes with the initial response and has no challenge round",
        )))
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn negotiated_qop(&self) -> Result<Qop, Error> {
        Ok(Qop::Auth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_context() -> SaslSessionContext<'static> {
        SaslSessionContext::new("localhost", QopPolicy::AllowNegotiated)
    }

    #[test]
    fn initial_response_has_the_rfc_4616_shape() {
        let mechanism = PlainMechanism::new("alice", "secret");
        let mut session = mechanism.create_session(&session_context()).unwrap();
        assert_eq!(
            session.initial_response().unwrap(),
            b"\0alice\0secret".to_vec()
        );
        assert!(session.is_complete());
        assert_eq!(session.negotiated_qop().unwrap(), Qop::Auth);
    }

    #[test]
    fn authorization_identity_precedes_the_username() {
        let mechanism = PlainMechanism::new("alice", "secret").with_authorization_id("admin");
        let mut session = mechanism.create_session(&session_context()).unwrap();
        assert_eq!(
            session.initial_response().unwrap(),
            b"admin\0alice\0secret".to_vec()
        );
    }

    #[test]
    fn nul_bytes_are_rejected_before_a_response_is_built() {
        let mechanism = PlainMechanism::new("ali\0ce", "secret");
        let err = match mechanism.create_session(&session_context()) {
            Ok(_) => panic!("a NUL byte must be rejected"),
            Err(err) => err,
        };
        assert!(matches!(
            err.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Identity
        ));
    }

    #[test]
    fn qop_policies_stronger_than_auth_are_rejected() {
        for required in [Qop::AuthInt, Qop::AuthConf] {
            let mechanism = PlainMechanism::new("alice", "secret");
            let error = mechanism
                .validate_config(QopPolicy::AtLeast(required))
                .expect_err("PLAIN cannot provide integrity or confidentiality");
            assert!(matches!(
                error.auth_error(),
                Some(auth) if auth.kind() == AuthErrorKind::QualityOfProtection
            ));
        }
        assert!(
            PlainMechanism::new("alice", "secret")
                .validate_config(QopPolicy::AtLeast(Qop::Auth))
                .is_ok()
        );
    }

    #[test]
    fn debug_output_redacts_the_credential() {
        let mechanism = PlainMechanism::new("alice", "very-secret");
        let debug = format!("{mechanism:?}");
        assert!(debug.contains("alice"));
        assert!(!debug.contains("very-secret"));
    }

    #[test]
    fn tls_is_required_by_default() {
        assert!(PlainMechanism::new("alice", "secret").requires_confidential_transport());
        assert!(
            !PlainMechanism::new("alice", "secret")
                .with_allow_plaintext_credentials(true)
                .requires_confidential_transport()
        );
    }

    #[test]
    fn identity_separates_authorization_and_username_unambiguously() {
        let first = PlainMechanism::new("b:c", "secret").with_authorization_id("a");
        let second = PlainMechanism::new("c", "secret").with_authorization_id("a:b");
        assert_ne!(first.identity(), second.identity());
    }
}
