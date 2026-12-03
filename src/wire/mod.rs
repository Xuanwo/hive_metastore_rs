//! Internal Thrift binary wire engine for the Hive Metastore client.
//!
//! This module deliberately does not depend on a Thrift runtime. It implements
//! the subset of `TBinaryProtocol` that the metastore uses, plus the envelope
//! rules for the generated (`ThriftHiveMetastore`) service.
//!
//! The fixture wire models and golden files cite
//! `apache/hive@727fcf45bba92380d57ebd3db4251904df5a7842`,
//! `metastore/if/hive_metastore.thrift` on `branch-2.3`. The public domain
//! models in [`crate::model`] cite the pinned Hive 4.0.0 IDL under
//! `thrift_idl/`. Both checked-in copies remove the `fb303` include and its
//! service extension; everything else is byte-for-byte upstream. When adding a
//! model, cite the struct or union name from the matching file next to the
//! macro invocation.
//!
//! The engine is private to the crate. Transport code owns the public error
//! type and maps [`WireError`] into it; protocol details do not leak through
//! the client API.
//!
//! # Framed transports
//!
//! [`read_request_framed`] and [`read_response_framed`] take a reader positioned
//! at the start of a frame payload plus the payload length, without the 4-byte
//! frame prefix. They read exactly that many bytes into a bounded buffer before
//! decoding. This is what enforces a frame boundary: a transport whose buffered
//! reads have already advanced into the next frame cannot leak those bytes into
//! this message, and a message that does not consume the whole payload is
//! rejected with [`WireError::FrameBoundaryViolation`]. The transport must pass
//! the exact payload length from the frame header; the wire engine cannot
//! recover from a wrong length.
//!
//! [`read_request_payload`] and [`read_response_payload`] accept a payload the
//! transport already owns, avoiding another copy. A fully decoded reply,
//! including an application exception or a `MISSING_RESULT` outcome, must
//! consume the whole payload before it is returned. Genuine parse, I/O, and
//! budget errors are returned unchanged.
//!
//! On the write side, [`encode_message`] returns the payload for a framed
//! transport to prefix with its 4-byte big-endian length. [`read_request`] and
//! [`read_response`] remain the unframed entry points: they stop at the Thrift
//! `STOP` byte and give each message its own [`WireConfig`] budgets.
//!
//! # Field fidelity
//!
//! - Structs decode a known field only when its id and wire type match.
//!   Matching duplicates are last-wins; a mismatched id is retained as raw
//!   unknown bytes. On encode, a set known field wins, otherwise the retained
//!   raw value for that id is re-emitted.
//! - Unions treat every occurrence as a bid for the single branch. A matching
//!   known field sets the branch and clears earlier branches; a mismatched or
//!   unknown id becomes the retained unknown branch and clears earlier known
//!   branches. The last occurrence wins. Encode emits exactly one branch.
//! - Results are last-wins among matching success/declared-exception fields,
//!   and a matching outcome clears the other one. A set outcome suppresses
//!   reserved result ids from unknown retention; with no outcome, retained raw
//!   fields are re-emitted.
//!
//! Unknown retention is charged against one message-wide budget, including
//! fields retained by nested structs and unions. Replacing a duplicate unknown
//! id in one struct or result releases the older slot; overwritten union
//! branches stay charged conservatively.
//!
//! Maps and sets use the standard library's `BTreeMap` and `BTreeSet`, so
//! encoding follows their deterministic key/value order. Decode charges a
//! conservative B-tree storage estimate before the first insertion. A map
//! keeps the last value for a duplicate key; a set keeps the first equivalent
//! member. Their ordered equality is independent of wire order.

mod budget;
mod collections;
mod config;
mod error;
mod macros;
mod message;
mod raw;
mod reader;
mod types;
mod unknown;
mod value;
mod writer;

#[allow(unused_imports)]
pub(crate) use budget::AllocationBudget;
#[allow(unused_imports)]
pub(crate) use config::{
    DEFAULT_MAX_ALLOCATED_BYTES, DEFAULT_MAX_CONTAINER_LEN, DEFAULT_MAX_DEPTH,
    DEFAULT_MAX_FIELD_BYTES, DEFAULT_MAX_MESSAGE_BYTES, DEFAULT_MAX_UNKNOWN_BYTES, WireConfig,
};
#[allow(unused_imports)]
pub(crate) use error::{ApplicationExceptionKind, WireError};
#[allow(unused_imports)]
pub(crate) use macros::{
    __thrift_decode_field, __thrift_encode_field, __thrift_field_type, __thrift_finish_field,
    __thrift_struct_decode_field, __thrift_struct_value_type, __thrift_struct_wire_type,
    __thrift_success_type, __thrift_void_outcome, thrift_enum, thrift_result, thrift_struct,
    thrift_union,
};
#[allow(unused_imports)]
pub(crate) use message::{
    MessageHeader, Reply, ThriftResult, read_response, read_response_framed, read_response_payload,
};
#[cfg(test)]
pub(crate) use message::{
    read_request, read_request_framed, read_request_payload, write_application_exception,
    write_request, write_response,
};
#[allow(unused_imports)]
pub(crate) use raw::check_preserved_value;
#[allow(unused_imports)]
pub(crate) use reader::WireReader;
#[allow(unused_imports)]
pub(crate) use types::{MessageType, WireType};
#[allow(unused_imports)]
pub(crate) use unknown::{UnknownField, UnknownFields};
pub(crate) use value::ThriftValue;
#[allow(unused_imports)]
pub(crate) use writer::{TBinaryEncoder, encode_message};

#[allow(unused_imports)]
pub(crate) use tokio::io::AsyncBufRead;

#[cfg(test)]
mod tests;
