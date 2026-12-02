//! Internal Thrift binary wire engine for the Hive Metastore client.
//!
//! This module deliberately does not depend on a Thrift runtime. It implements
//! the subset of `TBinaryProtocol` that the metastore uses, plus the envelope
//! rules for the generated (`ThriftHiveMetastore`) service.
//!
//! The wire models in this crate mirror
//! `apache/hive@727fcf45bba92380d57ebd3db4251904df5a7842`,
//! `metastore/if/hive_metastore.thrift` on `branch-2.3`. The checked-in copy
//! under `thrift_idl/` removes the `fb303` include and its service extension;
//! everything else is byte-for-byte upstream. When adding a model, cite the
//! struct or union name from that file next to the macro invocation.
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
//! On the write side, [`encode_message`] returns the payload for a framed
//! transport to prefix with its 4-byte big-endian length. [`read_request`] and
//! [`read_response`] remain the unframed entry points: they stop at the Thrift
//! `STOP` byte and give each message its own [`WireConfig`] budgets.

#![allow(dead_code)]

mod config;
mod error;
mod macros;
mod message;
mod reader;
mod types;
mod unknown;
mod value;
mod writer;

#[allow(unused_imports)]
pub(crate) use config::WireConfig;
#[allow(unused_imports)]
pub(crate) use error::{ApplicationExceptionKind, WireError};
#[allow(unused_imports)]
pub(crate) use macros::{
    __thrift_encode_field, __thrift_field_type, __thrift_finish_field, __thrift_is_void,
    __thrift_success_type, __thrift_void_outcome, thrift_enum, thrift_result, thrift_struct,
    thrift_union,
};
#[allow(unused_imports)]
pub(crate) use message::{
    MessageHeader, Reply, ThriftResult, read_request, read_request_framed, read_response,
    read_response_framed, write_application_exception, write_request, write_response,
};
#[allow(unused_imports)]
pub(crate) use reader::WireReader;
#[allow(unused_imports)]
pub(crate) use types::{MessageType, WireType};
#[allow(unused_imports)]
pub(crate) use unknown::{UnknownField, UnknownFields};
#[allow(unused_imports)]
pub(crate) use value::{Binary, ThriftValue};
#[allow(unused_imports)]
pub(crate) use writer::{TBinaryEncoder, TBinaryWriter, encode_message};

#[allow(unused_imports)]
pub(crate) use tokio::io::AsyncBufRead;

#[cfg(test)]
mod tests;
