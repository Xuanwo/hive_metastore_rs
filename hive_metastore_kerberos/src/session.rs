//! The per-connection GSSAPI SASL session.

use hive_metastore::error::{AuthError, AuthErrorKind, Error};
use hive_metastore::sasl::{Qop, QopPolicy, SaslSession};

use crate::flags::{
    GSS_C_CONF_FLAG, GSS_C_INTEG_FLAG, GSS_C_MUTUAL_FLAG, GSS_C_REPLAY_FLAG, GSS_C_SEQUENCE_FLAG,
    GssUint,
};
use crate::gss::{Context, Credential, CredentialSource, GssError, Name};
use crate::mechanism::{KerberosMechanism, Target};
use crate::negotiation::{self, ServerOffer};

/// The protection parameters fixed by RFC 4752 for one connection.
struct Negotiated {
    qop: Qop,
    max_outgoing_plaintext: usize,
    max_outgoing_protected: usize,
    max_incoming_wire: usize,
}

/// One connection's GSSAPI state.
///
/// The core transport creates a new session for every connection, so all
/// mutable state belongs here rather than in [`KerberosMechanism`].
pub(crate) struct KerberosSession {
    credential: Credential,
    target: Name,
    context: Context,
    flags: GssUint,
    qop_policy: QopPolicy,
    max_buffer_size: usize,
    authorization_id: Vec<u8>,
    started: bool,
    context_complete: bool,
    ret_flags: GssUint,
    negotiated: Option<Negotiated>,
}

impl KerberosSession {
    pub(crate) fn open(
        mechanism: &KerberosMechanism,
        target: Target,
        qop_policy: QopPolicy,
    ) -> Result<Box<dyn SaslSession>, Error> {
        let credential = Credential::acquire(credential_source(mechanism))
            .map_err(|err| auth_error("could not acquire Kerberos credentials", err))?;
        let name = Name::principal(target.as_str()).map_err(|err| {
            auth_error(
                format!(
                    "could not import the GSSAPI target name `{}`",
                    target.as_str()
                ),
                err,
            )
        })?;

        Ok(Box::new(Self {
            credential,
            target: name,
            context: Context::new(),
            flags: GSS_C_MUTUAL_FLAG
                | GSS_C_REPLAY_FLAG
                | GSS_C_SEQUENCE_FLAG
                | GSS_C_INTEG_FLAG
                | GSS_C_CONF_FLAG,
            qop_policy,
            max_buffer_size: mechanism.max_buffer_size(),
            authorization_id: mechanism.authorization_id().to_vec(),
            started: false,
            context_complete: false,
            ret_flags: 0,
            negotiated: None,
        }))
    }
}

fn credential_source(mechanism: &KerberosMechanism) -> CredentialSource<'_> {
    match mechanism.credential() {
        crate::KerberosCredential::DefaultCache => CredentialSource::DefaultCache,
        crate::KerberosCredential::CacheFile(path) => CredentialSource::CacheFile(path),
        crate::KerberosCredential::Keytab { path, principal } => {
            CredentialSource::Keytab { path, principal }
        }
    }
}

impl SaslSession for KerberosSession {
    fn initial_response(&mut self) -> Result<Vec<u8>, Error> {
        if self.started {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::Negotiation,
                "the GSSAPI initial response was requested more than once",
            )));
        }
        self.started = true;
        let (token, complete, ret_flags) = self
            .context
            .step(&self.credential, &self.target, self.flags, None)
            .map_err(|err| auth_error("GSSAPI context establishment failed", err))?;
        self.context_complete = complete;
        self.ret_flags = ret_flags;
        Ok(token)
    }

    fn evaluate_challenge(&mut self, challenge: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.started {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::Negotiation,
                "the server sent a GSSAPI challenge before the initial response",
            )));
        }

        if !self.context_complete {
            let (token, complete, ret_flags) = self
                .context
                .step(&self.credential, &self.target, self.flags, Some(challenge))
                .map_err(|err| auth_error("GSSAPI context establishment failed", err))?;
            self.context_complete = complete;
            self.ret_flags = ret_flags;
            return Ok(token);
        }

        if self.negotiated.is_some() {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::Challenge,
                "the server sent another GSSAPI challenge after the security layer was negotiated",
            )));
        }

        let plaintext = self.context.unwrap(challenge, false).map_err(|err| {
            Error::from(
                AuthError::new(
                    AuthErrorKind::Challenge,
                    format!(
                        "the server's RFC 4752 security-layer challenge is not a valid \
                         GSSAPI-wrapped message: {err}"
                    ),
                )
                .with_source(err),
            )
        })?;
        let offer = ServerOffer::parse(&plaintext)?;
        let selected = offer.select(self.qop_policy, self.ret_flags)?;
        // Authentication-only connections never wrap application records, so
        // the peer's protected receive buffer and GSS wrap-size query do not
        // apply. RFC 4752 also requires a zero client receive buffer there.
        let (max_outgoing_plaintext, max_outgoing_protected, max_incoming_wire) =
            if selected == Qop::Auth {
                (usize::MAX, usize::MAX, usize::MAX)
            } else {
                // Application records are protected with negotiated
                // confidentiality, and MIT encryption overhead exceeds the
                // integrity-only overhead. Query the limit with the flag the
                // application `wrap` calls use; the negotiation reply itself
                // stays integrity-only regardless of the selected layer.
                let confidential = selected == Qop::AuthConf;
                let max_plaintext = self
                    .context
                    .wrap_size_limit(confidential, offer.max_buffer())
                    .map_err(|err| auth_error("could not query the GSSAPI wrap size limit", err))?;
                if max_plaintext == 0 {
                    return Err(Error::from(AuthError::new(
                        AuthErrorKind::Negotiation,
                        format!(
                            "the server's {} byte GSSAPI receive buffer cannot hold a protected \
                             message",
                            offer.max_buffer()
                        ),
                    )));
                }
                (max_plaintext, offer.max_buffer(), self.max_buffer_size)
            };

        let reply =
            negotiation::build_reply(selected, self.max_buffer_size, &self.authorization_id)?;
        // RFC 4752 section 3.1 fixes conf_req_flag to 0 for the negotiation
        // reply even when the selected application layer is auth-conf. The
        // server cannot decrypt the selected layer before reading it.
        let protected = self
            .context
            .wrap(false, &reply)
            .map_err(|err| auth_error("could not protect the GSSAPI security-layer reply", err))?;

        self.negotiated = Some(Negotiated {
            qop: selected,
            max_outgoing_plaintext,
            max_outgoing_protected,
            max_incoming_wire,
        });
        Ok(protected)
    }

    fn is_complete(&self) -> bool {
        self.negotiated.is_some()
    }

    fn negotiated_qop(&self) -> Result<Qop, Error> {
        self.negotiated.as_ref().map_or_else(
            || {
                Err(Error::from(AuthError::new(
                    AuthErrorKind::Negotiation,
                    "the GSSAPI quality of protection was requested before the security layer \
                     was negotiated",
                )))
            },
            |negotiated| Ok(negotiated.qop),
        )
    }

    fn max_outgoing_plaintext(&self) -> usize {
        self.negotiated
            .as_ref()
            .map_or(usize::MAX, |negotiated| negotiated.max_outgoing_plaintext)
    }

    fn max_outgoing_protected(&self) -> usize {
        self.negotiated
            .as_ref()
            .map_or(usize::MAX, |negotiated| negotiated.max_outgoing_protected)
    }

    fn max_incoming_wire(&self) -> usize {
        self.negotiated
            .as_ref()
            .map_or(usize::MAX, |negotiated| negotiated.max_incoming_wire)
    }

    fn max_incoming_plaintext(&self) -> usize {
        // A GSSAPI unwrap never produces more plaintext than the protected
        // record; the wire limit already bounds the allocation.
        self.max_incoming_wire()
    }

    fn wrap(&mut self, message: &[u8]) -> Result<Vec<u8>, Error> {
        let qop = self.negotiated_qop()?;
        if qop == Qop::Auth {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::MessageProtection,
                "GSSAPI did not negotiate a security layer, so it must not wrap data",
            )));
        }
        self.context
            .wrap(qop == Qop::AuthConf, message)
            .map_err(|err| auth_error("GSSAPI message protection failed", err))
    }

    fn unwrap(&mut self, message: &[u8]) -> Result<Vec<u8>, Error> {
        let qop = self.negotiated_qop()?;
        if qop == Qop::Auth {
            return Err(Error::from(AuthError::new(
                AuthErrorKind::MessageProtection,
                "GSSAPI did not negotiate a security layer, so it must not unwrap data",
            )));
        }
        self.context
            .unwrap(message, qop == Qop::AuthConf)
            .map_err(|err| auth_error("GSSAPI message unprotection failed", err))
    }
}

fn auth_error(context: impl Into<String>, error: GssError) -> Error {
    let message = format!("{}: {error}", context.into());
    Error::from(AuthError::new(error.auth_kind(), message).with_source(error))
}
