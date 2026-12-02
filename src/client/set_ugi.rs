//! Non-secure `set_ugi` identity initialization.

// The generated codec helpers are shared with models that use every method;
// this module only needs the subset used by connection setup.
#![allow(dead_code)]

use std::time::Instant;

use crate::error::{Error, ServerError, TimeoutError, TimeoutStage};
use crate::wire::{Reply, WireConfig, thrift_result, thrift_struct};

use super::connection::Connection;
use super::within_deadline;

thrift_struct! {
    /// `set_ugi` arguments from `hive_metastore.thrift`:
    /// `list<string> set_ugi(1:string user_name, 2:list<string> group_names)`.
    pub(crate) struct SetUgiArgs {
        1: required user_name: String,
        2: required group_names: Vec<String>,
    }
}

thrift_struct! {
    /// The `MetaException` thrown by `set_ugi`.
    pub(crate) struct SetUgiMetaException {
        1: required message: String,
    }
}

thrift_result! {
    /// Result of `set_ugi`.
    pub(crate) struct SetUgiResult {
        success: Vec<String>,
        throws SetUgiError {
            1: Meta(SetUgiMetaException),
        }
    }
}

/// Initializes the non-secure user/group identity on a fresh connection.
///
/// The caller must not pool the connection unless this succeeds. A failure is
/// a connection setup failure: the connection is discarded and the client may
/// try the next endpoint even for a mutating RPC.
pub(crate) async fn initialize(
    connection: &mut Connection,
    user: &str,
    groups: &[String],
    config: WireConfig,
    deadline: Option<Instant>,
) -> Result<(), Error> {
    let args = SetUgiArgs {
        user_name: user.to_owned(),
        group_names: groups.to_vec(),
        unknown_fields: Default::default(),
    };

    let seqid = within_deadline(deadline, connection.send_request(config, "set_ugi", &args))
        .await
        .map_err(|()| {
            Error::Timeout(TimeoutError::new(
                TimeoutStage::Write,
                "timed out while initializing the connection identity with set_ugi",
            ))
        })?
        .map_err(|error| error.error)?;

    let reply = within_deadline(
        deadline,
        connection.receive::<SetUgiResult>(config, "set_ugi", seqid),
    )
    .await
    .map_err(|()| {
        Error::Timeout(TimeoutError::new(
            TimeoutStage::ReadReply,
            "timed out while waiting for the set_ugi reply",
        ))
    })?
    .map_err(|receive| receive.error)?;

    connection.complete_reply();

    match reply {
        Reply::Success(_) => Ok(()),
        Reply::Declared(SetUgiError::Meta(error)) => {
            Err(Error::Server(ServerError::MetaException {
                message: error.message,
            }))
        }
    }
}
