//! Database RPCs and catalog routing.

use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::catalog::{catalog_db_name, ensure_catalog_matches, is_default_catalog};
use crate::client::rpc::{
    AlterDatabaseArgs, AlterDatabaseError, AlterDatabaseResult, CreateDatabaseArgs,
    CreateDatabaseError, CreateDatabaseResult, DropDatabaseArgs, DropDatabaseError,
    DropDatabaseResult, GetAllDatabasesArgs, GetAllDatabasesError, GetAllDatabasesResult,
    GetDatabaseArgs, GetDatabaseError, GetDatabaseResult, GetDatabasesArgs, GetDatabasesError,
    GetDatabasesResult, server_error,
};
use crate::error::Result;
use crate::model::{DEFAULT_CATALOG_NAME, Database};
use crate::wire::Reply;

impl Client {
    /// Lists every database name in the default catalog.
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

    /// Lists every database name in `catalog`.
    ///
    /// Hive 3.1.3 and later accept the catalog-qualified pattern. Hive 2.3
    /// returns [`crate::Error::Unsupported`] for a non-default catalog instead
    /// of listing the default catalog.
    pub async fn get_all_databases_in(&self, catalog: &str) -> Result<Vec<String>> {
        self.ensure_catalog_support(catalog, "database listing in a non-default catalog")
            .await?;
        if is_default_catalog(catalog) {
            return self.get_all_databases().await;
        }
        // An encoded name with a trailing separator means "no database name",
        // which Hive's get_databases treats as every database in the catalog.
        self.get_databases(&format!("@{catalog}#")).await
    }

    /// Lists database names matching `pattern` in the default catalog.
    pub async fn get_databases(&self, pattern: &str) -> Result<Vec<String>> {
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

    /// Lists database names matching `pattern` in `catalog`.
    ///
    /// Hive 3.1.3 and later accept the catalog-qualified pattern. Hive 2.3
    /// returns [`crate::Error::Unsupported`] for a non-default catalog.
    pub async fn get_databases_in(&self, catalog: &str, pattern: &str) -> Result<Vec<String>> {
        self.ensure_catalog_support(catalog, "database listing in a non-default catalog")
            .await?;
        if is_default_catalog(catalog) {
            return self.get_databases(pattern).await;
        }
        if pattern.is_empty() {
            return Err(crate::Error::Config(
                crate::error::ConfigError::InvalidCatalogRoute {
                    reason: "the database pattern is empty; routing it through a catalog would \
                             list every database"
                        .to_owned(),
                },
            ));
        }
        self.get_databases(&format!("@{catalog}#{pattern}")).await
    }

    /// Creates a database in the default catalog.
    ///
    /// If `database.catalog_name` names a non-default catalog, this method
    /// routes through that catalog. On Hive 2.3 such a request returns
    /// [`crate::Error::Unsupported`] instead of creating the database in the
    /// default catalog.
    pub async fn create_database(&self, database: &Database) -> Result<()> {
        let catalog = database
            .catalog_name
            .as_deref()
            .unwrap_or(DEFAULT_CATALOG_NAME);
        self.create_database_in(catalog, database).await
    }

    /// Creates a database in `catalog`.
    ///
    /// The server rejects a duplicate name with
    /// [`crate::error::ServerError::AlreadyExistsException`].
    pub async fn create_database_in(&self, catalog: &str, database: &Database) -> Result<()> {
        self.ensure_catalog_support(catalog, "database creation in a non-default catalog")
            .await?;
        ensure_catalog_matches(
            "Database.catalog_name",
            catalog,
            database.catalog_name.as_deref(),
        )?;

        let mut database = database.clone();
        if !is_default_catalog(catalog) && database.catalog_name.is_none() {
            database.catalog_name = Some(catalog.to_owned());
        }
        let args = CreateDatabaseArgs {
            database,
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

    /// Reads one database from the default catalog.
    pub async fn get_database(&self, name: &str) -> Result<Database> {
        self.get_database_in(DEFAULT_CATALOG_NAME, name).await
    }

    /// Reads one database from `catalog`.
    ///
    /// Hive 3.1.3 and later route this as `@catalog#database`. Hive 2.3
    /// returns [`crate::Error::Unsupported`] for a non-default catalog.
    pub async fn get_database_in(&self, catalog: &str, name: &str) -> Result<Database> {
        self.ensure_catalog_support(catalog, "database lookup in a non-default catalog")
            .await?;
        let name = catalog_db_name(catalog, name)?;
        let args = GetDatabaseArgs {
            name: name.into_owned(),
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
    /// The catalog comes from `database.catalog_name`, or the default catalog
    /// when it is absent. Mutate the object returned by
    /// [`Client::get_database`] or [`Client::get_database_in`] and pass it here
    /// to keep unmodelled fields and optional-field presence intact.
    pub async fn alter_database(&self, name: &str, database: &Database) -> Result<()> {
        let catalog = database
            .catalog_name
            .as_deref()
            .unwrap_or(DEFAULT_CATALOG_NAME);
        self.alter_database_in(catalog, name, database).await
    }

    /// Applies a database object to an existing database in `catalog`.
    pub async fn alter_database_in(
        &self,
        catalog: &str,
        name: &str,
        database: &Database,
    ) -> Result<()> {
        self.ensure_catalog_support(catalog, "database alteration in a non-default catalog")
            .await?;
        ensure_catalog_matches(
            "Database.catalog_name",
            catalog,
            database.catalog_name.as_deref(),
        )?;

        let db_name = catalog_db_name(catalog, name)?;
        let mut database = database.clone();
        if !is_default_catalog(catalog) && database.catalog_name.is_none() {
            database.catalog_name = Some(catalog.to_owned());
        }
        let args = AlterDatabaseArgs {
            db_name: db_name.into_owned(),
            database,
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

    /// Drops a database from the default catalog.
    pub async fn drop_database(&self, name: &str, delete_data: bool, cascade: bool) -> Result<()> {
        self.drop_database_in(DEFAULT_CATALOG_NAME, name, delete_data, cascade)
            .await
    }

    /// Drops a database from `catalog`.
    ///
    /// Hive 3.1.3 and later route this as `@catalog#database`. Hive 2.3
    /// returns [`crate::Error::Unsupported`] for a non-default catalog.
    pub async fn drop_database_in(
        &self,
        catalog: &str,
        name: &str,
        delete_data: bool,
        cascade: bool,
    ) -> Result<()> {
        self.ensure_catalog_support(catalog, "database drop in a non-default catalog")
            .await?;
        let name = catalog_db_name(catalog, name)?;
        let args = DropDatabaseArgs {
            name: name.into_owned(),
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
