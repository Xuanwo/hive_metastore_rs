//! Table RPCs and catalog routing.

use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::catalog::{
    CatalogRoute, catalog_db_name, ensure_catalog_matches, validate_db_name,
};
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
    /// Lists every table name in a database in the server's default catalog.
    pub async fn get_all_tables(&self, db_name: &str) -> Result<Vec<String>> {
        self.get_all_tables_routed(CatalogRoute::Default, db_name)
            .await
    }

    /// Lists every table name in a database in an explicit `catalog`.
    pub async fn get_all_tables_in(&self, catalog: &str, db_name: &str) -> Result<Vec<String>> {
        self.get_all_tables_routed(CatalogRoute::Explicit(catalog), db_name)
            .await
    }

    async fn get_all_tables_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
    ) -> Result<Vec<String>> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetAllTablesArgs {
            db_name: db_name.into_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, GetAllTablesResult>(
                route,
                "table listing in an explicit catalog",
                "get_all_tables",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(names) => Ok(names),
            Reply::Declared(GetAllTablesError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Creates a table in the catalog named by `table.cat_name`.
    ///
    /// An absent `cat_name` omits the catalog and uses the server default; an
    /// explicit value, including `"hive"`, routes to that catalog.
    pub async fn create_table(&self, table: &Table) -> Result<()> {
        let route = CatalogRoute::from_object(table.cat_name.as_deref());
        self.create_table_routed(route, table).await
    }

    /// Creates a table in an explicit `catalog`.
    pub async fn create_table_in(&self, catalog: &str, table: &Table) -> Result<()> {
        self.create_table_routed(CatalogRoute::Explicit(catalog), table)
            .await
    }

    async fn create_table_routed(&self, route: CatalogRoute<'_>, table: &Table) -> Result<()> {
        ensure_catalog_matches("Table.cat_name", route.name(), table.cat_name.as_deref())?;
        validate_db_name(&table.db_name)?;

        let mut table = table.clone();
        if let CatalogRoute::Explicit(catalog) = route {
            if table.cat_name.is_none() {
                table.cat_name = Some(catalog.to_owned());
            }
        }
        let args = CreateTableArgs {
            table,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, CreateTableResult>(
                route,
                "table creation in an explicit catalog",
                "create_table",
                &args,
                RpcSemantics::Mutating,
            )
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

    /// Reads one table from the server's default catalog through
    /// `get_table_req`.
    ///
    /// `get_table_req` is the cross-version request form used on Hive 2.3,
    /// 3.x, and 4.x. The deprecated `get_table` RPC is never called.
    pub async fn get_table(&self, db_name: &str, table_name: &str) -> Result<Table> {
        self.get_table_routed(CatalogRoute::Default, db_name, table_name)
            .await
    }

    /// Reads one table from an explicit `catalog` through `get_table_req`.
    pub async fn get_table_in(
        &self,
        catalog: &str,
        db_name: &str,
        table_name: &str,
    ) -> Result<Table> {
        self.get_table_routed(CatalogRoute::Explicit(catalog), db_name, table_name)
            .await
    }

    async fn get_table_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
    ) -> Result<Table> {
        validate_db_name(db_name)?;
        let cat_name = route.name().map(str::to_owned);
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
            .execute_routed::<_, GetTableReqResult>(
                route,
                "table lookup in an explicit catalog",
                "get_table_req",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(result) => Ok(result.table),
            Reply::Declared(GetTableReqError::Meta(exception)) => Err(server_error(exception)),
            Reply::Declared(GetTableReqError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Reads several tables by name from the server's default catalog.
    ///
    /// Hive returns only the tables that exist; it does not preserve the order
    /// of `table_names`.
    pub async fn get_table_objects_by_name(
        &self,
        db_name: &str,
        table_names: &[String],
    ) -> Result<Vec<Table>> {
        self.get_table_objects_by_name_routed(CatalogRoute::Default, db_name, table_names)
            .await
    }

    /// Reads several tables by name from an explicit `catalog`.
    pub async fn get_table_objects_by_name_in(
        &self,
        catalog: &str,
        db_name: &str,
        table_names: &[String],
    ) -> Result<Vec<Table>> {
        self.get_table_objects_by_name_routed(CatalogRoute::Explicit(catalog), db_name, table_names)
            .await
    }

    async fn get_table_objects_by_name_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_names: &[String],
    ) -> Result<Vec<Table>> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetTableObjectsByNameArgs {
            db_name: db_name.into_owned(),
            table_names: table_names.to_vec(),
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, GetTableObjectsByNameResult>(
                route,
                "table lookup in an explicit catalog",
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
    /// The catalog comes from `table.cat_name`. An absent field omits the
    /// catalog and uses the server default; an explicit value, including
    /// `"hive"`, routes to that catalog. This method works on Hive 2.3, 3.x,
    /// and 4.x. It cannot enforce a conditional update; use
    /// [`Client::alter_table_req`] when the update must be conditional on a
    /// table parameter.
    pub async fn alter_table(&self, db_name: &str, table_name: &str, table: &Table) -> Result<()> {
        let route = CatalogRoute::from_object(table.cat_name.as_deref());
        self.alter_table_routed(route, db_name, table_name, table)
            .await
    }

    /// Applies an unconditional table alter in an explicit `catalog`.
    pub async fn alter_table_in(
        &self,
        catalog: &str,
        db_name: &str,
        table_name: &str,
        table: &Table,
    ) -> Result<()> {
        self.alter_table_routed(CatalogRoute::Explicit(catalog), db_name, table_name, table)
            .await
    }

    async fn alter_table_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        table: &Table,
    ) -> Result<()> {
        ensure_catalog_matches("Table.cat_name", route.name(), table.cat_name.as_deref())?;

        let db_name = catalog_db_name(route, db_name)?;
        let mut table = table.clone();
        if let CatalogRoute::Explicit(catalog) = route {
            if table.cat_name.is_none() {
                table.cat_name = Some(catalog.to_owned());
            }
        }
        let args = AlterTableArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            table,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, AlterTableResult>(
                route,
                "table alteration in an explicit catalog",
                "alter_table",
                &args,
                RpcSemantics::Mutating,
            )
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
    /// `expected_parameter_value` are sent as-is. If the server does not
    /// implement `alter_table_req`, this returns [`Error::Unsupported`]; it
    /// never degrades to the legacy `alter_table` RPC and drops a condition.
    pub async fn alter_table_req(&self, request: &AlterTableRequest) -> Result<()> {
        // Either the request or its nested table may carry the catalog. Use
        // the request field first; the routed implementation rejects a
        // disagreement.
        let route = CatalogRoute::from_object(
            request
                .cat_name
                .as_deref()
                .or(request.table.cat_name.as_deref()),
        );
        self.alter_table_req_routed(route, request).await
    }

    /// Applies a table alter through Hive 4's `alter_table_req` in an explicit
    /// `catalog`.
    pub async fn alter_table_req_in(
        &self,
        catalog: &str,
        request: &AlterTableRequest,
    ) -> Result<()> {
        self.alter_table_req_routed(CatalogRoute::Explicit(catalog), request)
            .await
    }

    async fn alter_table_req_routed(
        &self,
        route: CatalogRoute<'_>,
        request: &AlterTableRequest,
    ) -> Result<()> {
        request.validate().map_err(Error::Config)?;
        ensure_catalog_matches(
            "AlterTableRequest.cat_name",
            route.name(),
            request.cat_name.as_deref(),
        )?;
        ensure_catalog_matches(
            "AlterTableRequest.table.cat_name",
            route.name(),
            request.table.cat_name.as_deref(),
        )?;
        validate_db_name(&request.db_name)?;

        let mut request = request.clone();
        if let CatalogRoute::Explicit(catalog) = route {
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
            .execute_routed::<_, AlterTableReqResult>(
                route,
                "conditional table alter in an explicit catalog",
                "alter_table_req",
                &args,
                RpcSemantics::Mutating,
            )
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

    /// Drops a table from the server's default catalog.
    pub async fn drop_table(
        &self,
        db_name: &str,
        table_name: &str,
        delete_data: bool,
    ) -> Result<()> {
        self.drop_table_routed(CatalogRoute::Default, db_name, table_name, delete_data)
            .await
    }

    /// Drops a table from an explicit `catalog`.
    pub async fn drop_table_in(
        &self,
        catalog: &str,
        db_name: &str,
        table_name: &str,
        delete_data: bool,
    ) -> Result<()> {
        self.drop_table_routed(
            CatalogRoute::Explicit(catalog),
            db_name,
            table_name,
            delete_data,
        )
        .await
    }

    async fn drop_table_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        delete_data: bool,
    ) -> Result<()> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = DropTableArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            delete_data,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, DropTableResult>(
                route,
                "table drop in an explicit catalog",
                "drop_table",
                &args,
                RpcSemantics::Mutating,
            )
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
