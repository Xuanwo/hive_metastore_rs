use std::fmt;
use std::io;

use super::types::{MessageType, WireType};

/// Thrift application exception identifiers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ApplicationExceptionKind {
    Unknown,
    UnknownMethod,
    InvalidMessageType,
    WrongMethodName,
    BadSequenceId,
    MissingResult,
    InternalError,
    ProtocolError,
    InvalidTransform,
    InvalidProtocol,
    UnsupportedClientType,
    Other(i32),
}

impl ApplicationExceptionKind {
    pub(crate) const fn from_i32(value: i32) -> Self {
        match value {
            0 => Self::Unknown,
            1 => Self::UnknownMethod,
            2 => Self::InvalidMessageType,
            3 => Self::WrongMethodName,
            4 => Self::BadSequenceId,
            5 => Self::MissingResult,
            6 => Self::InternalError,
            7 => Self::ProtocolError,
            8 => Self::InvalidTransform,
            9 => Self::InvalidProtocol,
            10 => Self::UnsupportedClientType,
            other => Self::Other(other),
        }
    }

    pub(crate) const fn as_i32(self) -> i32 {
        match self {
            Self::Unknown => 0,
            Self::UnknownMethod => 1,
            Self::InvalidMessageType => 2,
            Self::WrongMethodName => 3,
            Self::BadSequenceId => 4,
            Self::MissingResult => 5,
            Self::InternalError => 6,
            Self::ProtocolError => 7,
            Self::InvalidTransform => 8,
            Self::InvalidProtocol => 9,
            Self::UnsupportedClientType => 10,
            Self::Other(value) => value,
        }
    }
}

impl fmt::Display for ApplicationExceptionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("UNKNOWN"),
            Self::UnknownMethod => f.write_str("UNKNOWN_METHOD"),
            Self::InvalidMessageType => f.write_str("INVALID_MESSAGE_TYPE"),
            Self::WrongMethodName => f.write_str("WRONG_METHOD_NAME"),
            Self::BadSequenceId => f.write_str("BAD_SEQUENCE_ID"),
            Self::MissingResult => f.write_str("MISSING_RESULT"),
            Self::InternalError => f.write_str("INTERNAL_ERROR"),
            Self::ProtocolError => f.write_str("PROTOCOL_ERROR"),
            Self::InvalidTransform => f.write_str("INVALID_TRANSFORM"),
            Self::InvalidProtocol => f.write_str("INVALID_PROTOCOL"),
            Self::UnsupportedClientType => f.write_str("UNSUPPORTED_CLIENT_TYPE"),
            Self::Other(value) => write!(f, "application exception {value}"),
        }
    }
}

/// Errors raised by the internal wire engine.
///
/// The transport layer owns the public error type. Keeping this type private
/// lets the transport map wire failures into stable, user-facing categories
/// without exposing protocol internals in the client API.
#[derive(Debug)]
pub(crate) enum WireError {
    Io(io::Error),
    UnexpectedEof,
    InvalidMessageVersion {
        version: u32,
    },
    LegacyMessageDisallowed,
    InvalidMessageType {
        value: u8,
    },
    UnexpectedMessageType {
        expected: &'static str,
        actual: MessageType,
    },
    MethodMismatch {
        expected_len: usize,
        actual: String,
    },
    SeqIdMismatch {
        expected: i32,
        actual: i32,
    },
    InvalidWireType {
        value: u8,
    },
    InvalidElementType {
        value: u8,
    },
    InvalidBool {
        value: u8,
    },
    InvalidUtf8,
    NegativeLength {
        what: &'static str,
        value: i32,
    },
    LengthOverflow {
        what: &'static str,
        value: usize,
    },
    FieldTypeMismatch {
        context: &'static str,
        expected: WireType,
        actual: WireType,
    },
    MessageBytesLimitExceeded {
        limit: usize,
    },
    FieldBytesLimitExceeded {
        limit: usize,
    },
    ContainerLengthLimitExceeded {
        limit: usize,
    },
    DepthLimitExceeded {
        limit: usize,
    },
    UnknownRetentionLimitExceeded {
        limit: usize,
    },
    EncodeMessageLimitExceeded {
        limit: usize,
    },
    AllocationLimitExceeded {
        limit: usize,
    },
    AllocationFailed {
        what: &'static str,
        size: usize,
    },
    MissingRequiredField {
        struct_name: &'static str,
        field: &'static str,
    },
    EmptyUnion {
        name: &'static str,
    },
    AmbiguousUnion {
        name: &'static str,
        fields: usize,
    },
    InvalidFieldOrder {
        struct_name: &'static str,
        field_id: i16,
    },
    Internal {
        reason: &'static str,
    },
    FrameBoundaryViolation {
        expected: usize,
        actual: usize,
    },
    MissingResult {
        method: String,
    },
    UnrecognizedResult {
        method: String,
    },
    ApplicationException {
        kind: ApplicationExceptionKind,
        message: String,
    },
}

impl From<io::Error> for WireError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            Self::UnexpectedEof
        } else {
            Self::Io(error)
        }
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "I/O error while speaking Thrift: {error}"),
            Self::UnexpectedEof => f.write_str("unexpected end of Thrift stream"),
            Self::InvalidMessageVersion { version } => {
                write!(
                    f,
                    "unsupported Thrift binary message version {version:#010x}"
                )
            }
            Self::LegacyMessageDisallowed => {
                f.write_str("unversioned Thrift message rejected by strict_read")
            }
            Self::InvalidMessageType { value } => {
                write!(f, "invalid Thrift message type {value}")
            }
            Self::UnexpectedMessageType { expected, actual } => {
                write!(f, "expected Thrift {expected} message, got {actual}")
            }
            Self::MethodMismatch {
                expected_len,
                actual,
            } => write!(
                f,
                "expected a Thrift method of {expected_len} bytes, got {actual:?}"
            ),
            Self::SeqIdMismatch { expected, actual } => {
                write!(f, "expected Thrift sequence id {expected}, got {actual}")
            }
            Self::InvalidWireType { value } => write!(f, "invalid Thrift wire type {value}"),
            Self::InvalidElementType { value } => {
                write!(f, "invalid Thrift container element type {value}")
            }
            Self::InvalidBool { value } => write!(f, "invalid Thrift bool value {value}"),
            Self::InvalidUtf8 => f.write_str("Thrift string is not valid UTF-8"),
            Self::NegativeLength { what, value } => {
                write!(f, "negative Thrift {what} length {value}")
            }
            Self::LengthOverflow { what, value } => {
                write!(f, "Thrift {what} length {value} does not fit in i32")
            }
            Self::FieldTypeMismatch {
                context,
                expected,
                actual,
            } => write!(
                f,
                "Thrift {context} expects wire type {expected}, got {actual}"
            ),
            Self::MessageBytesLimitExceeded { limit } => {
                write!(f, "Thrift message exceeds the {limit}-byte read budget")
            }
            Self::FieldBytesLimitExceeded { limit } => {
                write!(f, "Thrift field exceeds the {limit}-byte field budget")
            }
            Self::ContainerLengthLimitExceeded { limit } => {
                write!(f, "Thrift container exceeds the {limit}-element budget")
            }
            Self::DepthLimitExceeded { limit } => {
                write!(f, "Thrift nesting exceeds the depth budget of {limit}")
            }
            Self::UnknownRetentionLimitExceeded { limit } => {
                write!(
                    f,
                    "retained unknown Thrift fields exceed the {limit}-byte budget"
                )
            }
            Self::EncodeMessageLimitExceeded { limit } => {
                write!(f, "Thrift message exceeds the {limit}-byte write budget")
            }
            Self::AllocationLimitExceeded { limit } => {
                write!(
                    f,
                    "Thrift message exceeds the {limit}-byte allocation budget"
                )
            }
            Self::AllocationFailed { what, size } => {
                write!(f, "failed to allocate {size} bytes for Thrift {what}")
            }
            Self::MissingRequiredField { struct_name, field } => {
                write!(f, "required Thrift field {struct_name}.{field} is missing")
            }
            Self::EmptyUnion { name } => write!(f, "Thrift union {name} has no branch"),
            Self::AmbiguousUnion { name, fields } => {
                write!(f, "Thrift union {name} has {fields} branches set")
            }
            Self::InvalidFieldOrder {
                struct_name,
                field_id,
            } => write!(
                f,
                "Thrift struct {struct_name} declares field {field_id} out of ascending id order"
            ),
            Self::Internal { reason } => write!(f, "internal Thrift decoder error: {reason}"),
            Self::FrameBoundaryViolation { expected, actual } => write!(
                f,
                "Thrift frame payload is {expected} bytes, decoded message is {actual} bytes"
            ),
            Self::MissingResult { method } => {
                write!(f, "Thrift reply for {method} is missing its result")
            }
            Self::UnrecognizedResult { method } => write!(
                f,
                "Thrift reply for {method} has no recognized result and only unknown fields"
            ),
            Self::ApplicationException { kind, message } => {
                write!(f, "Thrift application exception {kind}: {message}")
            }
        }
    }
}

impl std::error::Error for WireError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}
