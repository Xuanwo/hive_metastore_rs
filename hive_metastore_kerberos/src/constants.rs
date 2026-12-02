//! Protocol constants shared by every platform build.

/// The largest value the three-byte RFC 4752 buffer field can carry.
///
/// The SASL GSSAPI security-layer negotiation encodes the maximum protected
/// record size in three bytes, so no implementation can advertise or receive a
/// larger record through this mechanism.
pub(crate) const MAX_NEGOTIATED_BUFFER: usize = 0x00ff_ffff;
