//! Per-message wire resource limits for a [`Client`](super::Client).
//!
//! The limits bound one Thrift request or reply. They apply to every message
//! a client encodes or decodes, including connection setup such as `set_ugi`.
//! Applications that read unusually wide tables or large `get_partitions`
//! replies can raise the budgets; applications with a known, smaller message
//! shape can lower them.
//!
//! The defaults match the internal wire engine and are suitable for ordinary
//! HMS payloads:
//!
//! | Limit | Default | Applied to |
//! | --- | --- | --- |
//! | `max_message_bytes` | 64 MiB | Encode and decode |
//! | `max_field_bytes` | 16 MiB | Encode and decode |
//! | `max_container_len` | 1,000,000 | Encode and decode |
//! | `max_depth` | 64 | Encode and decode |
//! | `max_allocated_bytes` | 64 MiB | Decode only |
//! | `max_unknown_bytes` | 4 MiB | Decode only |

use crate::wire::WireConfig;
use crate::wire::{
    DEFAULT_MAX_ALLOCATED_BYTES, DEFAULT_MAX_CONTAINER_LEN, DEFAULT_MAX_DEPTH,
    DEFAULT_MAX_FIELD_BYTES, DEFAULT_MAX_MESSAGE_BYTES, DEFAULT_MAX_UNKNOWN_BYTES,
};

/// Per-message resource limits for the HMS wire protocol.
///
/// Create the default limits and raise or lower one budget at a time:
///
/// ```
/// use hive_metastore::WireLimits;
///
/// let limits = WireLimits::default()
///     .with_max_message_bytes(128 * 1024 * 1024)
///     .with_max_field_bytes(32 * 1024 * 1024);
/// ```
///
/// Pass the result to [`ClientBuilder::wire_limits`](crate::ClientBuilder::wire_limits).
/// A limit of zero is not replaced with a default; the first message that
/// needs the affected resource fails with a protocol resource-limit error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct WireLimits {
    max_message_bytes: usize,
    max_field_bytes: usize,
    max_container_len: usize,
    max_depth: usize,
    max_allocated_bytes: usize,
    max_unknown_bytes: usize,
}

impl Default for WireLimits {
    fn default() -> Self {
        Self {
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            max_field_bytes: DEFAULT_MAX_FIELD_BYTES,
            max_container_len: DEFAULT_MAX_CONTAINER_LEN,
            max_depth: DEFAULT_MAX_DEPTH,
            max_allocated_bytes: DEFAULT_MAX_ALLOCATED_BYTES,
            max_unknown_bytes: DEFAULT_MAX_UNKNOWN_BYTES,
        }
    }
}

impl WireLimits {
    /// Returns the maximum bytes of one encoded request or decoded reply.
    pub fn max_message_bytes(&self) -> usize {
        self.max_message_bytes
    }

    /// Sets the maximum bytes of one encoded request or decoded reply.
    ///
    /// Applies in both directions: the encoder bounds its output buffer and
    /// the decoder bounds the bytes it reads.
    pub fn with_max_message_bytes(mut self, max_message_bytes: usize) -> Self {
        self.max_message_bytes = max_message_bytes;
        self
    }

    /// Returns the maximum encoded size of one field, string, binary value, or
    /// retained unknown field.
    pub fn max_field_bytes(&self) -> usize {
        self.max_field_bytes
    }

    /// Sets the maximum encoded size of one field, string, binary value, or
    /// retained unknown field.
    ///
    /// Applies in both directions: the decoder bounds each field span and the
    /// encoder measures complete known composite field values as a whole, as
    /// well as strings, binary values, and retained raw fields.
    pub fn with_max_field_bytes(mut self, max_field_bytes: usize) -> Self {
        self.max_field_bytes = max_field_bytes;
        self
    }

    /// Returns the maximum number of elements in one list, set, or map.
    pub fn max_container_len(&self) -> usize {
        self.max_container_len
    }

    /// Sets the maximum number of elements in one list, set, or map.
    ///
    /// Applies in both directions: the decoder rejects an oversized wire
    /// length and the encoder rejects an oversized container before writing
    /// its header. Preserved unknown values are rechecked when a model is
    /// written back.
    pub fn with_max_container_len(mut self, max_container_len: usize) -> Self {
        self.max_container_len = max_container_len;
        self
    }

    /// Returns the maximum struct and container nesting depth.
    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Sets the maximum struct and container nesting depth.
    ///
    /// Applies in both directions: the decoder rejects a message that nests
    /// deeper than this, and the encoder rejects a request that would.
    /// Preserved unknown values are rechecked when a model is written back.
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Returns the maximum bytes materialized in memory while decoding one
    /// message.
    pub fn max_allocated_bytes(&self) -> usize {
        self.max_allocated_bytes
    }

    /// Sets the maximum bytes materialized in memory while decoding one
    /// message.
    ///
    /// Applies to decoding only. This is separate from
    /// [`Self::max_message_bytes`]: a framed payload can bound its wire bytes
    /// without also bounding the Rust values decoded from them.
    pub fn with_max_allocated_bytes(mut self, max_allocated_bytes: usize) -> Self {
        self.max_allocated_bytes = max_allocated_bytes;
        self
    }

    /// Returns the maximum retained unknown-field storage for one message.
    pub fn max_unknown_bytes(&self) -> usize {
        self.max_unknown_bytes
    }

    /// Sets the maximum retained unknown-field storage for one message.
    ///
    /// Applies to decoding only: unknown fields are captured while reading a
    /// reply. The budget is shared by every nested struct and union in the
    /// message.
    pub fn with_max_unknown_bytes(mut self, max_unknown_bytes: usize) -> Self {
        self.max_unknown_bytes = max_unknown_bytes;
        self
    }

    pub(crate) fn into_wire_config(self) -> WireConfig {
        WireConfig::from(self)
    }
}

impl From<WireLimits> for WireConfig {
    fn from(limits: WireLimits) -> Self {
        Self {
            strict_read: false,
            max_message_bytes: limits.max_message_bytes,
            max_field_bytes: limits.max_field_bytes,
            max_container_len: limits.max_container_len,
            max_depth: limits.max_depth,
            max_allocated_bytes: limits.max_allocated_bytes,
            max_unknown_bytes: limits.max_unknown_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_wire_engine() {
        assert_eq!(
            WireConfig::from(WireLimits::default()),
            WireConfig::default()
        );
    }

    #[test]
    fn every_budget_maps_to_its_wire_field() {
        let config = WireLimits::default()
            .with_max_message_bytes(1)
            .with_max_field_bytes(2)
            .with_max_container_len(3)
            .with_max_depth(4)
            .with_max_allocated_bytes(5)
            .with_max_unknown_bytes(6)
            .into_wire_config();

        assert_eq!(config.max_message_bytes, 1);
        assert_eq!(config.max_field_bytes, 2);
        assert_eq!(config.max_container_len, 3);
        assert_eq!(config.max_depth, 4);
        assert_eq!(config.max_allocated_bytes, 5);
        assert_eq!(config.max_unknown_bytes, 6);
    }

    #[test]
    fn getters_return_the_configured_budgets() {
        let limits = WireLimits::default()
            .with_max_message_bytes(1)
            .with_max_field_bytes(2)
            .with_max_container_len(3)
            .with_max_depth(4)
            .with_max_allocated_bytes(5)
            .with_max_unknown_bytes(6);

        assert_eq!(limits.max_message_bytes(), 1);
        assert_eq!(limits.max_field_bytes(), 2);
        assert_eq!(limits.max_container_len(), 3);
        assert_eq!(limits.max_depth(), 4);
        assert_eq!(limits.max_allocated_bytes(), 5);
        assert_eq!(limits.max_unknown_bytes(), 6);
    }
}
