//! Table RPCs and catalog routing.

use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::catalog::{catalog_db_name, ensure_catalog_matches, is_default_catalog};
use crate::client::rpc::{
    AlterTableArgs, AlterTableError, AlterTableReqArgs, AlterTableReqError, AlterTableReqResult,
    AlterTableResult, CreateTableArgs, CreateTableError, CreateTableResult, DropTableArgs,
    DropTableError, DropTableResult, GetAllTablesArgs, GetAllTablesError, GetAllTablesResult,
    GetTableObjectsByNameArgs, GetTableObjectsByNameError, GetTableObjectsByNameResult,
    GetTableReqArgs, GetTableReqError, GetTableReqResult, GetTableRequest, is_unknown_method,
    server_error,
};
use crate::error::{Error, Result, Unsupported};
use crate::model::{AlterTableRequest, DEFAULT_CATALOG_NAME, Table};
use crate::wire::Reply;

impl Client {
    /// Lists every table name in a database in the default catalog.
    pub async fn get_all_tables(&self, db_name: &str) -> Result<Vec<String>> {
        self.get_all_tables_in(DEFAULT_CATALOG_NAME, db_name).await
    }

    /// Lists every table name in a database in `catalog`.
    ///
    /// Hive 3.1.3 and later route this as `@catalog#database`. Hive 2.3
    /// returns [`Error::Unsupported`] for a non-default catalog.
    pub async fn get_all_tables_in(&self, catalog: &str, db_name: &str) -> Result<Vec<String>> {
        self.ensure_catalog_support(catalog, "table listing in a non-default catalog")
            .await?;
        let db_name = catalog_db_name(catalog, db_name)?;
        let args = GetAllTablesArgs {
            db_name: db_name.into_owned(),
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

    /// Creates a table in the catalog named by `table.cat_name`.
    ///
    /// When `table.cat_name` is absent, the default catalog is used. On Hive
    /// 2.3 an explicit non-default catalog returns [`Error::Unsupported`]
    /// instead of creating the table in the default catalog.
    pub async fn create_table(&self, table: &Table) -> Result<()> {
        let catalog = table.cat_name.as_deref().unwrap_or(DEFAULT_CATALOG_NAME);
        self.create_table_in(catalog, table).await
    }

    /// Creates a table in `catalog`.
    pub async fn create_table_in(&self, catalog: &str, table: &Table) -> Result<()> {
        self.ensure_catalog_support(catalog, "table creation in a non-default catalog")
            .await?;
        ensure_catalog_matches("Table.cat_name", catalog, table.cat_name.as_deref())?;

        let mut table = table.clone();
        if !is_default_catalog(catalog) && table.cat_name.is_none() {
            table.cat_name = Some(catalog.to_owned());
        }
        let args = CreateTableArgs {
            table,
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

    /// Reads one table from the default catalog through `get_table_req`.
    ///
    /// `get_table_req` is the cross-version request form used on Hive 2.3,
    /// 3.x, and 4.x. The deprecated `get_table` RPC is never called.
    pub async fn get_table(&self, db_name: &str, table_name: &str) -> Result<Table> {
        self.get_table_in(DEFAULT_CATALOG_NAME, db_name, table_name)
            .await
    }

    /// Reads one table from `catalog` through `get_table_req`.
    ///
    /// Hive 3.1.3 and later carry the catalog in `GetTableRequest.catName`.
    /// Hive 2.3 returns [`Error::Unsupported`] for a non-default catalog.
    pub async fn get_table_in(
        &self,
        catalog: &str,
        db_name: &str,
        table_name: &str,
    ) -> Result<Table> {
        self.ensure_catalog_support(catalog, "table lookup in a non-default catalog")
            .await?;
        let cat_name = (!is_default_catalog(catalog)).then(|| catalog.to_owned());
        let args = GetTableReqArgs {
            req: GetTableRequest {
                db_name: db_name.to_owned(),
                tbl_name: table_name.to_owned(),
                cat_name,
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

    /// Reads several tables by name from the default catalog.
    ///
    /// Hive returns only the tables that exist; it does not preserve the order
    /// of `table_names`.
    pub async fn get_table_objects_by_name(
        &self,
        db_name: &str,
        table_names: &[String],
    ) -> Result<Vec<Table>> {
        self.get_table_objects_by_name_in(DEFAULT_CATALOG_NAME, db_name, table_names)
            .await
    }

    /// Reads several tables by name from `catalog`.
    ///
    /// Hive 3.1.3 and later route the legacy string-addressed RPC as
    /// `@catalog#database`. Hive 2.3 returns [`Error::Unsupported`] for a
    /// non-default catalog.
    pub async fn get_table_objects_by_name_in(
        &self,
        catalog: &str,
        db_name: &str,
        table_names: &[String],
    ) -> Result<Vec<Table>> {
        self.ensure_catalog_support(catalog, "table lookup in a non-default catalog")
            .await?;
        let db_name = catalog_db_name(catalog, db_name)?;
        let args = GetTableObjectsByNameArgs {
            db_name: db_name.into_owned(),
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
    /// The catalog comes from `table.cat_name`, or the default catalog when it
    /// is absent. This method works on Hive 2.3, 3.x, and 4.x. It cannot
    /// enforce a conditional update; use [`Client::alter_table_req`] when the
    /// update must be conditional on a table parameter.
    pub async fn alter_table(&self, db_name: &str, table_name: &str, table: &Table) -> Result<()> {
        let catalog = table.cat_name.as_deref().unwrap_or(DEFAULT_CATALOG_NAME);
        self.alter_table_in(catalog, db_name, table_name, table)
            .await
    }

    /// Applies an unconditional table alter in `catalog`.
    pub async fn alter_table_in(
        &self,
        catalog: &str,
        db_name: &str,
        table_name: &str,
        table: &Table,
    ) -> Result<()> {
        self.ensure_catalog_support(catalog, "table alteration in a non-default catalog")
            .await?;
        ensure_catalog_matches("Table.cat_name", catalog, table.cat_name.as_deref())?;

        let db_name = catalog_db_name(catalog, db_name)?;
        let mut table = table.clone();
        if !is_default_catalog(catalog) && table.cat_name.is_none() {
            table.cat_name = Some(catalog.to_owned());
        }
        let args = AlterTableArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            table,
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
    /// The conditional fields `expected_parameter_key` and
    /// `expected_parameter_value` are sent as-is. If the server does not implement
    /// `alter_table_req`, this returns [`Error::Unsupported`]; it never
    /// degrades to the legacy `alter_table` RPC and drops a condition.
    pub async fn alter_table_req(&self, request: &AlterTableRequest) -> Result<()> {
        // Either the request or its nested table may carry the catalog. Use
        // the request field first; alter_table_req_in rejects a disagreement.
        let catalog = request
            .cat_name
            .as_deref()
            .or(request.table.cat_name.as_deref())
            .unwrap_or(DEFAULT_CATALOG_NAME);
        self.alter_table_req_in(catalog, request).await
    }

    /// Applies a table alter through Hive 4's `alter_table_req` in `catalog`.
    pub async fn alter_table_req_in(
        &self,
        catalog: &str,
        request: &AlterTableRequest,
    ) -> Result<()> {
        request.validate().map_err(Error::Config)?;
        self.ensure_catalog_support(catalog, "conditional table alter in a non-default catalog")
            .await?;
        ensure_catalog_matches(
            "AlterTableRequest.cat_name",
            catalog,
            request.cat_name.as_deref(),
        )?;
        ensure_catalog_matches(
            "AlterTableRequest.table.cat_name",
            catalog,
            request.table.cat_name.as_deref(),
        )?;

        let mut request = request.clone();
        if !is_default_catalog(catalog) {
            if request.cat_name.is_none() {
                request.cat_name = Some(catalog.to_owned());
            }
            if request.table.cat_name.is_none() {
                request.table.cat_name = Some(catalog.to_owned());
            }
        }
        let args = AlterTableReqArgs {
            req: request,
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

    /// Drops a table from the default catalog.
    pub async fn drop_table(
        &self,
        db_name: &str,
        table_name: &str,
        delete_data: bool,
    ) -> Result<()> {
        self.drop_table_in(DEFAULT_CATALOG_NAME, db_name, table_name, delete_data)
            .await
    }

    /// Drops a table from `catalog`.
    ///
    /// Hive 3.1.3 and later route this as `@catalog#database`. Hive 2.3
    /// returns [`Error::Unsupported`] for a non-default catalog.
    pub async fn drop_table_in(
        &self,
        catalog: &str,
        db_name: &str,
        table_name: &str,
        delete_data: bool,
    ) -> Result<()> {
        self.ensure_catalog_support(catalog, "table drop in a non-default catalog")
            .await?;
        let db_name = catalog_db_name(catalog, db_name)?;
        let args = DropTableArgs {
            db_name: db_name.into_owned(),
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
