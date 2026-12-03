/// Default maximum encoded size of one field, string, binary value, or
/// retained unknown field.
pub(crate) const DEFAULT_MAX_FIELD_BYTES: usize = 16 * 1024 * 1024;
/// Default maximum number of elements in one list, set, or map.
pub(crate) const DEFAULT_MAX_CONTAINER_LEN: usize = 1_000_000;
/// Default maximum struct and container nesting depth.
pub(crate) const DEFAULT_MAX_DEPTH: usize = 64;
/// Default maximum total bytes read or written for one message.
pub(crate) const DEFAULT_MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
/// Default maximum bytes materialized in memory while decoding one message.
pub(crate) const DEFAULT_MAX_ALLOCATED_BYTES: usize = 64 * 1024 * 1024;
/// Default maximum retained unknown-field storage for one message.
pub(crate) const DEFAULT_MAX_UNKNOWN_BYTES: usize = 4 * 1024 * 1024;

/// Limits applied while reading or writing one Thrift message.
///
/// All limits are per message. A message is one Thrift envelope plus its
/// argument or result struct. Connections may carry many messages; the
/// transport layer creates a fresh reader for each one.
///
/// Decoder allocation accounting is conservative and happens before the
/// allocation:
///
/// - `string` / `binary`: the payload length.
/// - `list`: `len * size_of::<T>()`.
/// - `map`: three logical copies of `size_of::<(K, V)>()` plus three pointer
///   words per possible slot, with a conservative one-node minimum for a
///   non-empty map. The wire length bounds the final `BTreeMap` size even when
///   duplicate keys collapse entries.
/// - `set`: the same charge, sized from `size_of::<T>()`, before inserting into
///   the final `BTreeSet`.
/// - `Box<T>` and nested composite fields: the actual `size_of_val` of the
///   decode future before boxing; `Box<T>` also charges `size_of::<T>()`
///   before boxing the decoded value.
/// - recursive `skip_value`: the actual `size_of_val` of the skip future before
///   boxing it.
/// - field scope stack: the actual stack-entry size when the vector grows.
/// - retained unknown fields: captured value bytes as they are read, plus one
///   `UnknownField` slot per distinct id.
/// - framed payload: the whole payload length, then the remaining decoder
///   budget excludes that buffer.
///
/// The map and set charge covers whole-node storage, child links, and half-full
/// split slack with a fixed multiplier. It does not read the standard library's
/// private B-tree layout and is deliberately an estimate rather than exact
/// allocator bookkeeping. The same applies to `try_reserve_exact` rounding and
/// allocator headers.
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
    /// Maximum total retained unknown-field storage for one message.
    ///
    /// This budget is shared by every nested struct and union in the message;
    /// it includes captured value bytes and one `UnknownField` slot per
    /// distinct field id.
    ///
    /// Replacing a duplicate unknown id in one struct/result releases the older
    /// slot. Replacing or clearing an unknown union branch does not reclaim the
    /// earlier captured bytes, so overwritten union branches remain charged
    /// conservatively.
    pub(crate) max_unknown_bytes: usize,
}

impl Default for WireConfig {
    fn default() -> Self {
        Self {
            strict_read: false,
            max_field_bytes: DEFAULT_MAX_FIELD_BYTES,
            max_container_len: DEFAULT_MAX_CONTAINER_LEN,
            max_depth: DEFAULT_MAX_DEPTH,
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            max_allocated_bytes: DEFAULT_MAX_ALLOCATED_BYTES,
            max_unknown_bytes: DEFAULT_MAX_UNKNOWN_BYTES,
        }
    }
}
