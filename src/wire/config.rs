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
/// - `map`: `len * size_of::<(K, V)>()`; `WireMap` is Vec-backed, so no BTree
///   node layout is assumed.
/// - `set`: `len * size_of::<T>()`; `WireSet` is Vec-backed for the same
///   reason.
/// - `Box<T>`: `size_of::<T>()` plus a fixed allowance for the boxed recursive
///   decode future.
/// - every nested struct or container: a fixed per-level allowance for
///   decoder state and boxed skip futures.
/// - retained unknown fields: captured value bytes as they are read, plus one
///   `UnknownField` slot per distinct id.
/// - framed payload: the whole payload length, then the remaining decoder
///   budget excludes that buffer.
///
/// These are conservative bounds on the heap the decoder requests, not exact
/// allocator bookkeeping. `try_reserve_exact` may round a request up slightly.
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
