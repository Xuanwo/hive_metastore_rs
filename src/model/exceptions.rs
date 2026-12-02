//! Declared HMS exception payloads.
//!
//! These are only the wire shape of `exception` structs. Public errors live in
//! [`crate::error::ServerError`].

use crate::wire::thrift_struct;

macro_rules! hms_exception {
    ($name:ident) => {
        thrift_struct! {
            pub(crate) struct $name {
                1: required message: String,
            }
        }
    };
}

hms_exception!(MetaException);
hms_exception!(AlreadyExistsException);
hms_exception!(InvalidObjectException);
hms_exception!(NoSuchObjectException);
hms_exception!(InvalidOperationException);
hms_exception!(InvalidInputException);
hms_exception!(UnknownDbException);
