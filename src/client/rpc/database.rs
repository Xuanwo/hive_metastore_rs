//! Database RPCs and catalog routing.

use std::borrow::Cow;

use crate::client::CatalogClient;
use crate::client::Client;
use crate::client::DropDatabaseOptions;
use crate::client::RpcSemantics;
use crate::client::rpc::catalog::{
    CatalogRoute, catalog_db_name, catalog_db_pattern, ensure_catalog_matches,
    validate_catalog_name,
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

    async fn get_all_databases_routed(&self, route: CatalogRoute<'_>) -> Result<Vec<String>> {
        match route {
            CatalogRoute::Default => self.get_all_databases().await,
            CatalogRoute::Explicit(catalog) => self.get_databases_in_catalog(catalog).await,
        }
    }

    /// Lists every database name in `catalog`.
    async fn get_databases_in_catalog(&self, catalog: &str) -> Result<Vec<String>> {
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
        self.get_databases_routed(CatalogRoute::Default, pattern)
            .await
    }

    async fn get_databases_routed(
        &self,
        route: CatalogRoute<'_>,
        pattern: &str,
    ) -> Result<Vec<String>> {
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
    /// an explicit value, including `"hive"`, routes to that catalog. An
    /// absent `location_uri` omits that field and lets HMS choose the database
    /// location; an explicit URI is sent unchanged.
    pub async fn create_database(&self, database: &Database) -> Result<()> {
        let route = CatalogRoute::from_object(database.catalog_name.as_deref());
        self.create_database_routed(route, database).await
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

        // Only fill in an omitted catalog, and only on the explicit route: a
        // database that already names its catalog is encoded from the caller's
        // value without copying the whole model.
        let database = match (route, database.catalog_name.is_none()) {
            (CatalogRoute::Explicit(catalog), true) => {
                let mut owned = database.clone();
                owned.catalog_name = Some(catalog.to_owned());
                Cow::Owned(owned)
            }
            _ => Cow::Borrowed(database),
        };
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
    /// [`Client::get_database`] or [`CatalogClient::get_database`] and pass it
    /// here to keep unmodelled fields and optional-field presence intact.
    pub async fn alter_database(&self, name: &str, database: &Database) -> Result<()> {
        let route = CatalogRoute::from_object(database.catalog_name.as_deref());
        self.alter_database_routed(route, name, database).await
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
        let database = match (route, database.catalog_name.is_none()) {
            (CatalogRoute::Explicit(catalog), true) => {
                let mut owned = database.clone();
                owned.catalog_name = Some(catalog.to_owned());
                Cow::Owned(owned)
            }
            _ => Cow::Borrowed(database),
        };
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
    ///
    /// For a native database, `delete_data` requests data-file cleanup under
    /// HMS rules and does not remove tables; without `cascade`, the database
    /// must already be empty. A Hive 4 `REMOTE` database drops its local
    /// registration and bypasses the native contents checks and connector
    /// table enumeration and deletion, so `cascade` does not control that path.
    /// For `REMOTE`, `delete_data = false` skips HMS's post-commit directory
    /// cleanup attempt, while `true` can trigger it after the metadata commit.
    /// `options` sets the independent `delete_data` and `cascade` flags; both
    /// default to `false`. See [`DropDatabaseOptions`].
    pub async fn drop_database(&self, name: &str, options: DropDatabaseOptions) -> Result<()> {
        self.drop_database_routed(CatalogRoute::Default, name, options)
            .await
    }

    async fn drop_database_routed(
        &self,
        route: CatalogRoute<'_>,
        name: &str,
        options: DropDatabaseOptions,
    ) -> Result<()> {
        let name = catalog_db_name(route, name)?;
        let args = DropDatabaseArgs {
            name: name.into_owned(),
            delete_data: options.is_delete_data(),
            cascade: options.is_cascade(),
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

impl CatalogClient {
    /// Lists every database name in this handle's catalog.
    pub async fn get_all_databases(&self) -> Result<Vec<String>> {
        self.client().get_all_databases_routed(self.route()).await
    }

    /// Lists database names matching `pattern` in this handle's catalog.
    pub async fn get_databases(&self, pattern: &str) -> Result<Vec<String>> {
        self.client()
            .get_databases_routed(self.route(), pattern)
            .await
    }

    /// Creates a database in this handle's catalog.
    ///
    /// An object that omits `catalog_name` is created in this handle's
    /// catalog; an object that names a different catalog is rejected before
    /// any request is sent.
    pub async fn create_database(&self, database: &Database) -> Result<()> {
        self.client()
            .create_database_routed(self.route(), database)
            .await
    }

    /// Reads one database from this handle's catalog.
    pub async fn get_database(&self, name: &str) -> Result<Database> {
        self.client().get_database_routed(self.route(), name).await
    }

    /// Applies a database object to an existing database in this handle's
    /// catalog.
    ///
    /// An object that omits `catalog_name` is written to this handle's
    /// catalog; an object that names a different catalog is rejected before
    /// any request is sent.
    pub async fn alter_database(&self, name: &str, database: &Database) -> Result<()> {
        self.client()
            .alter_database_routed(self.route(), name, database)
            .await
    }

    /// Drops a database from this handle's catalog.
    ///
    /// For a native database, `delete_data` requests data-file cleanup under
    /// HMS rules and does not remove tables; without `cascade`, the database
    /// must already be empty. A Hive 4 `REMOTE` database drops its local
    /// registration and bypasses the native contents checks and connector
    /// table enumeration and deletion, so `cascade` does not control that path.
    /// For `REMOTE`, `delete_data = false` skips HMS's post-commit directory
    /// cleanup attempt, while `true` can trigger it after the metadata commit.
    /// `options` sets the independent `delete_data` and `cascade` flags; both
    /// default to `false`. See [`DropDatabaseOptions`].
    pub async fn drop_database(&self, name: &str, options: DropDatabaseOptions) -> Result<()> {
        self.client()
            .drop_database_routed(self.route(), name, options)
            .await
    }
}
