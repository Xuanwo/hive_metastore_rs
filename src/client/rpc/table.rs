//! Table RPCs.

use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::{
    AlterTableArgs, AlterTableError, AlterTableReqArgs, AlterTableReqError, AlterTableReqResult,
    AlterTableResult, CreateTableArgs, CreateTableError, CreateTableResult, DropTableArgs,
    DropTableError, DropTableResult, GetAllTablesArgs, GetAllTablesError, GetAllTablesResult,
    GetTableObjectsByNameArgs, GetTableObjectsByNameError, GetTableObjectsByNameResult,
    GetTableReqArgs, GetTableReqError, GetTableReqResult, GetTableRequest, is_unknown_method,
    server_error,
};
use crate::error::{Error, Result, Unsupported};
use crate::model::{AlterTableRequest, Table};
use crate::wire::Reply;

impl Client {
    /// Lists every table name in a database.
    pub async fn get_all_tables(&self, db_name: &str) -> Result<Vec<String>> {
        let args = GetAllTablesArgs {
            db_name: db_name.to_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetAllTablesResult>("get_all_tables", &args, RpcSemantics::ReadOnly)
            .await?
        {
            Reply::Success(names) => Ok(names),
            Reply::Declared(GetAllTablesError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Creates a table.
    pub async fn create_table(&self, table: &Table) -> Result<()> {
        let args = CreateTableArgs {
            table: table.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, CreateTableResult>("create_table", &args, RpcSemantics::Mutating)
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(CreateTableError::AlreadyExists(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(CreateTableError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(CreateTableError::Meta(exception)) => Err(server_error(exception)),
            Reply::Declared(CreateTableError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Reads one table through `get_table_req`.
    ///
    /// `get_table_req` is the cross-version request form used on Hive 2.3,
    /// 3.x, and 4.x. The deprecated `get_table` RPC is never called.
    pub async fn get_table(&self, db_name: &str, table_name: &str) -> Result<Table> {
        let args = GetTableReqArgs {
            req: GetTableRequest {
                db_name: db_name.to_owned(),
                tbl_name: table_name.to_owned(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetTableReqResult>("get_table_req", &args, RpcSemantics::ReadOnly)
            .await?
        {
            Reply::Success(result) => Ok(result.table),
            Reply::Declared(GetTableReqError::Meta(exception)) => Err(server_error(exception)),
            Reply::Declared(GetTableReqError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Reads several tables by name.
    ///
    /// Hive returns only the tables that exist; it does not preserve the order
    /// of `table_names`.
    pub async fn get_table_objects_by_name(
        &self,
        db_name: &str,
        table_names: &[String],
    ) -> Result<Vec<Table>> {
        let args = GetTableObjectsByNameArgs {
            db_name: db_name.to_owned(),
            table_names: table_names.to_vec(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetTableObjectsByNameResult>(
                "get_table_objects_by_name",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(tables) => Ok(tables),
            Reply::Declared(GetTableObjectsByNameError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetTableObjectsByNameError::InvalidOperation(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetTableObjectsByNameError::UnknownDb(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Applies an unconditional table alter through the legacy
    /// `alter_table` RPC.
    ///
    /// This method works on Hive 2.3, 3.x, and 4.x. It cannot enforce a
    /// conditional update. Use [`Client::alter_table_req`] when the update
    /// must be conditional on a table parameter.
    pub async fn alter_table(&self, db_name: &str, table_name: &str, table: &Table) -> Result<()> {
        let args = AlterTableArgs {
            db_name: db_name.to_owned(),
            table_name: table_name.to_owned(),
            table: table.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, AlterTableResult>("alter_table", &args, RpcSemantics::Mutating)
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(AlterTableError::InvalidOperation(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AlterTableError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Applies a table alter through Hive 4's `alter_table_req`.
    ///
    /// The request is sent as-is, including `expected_parameter_key` and
    /// `expected_parameter_value`. If the server does not implement
    /// `alter_table_req`, this returns [`Error::Unsupported`]; it never
    /// degrades to the legacy `alter_table` RPC and drops a condition.
    pub async fn alter_table_req(&self, request: &AlterTableRequest) -> Result<()> {
        request.validate().map_err(Error::Config)?;
        let args = AlterTableReqArgs {
            req: request.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, AlterTableReqResult>("alter_table_req", &args, RpcSemantics::Mutating)
            .await
        {
            Ok(Reply::Success(_)) => Ok(()),
            Ok(Reply::Declared(AlterTableReqError::InvalidOperation(exception))) => {
                Err(server_error(exception))
            }
            Ok(Reply::Declared(AlterTableReqError::Meta(exception))) => {
                Err(server_error(exception))
            }
            Err(error) if is_unknown_method(&error) => Err(Error::Unsupported(Unsupported::new(
                "conditional table alter",
                format!(
                    "the connected Hive Metastore does not implement alter_table_req; \
                         refusing to drop the expected-parameter condition (server: {error})"
                ),
            ))),
            Err(error) => Err(error),
        }
    }

    /// Drops a table.
    pub async fn drop_table(
        &self,
        db_name: &str,
        table_name: &str,
        delete_data: bool,
    ) -> Result<()> {
        let args = DropTableArgs {
            db_name: db_name.to_owned(),
            table_name: table_name.to_owned(),
            delete_data,
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, DropTableResult>("drop_table", &args, RpcSemantics::Mutating)
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(DropTableError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DropTableError::Meta(exception)) => Err(server_error(exception)),
        }
    }
}
