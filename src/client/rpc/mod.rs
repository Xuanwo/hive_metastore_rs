//! Typed HMS RPCs for the Database, Table, Catalog, and Partition domains.

mod args;
pub(crate) mod catalog;
mod database;
mod partition;
mod partition_args;
mod stats;
mod stats_args;
mod table;

use crate::error::{Error, ProtocolErrorKind, ServerError};
use crate::model::{
    AlreadyExistsException, InvalidInputException, InvalidObjectException,
    InvalidOperationException, MetaException, NoSuchObjectException, UnknownDbException,
};

pub(crate) use args::*;
pub(crate) use partition_args::*;
pub(crate) use stats_args::*;

/// Convert a declared HMS exception into the public server-error variant.
pub(crate) trait IntoServerError {
    fn into_server_error(self) -> ServerError;
}

macro_rules! map_exception {
    ($exception:ty, $variant:ident) => {
        impl IntoServerError for $exception {
            fn into_server_error(self) -> ServerError {
                ServerError::$variant {
                    message: self.message,
                }
            }
        }
    };
}

map_exception!(MetaException, MetaException);
map_exception!(AlreadyExistsException, AlreadyExistsException);
map_exception!(InvalidObjectException, InvalidObjectException);
map_exception!(NoSuchObjectException, NoSuchObjectException);
map_exception!(InvalidOperationException, InvalidOperationException);
map_exception!(InvalidInputException, InvalidInputException);
map_exception!(UnknownDbException, UnknownDbException);

pub(crate) fn server_error(exception: impl IntoServerError) -> Error {
    Error::from(exception.into_server_error())
}

/// Returns `true` when the server rejected the method name itself.
///
/// Hive 3.x and earlier reply with a `TApplicationException(UNKNOWN_METHOD)`
/// for RPCs added in Hive 4. The client preserves that definitive reply so a
/// caller gets an `Unsupported` error instead of a transport retry.
pub(crate) fn is_unknown_method(error: &Error) -> bool {
    matches!(
        error.protocol_error(),
        Some(protocol)
            if protocol.kind() == ProtocolErrorKind::ApplicationException
                && protocol.application_error_code() == Some(1)
    )
}
