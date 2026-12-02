/// Limits applied while reading or writing one Thrift message.
///
/// All limits are per message. A message is one Thrift envelope plus its
/// argument or result struct. Connections may carry many messages; the
/// transport layer creates a fresh reader for each one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct WireConfig {
    /// Reject legacy unversioned message headers.
    ///
    /// Thrift Java defaults to writing versioned headers and accepting both
    /// forms when reading. Keeping `false` as the default matches that
    /// behaviour; callers that know every peer is modern can set this to
    /// `true`.
    pub(crate) strict_read: bool,
    /// Maximum encoded size of one field value, string, binary value, or
    /// retained unknown field.
    pub(crate) max_field_bytes: usize,
    /// Maximum number of elements in one list, set, or map.
    pub(crate) max_container_len: usize,
    /// Maximum struct/container nesting depth.
    pub(crate) max_depth: usize,
    /// Maximum total bytes read or written for one message.
    pub(crate) max_message_bytes: usize,
    /// Maximum bytes materialized in memory while decoding one message.
    ///
    /// This is separate from [`Self::max_message_bytes`] so a framed payload
    /// can limit its wire bytes without also limiting the Rust values that fit
    /// within those bytes.
    pub(crate) max_allocated_bytes: usize,
    /// Maximum total bytes of unknown fields retained by one model.
    pub(crate) max_unknown_bytes: usize,
}

impl Default for WireConfig {
    fn default() -> Self {
        Self {
            strict_read: false,
            max_field_bytes: 16 * 1024 * 1024,
            max_container_len: 1_000_000,
            max_depth: 64,
            max_message_bytes: 64 * 1024 * 1024,
            max_allocated_bytes: 64 * 1024 * 1024,
            max_unknown_bytes: 4 * 1024 * 1024,
        }
    }
}
