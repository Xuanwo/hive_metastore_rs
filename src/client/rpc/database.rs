//! Database RPCs.

use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::{
    AlterDatabaseArgs, AlterDatabaseError, AlterDatabaseResult, CreateDatabaseArgs,
    CreateDatabaseError, CreateDatabaseResult, DropDatabaseArgs, DropDatabaseError,
    DropDatabaseResult, GetAllDatabasesArgs, GetAllDatabasesError, GetAllDatabasesResult,
    GetDatabaseArgs, GetDatabaseError, GetDatabaseResult, server_error,
};
use crate::error::Result;
use crate::model::Database;
use crate::wire::Reply;

impl Client {
    /// Lists every database name.
    pub async fn get_all_databases(&self) -> Result<Vec<String>> {
        let args = GetAllDatabasesArgs {
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetAllDatabasesResult>("get_all_databases", &args, RpcSemantics::ReadOnly)
            .await?
        {
            Reply::Success(names) => Ok(names),
            Reply::Declared(GetAllDatabasesError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Creates a database.
    ///
    /// The server rejects a duplicate name with
    /// [`crate::error::ServerError::AlreadyExistsException`].
    pub async fn create_database(&self, database: &Database) -> Result<()> {
        let args = CreateDatabaseArgs {
            database: database.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, CreateDatabaseResult>("create_database", &args, RpcSemantics::Mutating)
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(CreateDatabaseError::AlreadyExists(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(CreateDatabaseError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(CreateDatabaseError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Reads one database.
    pub async fn get_database(&self, name: &str) -> Result<Database> {
        let args = GetDatabaseArgs {
            name: name.to_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetDatabaseResult>("get_database", &args, RpcSemantics::ReadOnly)
            .await?
        {
            Reply::Success(database) => Ok(database),
            Reply::Declared(GetDatabaseError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetDatabaseError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Applies a database object to an existing database.
    ///
    /// Mutate the object returned by [`Client::get_database`] and pass it here
    /// to keep unmodelled fields and optional-field presence intact.
    pub async fn alter_database(&self, name: &str, database: &Database) -> Result<()> {
        let args = AlterDatabaseArgs {
            db_name: name.to_owned(),
            database: database.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, AlterDatabaseResult>("alter_database", &args, RpcSemantics::Mutating)
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(AlterDatabaseError::Meta(exception)) => Err(server_error(exception)),
            Reply::Declared(AlterDatabaseError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Drops a database.
    pub async fn drop_database(&self, name: &str, delete_data: bool, cascade: bool) -> Result<()> {
        let args = DropDatabaseArgs {
            name: name.to_owned(),
            delete_data,
            cascade,
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, DropDatabaseResult>("drop_database", &args, RpcSemantics::Mutating)
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(DropDatabaseError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DropDatabaseError::InvalidOperation(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DropDatabaseError::Meta(exception)) => Err(server_error(exception)),
        }
    }
}
