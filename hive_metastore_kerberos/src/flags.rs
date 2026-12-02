//! GSSAPI status and context-flag types shared by the mechanism.
//!
//! These values come from RFC 2744 and are stable across MIT GSSAPI releases.
//! They live outside the platform-specific bindings so the RFC 4752
//! negotiation logic builds and tests on every platform.

pub(crate) type GssUint = u32;

/// The context supports mutual authentication.
pub(crate) const GSS_C_MUTUAL_FLAG: GssUint = 2;
/// The context supports replay detection.
pub(crate) const GSS_C_REPLAY_FLAG: GssUint = 4;
/// The context supports message sequencing.
pub(crate) const GSS_C_SEQUENCE_FLAG: GssUint = 8;
/// The context supports confidentiality protection.
pub(crate) const GSS_C_CONF_FLAG: GssUint = 16;
/// The context supports integrity protection.
pub(crate) const GSS_C_INTEG_FLAG: GssUint = 32;
