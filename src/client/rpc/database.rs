//! Database RPCs and catalog routing.

use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::catalog::{
    CatalogRoute, catalog_db_name, catalog_db_pattern, ensure_catalog_matches,
    validate_catalog_name, validate_db_pattern,
};
use crate::client::rpc::{
    AlterDatabaseArgs, AlterDatabaseError, AlterDatabaseResult, CreateDatabaseArgs,
    CreateDatabaseError, CreateDatabaseResult, DropDatabaseArgs, DropDatabaseError,
    DropDatabaseResult, GetAllDatabasesArgs, GetAllDatabasesError, GetAllDatabasesResult,
    GetDatabaseArgs, GetDatabaseError, GetDatabaseResult, GetDatabasesArgs, GetDatabasesError,
    GetDatabasesResult, server_error,
};
use crate::error::Result;
use crate::model::Database;
use crate::wire::Reply;

impl Client {
    /// Lists every database name in the server's default catalog.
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

    /// Lists every database name in an explicit `catalog`.
    pub async fn get_all_databases_in(&self, catalog: &str) -> Result<Vec<String>> {
        validate_catalog_name(catalog)?;
        let args = GetDatabasesArgs {
            // A trailing separator means "no database name" to Hive, which
            // lists every database in the catalog.
            pattern: format!("@{catalog}#"),
            unknown_fields: Default::default(),
        };
        match self
            .execute_in_catalog::<_, GetDatabasesResult>(
                catalog,
                "database listing in an explicit catalog",
                "get_databases",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(names) => Ok(names),
            Reply::Declared(GetDatabasesError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Lists database names matching `pattern` in the server's default catalog.
    pub async fn get_databases(&self, pattern: &str) -> Result<Vec<String>> {
        validate_db_pattern(pattern)?;
        let args = GetDatabasesArgs {
            pattern: pattern.to_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetDatabasesResult>("get_databases", &args, RpcSemantics::ReadOnly)
            .await?
        {
            Reply::Success(names) => Ok(names),
            Reply::Declared(GetDatabasesError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Lists database names matching `pattern` in an explicit `catalog`.
    pub async fn get_databases_in(&self, catalog: &str, pattern: &str) -> Result<Vec<String>> {
        let route = CatalogRoute::Explicit(catalog);
        let pattern = catalog_db_pattern(route, pattern)?;
        let args = GetDatabasesArgs {
            pattern: pattern.into_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, GetDatabasesResult>(
                route,
                "database listing in an explicit catalog",
                "get_databases",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(names) => Ok(names),
            Reply::Declared(GetDatabasesError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Creates a database in the catalog named by `database.catalog_name`.
    ///
    /// An absent `catalog_name` omits the catalog and uses the server default;
    /// an explicit value, including `"hive"`, routes to that catalog.
    pub async fn create_database(&self, database: &Database) -> Result<()> {
        let route = CatalogRoute::from_object(database.catalog_name.as_deref());
        self.create_database_routed(route, database).await
    }

    /// Creates a database in an explicit `catalog`.
    pub async fn create_database_in(&self, catalog: &str, database: &Database) -> Result<()> {
        self.create_database_routed(CatalogRoute::Explicit(catalog), database)
            .await
    }

    async fn create_database_routed(
        &self,
        route: CatalogRoute<'_>,
        database: &Database,
    ) -> Result<()> {
        ensure_catalog_matches(
            "Database.catalog_name",
            route.name(),
            database.catalog_name.as_deref(),
        )?;

        let mut database = database.clone();
        if let CatalogRoute::Explicit(catalog) = route {
            if database.catalog_name.is_none() {
                database.catalog_name = Some(catalog.to_owned());
            }
        }
        let args = CreateDatabaseArgs {
            database,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, CreateDatabaseResult>(
                route,
                "database creation in an explicit catalog",
                "create_database",
                &args,
                RpcSemantics::Mutating,
            )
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

    /// Reads one database from the server's default catalog.
    pub async fn get_database(&self, name: &str) -> Result<Database> {
        self.get_database_routed(CatalogRoute::Default, name).await
    }

    /// Reads one database from an explicit `catalog`.
    pub async fn get_database_in(&self, catalog: &str, name: &str) -> Result<Database> {
        self.get_database_routed(CatalogRoute::Explicit(catalog), name)
            .await
    }

    async fn get_database_routed(&self, route: CatalogRoute<'_>, name: &str) -> Result<Database> {
        let name = catalog_db_name(route, name)?;
        let args = GetDatabaseArgs {
            name: name.into_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, GetDatabaseResult>(
                route,
                "database lookup in an explicit catalog",
                "get_database",
                &args,
                RpcSemantics::ReadOnly,
            )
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
    /// The catalog comes from `database.catalog_name`. An absent field omits
    /// the catalog and uses the server default; an explicit value, including
    /// `"hive"`, routes to that catalog. Mutate the object returned by
    /// [`Client::get_database`] or [`Client::get_database_in`] and pass it here
    /// to keep unmodelled fields and optional-field presence intact.
    pub async fn alter_database(&self, name: &str, database: &Database) -> Result<()> {
        let route = CatalogRoute::from_object(database.catalog_name.as_deref());
        self.alter_database_routed(route, name, database).await
    }

    /// Applies a database object to an existing database in an explicit
    /// `catalog`.
    pub async fn alter_database_in(
        &self,
        catalog: &str,
        name: &str,
        database: &Database,
    ) -> Result<()> {
        self.alter_database_routed(CatalogRoute::Explicit(catalog), name, database)
            .await
    }

    async fn alter_database_routed(
        &self,
        route: CatalogRoute<'_>,
        name: &str,
        database: &Database,
    ) -> Result<()> {
        ensure_catalog_matches(
            "Database.catalog_name",
            route.name(),
            database.catalog_name.as_deref(),
        )?;

        let db_name = catalog_db_name(route, name)?;
        let mut database = database.clone();
        if let CatalogRoute::Explicit(catalog) = route {
            if database.catalog_name.is_none() {
                database.catalog_name = Some(catalog.to_owned());
            }
        }
        let args = AlterDatabaseArgs {
            db_name: db_name.into_owned(),
            database,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, AlterDatabaseResult>(
                route,
                "database alteration in an explicit catalog",
                "alter_database",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(AlterDatabaseError::Meta(exception)) => Err(server_error(exception)),
            Reply::Declared(AlterDatabaseError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Drops a database from the server's default catalog.
    pub async fn drop_database(&self, name: &str, delete_data: bool, cascade: bool) -> Result<()> {
        self.drop_database_routed(CatalogRoute::Default, name, delete_data, cascade)
            .await
    }

    /// Drops a database from an explicit `catalog`.
    pub async fn drop_database_in(
        &self,
        catalog: &str,
        name: &str,
        delete_data: bool,
        cascade: bool,
    ) -> Result<()> {
        self.drop_database_routed(CatalogRoute::Explicit(catalog), name, delete_data, cascade)
            .await
    }

    async fn drop_database_routed(
        &self,
        route: CatalogRoute<'_>,
        name: &str,
        delete_data: bool,
        cascade: bool,
    ) -> Result<()> {
        let name = catalog_db_name(route, name)?;
        let args = DropDatabaseArgs {
            name: name.into_owned(),
            delete_data,
            cascade,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, DropDatabaseResult>(
                route,
                "database drop in an explicit catalog",
                "drop_database",
                &args,
                RpcSemantics::Mutating,
            )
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
