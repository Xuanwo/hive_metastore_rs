//! RFC 4752 GSSAPI security-layer negotiation.
//!
//! After the GSSAPI context is established, the server sends a four-byte
//! challenge wrapped with `GSS_Wrap` (integrity only) that advertises the
//! security layers it supports and the largest protected buffer it can
//! receive. The client selects one layer and answers with four bytes plus an
//! optional authorization identity. RFC 4752 section 3.1 requires that reply to
//! be wrapped with integrity protection only, never confidentiality, because
//! the server has to read the selected layer before it can use it.
//!
//! This module only implements that small protocol. It is independent of the
//! system GSSAPI bindings so the selection and wire-format rules can be tested
//! without a KDC.

use hive_metastore::error::{AuthError, AuthErrorKind, Error};
use hive_metastore::sasl::{Qop, QopPolicy};

use crate::flags::{GSS_C_CONF_FLAG, GSS_C_INTEG_FLAG, GssUint};

/// The server supports authentication only.
const LAYER_AUTH: u8 = 0x01;
/// The server supports integrity protection.
const LAYER_AUTH_INT: u8 = 0x02;
/// The server supports confidentiality protection.
const LAYER_AUTH_CONF: u8 = 0x04;

use crate::constants::MAX_NEGOTIATED_BUFFER;

/// The security layers advertised by the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ServerOffer {
    layers: u8,
    max_buffer: usize,
}

impl ServerOffer {
    /// Parses the unwrapped four-byte server challenge.
    pub(crate) fn parse(challenge: &[u8]) -> Result<Self, Error> {
        if challenge.len() != 4 {
            return Err(challenge_error(format!(
                "the GSSAPI security-layer challenge must be four bytes, received {}",
                challenge.len()
            )));
        }
        let layers = challenge[0];
        if layers & (LAYER_AUTH | LAYER_AUTH_INT | LAYER_AUTH_CONF) == 0 {
            return Err(Error::Auth(AuthError::new(
                AuthErrorKind::UnsupportedMechanism,
                format!(
                    "the server offered no SASL security layer this client supports (mask 0x{layers:02x})"
                ),
            )));
        }
        let max_buffer = u32::from_be_bytes([0, challenge[1], challenge[2], challenge[3]]) as usize;
        // RFC 4752 section 3.1: a zero buffer is meaningful only for the
        // authentication-only layer. OpenJDK's GSSAPI server sends zero there,
        // so reject it only when a protected layer is also offered.
        if max_buffer == 0 && layers & (LAYER_AUTH_INT | LAYER_AUTH_CONF) != 0 {
            return Err(challenge_error(
                "the server advertised a zero GSSAPI receive buffer with a protected layer",
            ));
        }
        Ok(Self { layers, max_buffer })
    }

    /// Selects the strongest layer both sides support and enforces `policy`.
    ///
    /// `context_flags` are the flags the established GSSAPI context actually
    /// provides. A server must not select a layer the context cannot protect,
    /// even if its advertisement claims otherwise.
    pub(crate) fn select(&self, policy: QopPolicy, context_flags: GssUint) -> Result<Qop, Error> {
        let mut available = self.layers & (LAYER_AUTH | LAYER_AUTH_INT | LAYER_AUTH_CONF);
        if context_flags & GSS_C_INTEG_FLAG == 0 {
            available &= !LAYER_AUTH_INT;
        }
        if context_flags & GSS_C_CONF_FLAG == 0 {
            available &= !LAYER_AUTH_CONF;
        }

        let selected = if available & LAYER_AUTH_CONF != 0 {
            Qop::AuthConf
        } else if available & LAYER_AUTH_INT != 0 {
            Qop::AuthInt
        } else if available & LAYER_AUTH != 0 {
            Qop::Auth
        } else {
            return Err(Error::Auth(AuthError::new(
                AuthErrorKind::Negotiation,
                format!(
                    "the server offered no security layer usable by this GSSAPI context \
                     (server mask 0x{:02x}, context flags 0x{context_flags:08x})",
                    self.layers
                ),
            )));
        };

        match policy {
            QopPolicy::AtLeast(required) if selected < required => {
                Err(Error::Auth(AuthError::new(
                    AuthErrorKind::QualityOfProtection,
                    format!(
                        "the server offered at most `{selected}`, but the connection requires at \
                     least `{required}`"
                    ),
                )))
            }
            _ => Ok(selected),
        }
    }

    /// Returns the largest protected buffer the server can receive.
    pub(crate) fn max_buffer(&self) -> usize {
        self.max_buffer
    }
}

/// Builds the client's unwrapped security-layer reply.
///
/// The reply is the selected layer byte, the largest protected buffer this
/// client can receive as a three-byte big-endian integer, and the optional
/// authorization identity.
pub(crate) fn build_reply(
    selected: Qop,
    max_buffer: usize,
    authorization_id: &[u8],
) -> Result<Vec<u8>, Error> {
    let layer = match selected {
        Qop::Auth => LAYER_AUTH,
        Qop::AuthInt => LAYER_AUTH_INT,
        Qop::AuthConf => LAYER_AUTH_CONF,
        _ => {
            return Err(Error::Auth(AuthError::new(
                AuthErrorKind::QualityOfProtection,
                "the selected SASL quality of protection has no RFC 4752 layer",
            )));
        }
    };
    let mut reply = Vec::with_capacity(4 + authorization_id.len());
    reply.push(layer);
    if selected == Qop::Auth {
        // The authentication-only layer has no protected records, so RFC 4752
        // requires a zero receive buffer regardless of local limits.
        reply.extend_from_slice(&[0, 0, 0]);
    } else {
        if max_buffer == 0 || max_buffer > MAX_NEGOTIATED_BUFFER {
            return Err(challenge_error(format!(
                "the GSSAPI receive buffer must be between 1 and {MAX_NEGOTIATED_BUFFER} bytes, \
                 got {max_buffer}"
            )));
        }
        let bytes = (max_buffer as u32).to_be_bytes();
        reply.extend_from_slice(&bytes[1..]);
    }
    reply.extend_from_slice(authorization_id);
    Ok(reply)
}

pub(crate) fn challenge_error(message: impl Into<String>) -> Error {
    Error::Auth(AuthError::new(AuthErrorKind::Challenge, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hive_metastore::error::Error;

    const ALL_FLAGS: GssUint = GSS_C_CONF_FLAG | GSS_C_INTEG_FLAG;

    fn offer(layers: u8, max: usize) -> ServerOffer {
        ServerOffer {
            layers,
            max_buffer: max,
        }
    }

    #[test]
    fn parses_the_four_byte_server_challenge() {
        let offer = ServerOffer::parse(&[0x05, 0x01, 0x00, 0x00]).unwrap();
        assert_eq!(offer.layers, 0x05);
        assert_eq!(offer.max_buffer(), 0x01_0000);
    }

    #[test]
    fn rejects_a_challenge_of_the_wrong_length() {
        for length in [0, 3, 5] {
            let error = ServerOffer::parse(&vec![0x01; length]).unwrap_err();
            assert!(matches!(
                error,
                Error::Auth(ref auth) if auth.kind() == AuthErrorKind::Challenge
            ));
        }
    }

    #[test]
    fn rejects_an_offer_without_a_known_layer() {
        let error = ServerOffer::parse(&[0x08, 0, 0, 1]).unwrap_err();
        assert!(matches!(
            error,
            Error::Auth(ref auth) if auth.kind() == AuthErrorKind::UnsupportedMechanism
        ));
    }

    #[test]
    fn accepts_a_zero_receive_buffer_for_an_auth_only_offer() {
        let offer = ServerOffer::parse(&[0x01, 0, 0, 0]).unwrap();
        assert_eq!(offer.max_buffer(), 0);
        assert_eq!(
            offer.select(QopPolicy::AllowNegotiated, ALL_FLAGS).unwrap(),
            Qop::Auth
        );
    }

    #[test]
    fn rejects_a_zero_receive_buffer_with_a_protected_layer() {
        for layers in [0x02, 0x04, 0x06, 0x07] {
            let error = ServerOffer::parse(&[layers, 0, 0, 0]).unwrap_err();
            assert!(matches!(
                error,
                Error::Auth(ref auth) if auth.kind() == AuthErrorKind::Challenge
            ));
        }
    }

    #[test]
    fn selects_the_strongest_offered_layer() {
        assert_eq!(
            offer(0x07, 1024)
                .select(QopPolicy::AllowNegotiated, ALL_FLAGS)
                .unwrap(),
            Qop::AuthConf
        );
        assert_eq!(
            offer(0x03, 1024)
                .select(QopPolicy::AllowNegotiated, ALL_FLAGS)
                .unwrap(),
            Qop::AuthInt
        );
        assert_eq!(
            offer(0x01, 1024)
                .select(QopPolicy::AllowNegotiated, ALL_FLAGS)
                .unwrap(),
            Qop::Auth
        );
    }

    #[test]
    fn minimum_policy_rejects_a_weaker_offer() {
        let error = offer(0x01, 1024)
            .select(QopPolicy::AtLeast(Qop::AuthInt), ALL_FLAGS)
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Auth(ref auth) if auth.kind() == AuthErrorKind::QualityOfProtection
        ));
    }

    #[test]
    fn minimum_policy_accepts_a_stronger_offer() {
        assert_eq!(
            offer(0x04, 1024)
                .select(QopPolicy::AtLeast(Qop::AuthInt), ALL_FLAGS)
                .unwrap(),
            Qop::AuthConf
        );
    }

    #[test]
    fn context_flags_limit_the_layers_that_can_be_selected() {
        // The server claims confidentiality but the context did not negotiate
        // it. Selecting auth-conf would make gss_wrap fail later, so a
        // confidentiality-only offer is unusable.
        let error = offer(0x04, 1024)
            .select(QopPolicy::AllowNegotiated, GSS_C_INTEG_FLAG)
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Auth(ref auth) if auth.kind() == AuthErrorKind::Negotiation
        ));
        // With integrity available the weaker layer is still selectable.
        assert_eq!(
            offer(0x06, 1024)
                .select(QopPolicy::AllowNegotiated, GSS_C_INTEG_FLAG)
                .unwrap(),
            Qop::AuthInt
        );
        // No integrity at all leaves authentication only.
        assert_eq!(
            offer(0x07, 1024)
                .select(QopPolicy::AllowNegotiated, 0)
                .unwrap(),
            Qop::Auth
        );
    }

    #[test]
    fn a_context_without_the_offered_layer_has_nothing_to_select() {
        let error = offer(0x04, 1024)
            .select(QopPolicy::AllowNegotiated, 0)
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Auth(ref auth) if auth.kind() == AuthErrorKind::Negotiation
        ));
    }

    #[test]
    fn builds_the_rfc_4752_reply() {
        assert_eq!(
            build_reply(Qop::AuthConf, 0x01_0203, b"").unwrap(),
            vec![0x04, 0x01, 0x02, 0x03]
        );
        assert_eq!(
            build_reply(Qop::AuthInt, 65_536, b"alice").unwrap(),
            vec![0x02, 0x01, 0x00, 0x00, b'a', b'l', b'i', b'c', b'e']
        );
    }

    #[test]
    fn auth_reply_always_advertises_a_zero_receive_buffer() {
        for max in [0, 65_536, MAX_NEGOTIATED_BUFFER] {
            assert_eq!(
                build_reply(Qop::Auth, max, b"").unwrap(),
                vec![0x01, 0x00, 0x00, 0x00]
            );
        }
    }

    #[test]
    fn rejects_an_out_of_range_receive_buffer_for_a_protected_layer() {
        for qop in [Qop::AuthInt, Qop::AuthConf] {
            for max in [0, MAX_NEGOTIATED_BUFFER + 1] {
                let error = build_reply(qop, max, b"").unwrap_err();
                assert!(matches!(
                    error,
                    Error::Auth(ref auth) if auth.kind() == AuthErrorKind::Challenge
                ));
            }
        }
    }
}
