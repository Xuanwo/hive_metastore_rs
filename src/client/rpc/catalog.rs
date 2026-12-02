//! Catalog RPCs and the shared non-default-catalog routing rules.
//!
//! Hive 3.1.3 and later implement the catalog management RPCs and accept
//! catalog-qualified database names. Hive 2.3 implements neither. A request
//! that names a non-default catalog on Hive 2.3 must fail with
//! [`Error::Unsupported`] instead of being sent against the default catalog.
//!
//! Hive's wire form for a catalog-qualified database name is
//! `@<catalog>#<database>`. Hive 3.1.3 and 4.x parse it in the legacy
//! string-addressed RPCs (`get_database`, `get_databases`, `get_all_tables`,
//! `drop_table`, partition lookups, and so on). Newer request structs also
//! carry an explicit `catName`/`catalogName` field; those are used where the
//! IDL provides them.

use std::borrow::Cow;

use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::{is_unknown_method, server_error};
use crate::error::{ConfigError, Error, Result, Unsupported};
use crate::model::{
    AlreadyExistsException, Catalog, DEFAULT_CATALOG_NAME, InvalidObjectException,
    InvalidOperationException, MetaException, NoSuchObjectException,
};
use crate::wire::{Reply, thrift_result, thrift_struct};

thrift_struct! {
    pub(crate) struct CreateCatalogRequest {
        1: required catalog: Catalog,
    }
}

thrift_struct! {
    pub(crate) struct CreateCatalogArgs {
        1: required catalog: CreateCatalogRequest,
    }
}

thrift_result! {
    pub(crate) struct CreateCatalogResult {
        void,
        throws CreateCatalogError {
            1: AlreadyExists(AlreadyExistsException),
            2: InvalidObject(InvalidObjectException),
            3: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct AlterCatalogRequest {
        1: required name: String,
        2: required new_cat: Catalog,
    }
}

thrift_struct! {
    pub(crate) struct AlterCatalogArgs {
        1: required request: AlterCatalogRequest,
    }
}

thrift_result! {
    pub(crate) struct AlterCatalogResult {
        void,
        throws AlterCatalogError {
            1: NoSuchObject(NoSuchObjectException),
            2: InvalidOperation(InvalidOperationException),
            3: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetCatalogRequest {
        1: required name: String,
    }
}

thrift_struct! {
    pub(crate) struct GetCatalogArgs {
        1: required request: GetCatalogRequest,
    }
}

thrift_struct! {
    pub(crate) struct GetCatalogResponse {
        1: required catalog: Catalog,
    }
}

thrift_result! {
    pub(crate) struct GetCatalogResult {
        success: GetCatalogResponse,
        throws GetCatalogError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetCatalogsArgs {}
}

thrift_struct! {
    pub(crate) struct GetCatalogsResponse {
        1: required names: Vec<String>,
    }
}

thrift_result! {
    pub(crate) struct GetCatalogsResult {
        success: GetCatalogsResponse,
        throws GetCatalogsError {
            1: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct DropCatalogRequest {
        1: required name: String,
    }
}

thrift_struct! {
    pub(crate) struct DropCatalogArgs {
        1: required request: DropCatalogRequest,
    }
}

thrift_result! {
    pub(crate) struct DropCatalogResult {
        void,
        throws DropCatalogError {
            1: NoSuchObject(NoSuchObjectException),
            2: InvalidOperation(InvalidOperationException),
            3: Meta(MetaException),
        }
    }
}

/// Returns `true` when `catalog` is the default Hive catalog name.
pub(crate) fn is_default_catalog(catalog: &str) -> bool {
    catalog == DEFAULT_CATALOG_NAME
}

/// Validates a catalog name before it is placed in a routing argument.
pub(crate) fn validate_catalog_name(catalog: &str) -> Result<()> {
    if catalog.is_empty() {
        return Err(Error::Config(ConfigError::InvalidCatalogRoute {
            reason: "the catalog name is empty".to_owned(),
        }));
    }
    if catalog.contains('#') {
        return Err(Error::Config(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the catalog name {catalog:?} contains '#' which Hive uses as its catalog/database separator"
            ),
        }));
    }
    if catalog.starts_with('@') {
        return Err(Error::Config(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the catalog name {catalog:?} starts with '@' which Hive uses as its catalog marker"
            ),
        }));
    }
    Ok(())
}

/// Rejects an object whose embedded catalog disagrees with the routed one.
pub(crate) fn ensure_catalog_matches(
    field: &str,
    routed: &str,
    embedded: Option<&str>,
) -> Result<()> {
    if let Some(embedded) = embedded {
        if embedded != routed {
            return Err(catalog_mismatch(field, routed, embedded));
        }
    }
    Ok(())
}

/// Rejects an object whose embedded catalog disagrees with the routed one.
pub(crate) fn catalog_mismatch(field: &str, routed: &str, object: &str) -> Error {
    Error::Config(ConfigError::InvalidCatalogRoute {
        reason: format!(
            "{field} names catalog {object:?}, but the request routes to catalog {routed:?}"
        ),
    })
}

/// Returns the database name to put on the wire for `catalog`.
///
/// The default catalog keeps the unqualified name so Hive 2.3 behavior and
/// existing default-catalog requests are unchanged. A non-default catalog is
/// encoded as `@<catalog>#<database>` on Hive 3.1.3 and later. Empty database
/// names and names ending in Hive's empty-database marker would be parsed as a
/// different request and are rejected before sending.
pub(crate) fn catalog_db_name<'a>(catalog: &str, db_name: &'a str) -> Result<Cow<'a, str>> {
    validate_catalog_name(catalog)?;
    if is_default_catalog(catalog) {
        return Ok(Cow::Borrowed(db_name));
    }
    if db_name.is_empty() {
        return Err(Error::Config(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the database name is empty; routing it through catalog {catalog:?} would list every database"
            ),
        }));
    }
    if db_name.ends_with('!') {
        return Err(Error::Config(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the database name {db_name:?} ends with '!' which Hive uses as its empty-name marker"
            ),
        }));
    }
    Ok(Cow::Owned(format!("@{catalog}#{db_name}")))
}

/// Maps a definitive `UNKNOWN_METHOD` reply to an explicit unsupported error.
pub(crate) fn unsupported_catalog(feature: &str, error: &Error) -> Error {
    Error::Unsupported(Unsupported::new(
        feature,
        format!(
            "the connected Hive Metastore does not implement catalog RPCs or catalog-qualified \
             database names (Hive 2.3); refusing to silently use the default catalog (server: \
             {error})"
        ),
    ))
}

/// Returns the same unsupported error after a previous capability probe failed.
pub(crate) fn unsupported_catalog_cached(feature: &str) -> Error {
    Error::Unsupported(Unsupported::new(
        feature,
        "the connected Hive Metastore previously replied UNKNOWN_METHOD to get_catalogs \
         (Hive 2.3); refusing to silently use the default catalog",
    ))
}

impl Client {
    /// Creates a catalog.
    ///
    /// Hive 3.1.3 and later implement this RPC. Hive 2.3 returns
    /// [`Error::Unsupported`].
    pub async fn create_catalog(&self, catalog: &Catalog) -> Result<()> {
        let args = CreateCatalogArgs {
            catalog: CreateCatalogRequest {
                catalog: catalog.clone(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute::<_, CreateCatalogResult>("create_catalog", &args, RpcSemantics::Mutating)
            .await
        {
            Ok(reply) => reply,
            Err(error) if is_unknown_method(&error) => {
                return Err(unsupported_catalog("catalog creation", &error));
            }
            Err(error) => return Err(error),
        };
        match reply {
            Reply::Success(()) => Ok(()),
            Reply::Declared(CreateCatalogError::AlreadyExists(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(CreateCatalogError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(CreateCatalogError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Reads one catalog.
    ///
    /// Hive 3.1.3 and later implement this RPC. Hive 2.3 returns
    /// [`Error::Unsupported`].
    pub async fn get_catalog(&self, name: &str) -> Result<Catalog> {
        let args = GetCatalogArgs {
            request: GetCatalogRequest {
                name: name.to_owned(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute::<_, GetCatalogResult>("get_catalog", &args, RpcSemantics::ReadOnly)
            .await
        {
            Ok(reply) => reply,
            Err(error) if is_unknown_method(&error) => {
                return Err(unsupported_catalog("catalog lookup", &error));
            }
            Err(error) => return Err(error),
        };
        match reply {
            Reply::Success(response) => Ok(response.catalog),
            Reply::Declared(GetCatalogError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetCatalogError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Lists every catalog name.
    ///
    /// Hive 3.1.3 and later implement this RPC. Hive 2.3 returns
    /// [`Error::Unsupported`].
    pub async fn get_catalogs(&self) -> Result<Vec<String>> {
        let args = GetCatalogsArgs {
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute::<_, GetCatalogsResult>("get_catalogs", &args, RpcSemantics::ReadOnly)
            .await
        {
            Ok(reply) => reply,
            Err(error) if is_unknown_method(&error) => {
                return Err(unsupported_catalog("catalog listing", &error));
            }
            Err(error) => return Err(error),
        };
        match reply {
            Reply::Success(response) => Ok(response.names),
            Reply::Declared(GetCatalogsError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Applies a catalog object to an existing catalog.
    ///
    /// Hive 3.1.3 and later implement this RPC. Hive 2.3 returns
    /// [`Error::Unsupported`].
    pub async fn alter_catalog(&self, name: &str, catalog: &Catalog) -> Result<()> {
        let args = AlterCatalogArgs {
            request: AlterCatalogRequest {
                name: name.to_owned(),
                new_cat: catalog.clone(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute::<_, AlterCatalogResult>("alter_catalog", &args, RpcSemantics::Mutating)
            .await
        {
            Ok(reply) => reply,
            Err(error) if is_unknown_method(&error) => {
                return Err(unsupported_catalog("catalog alteration", &error));
            }
            Err(error) => return Err(error),
        };
        match reply {
            Reply::Success(()) => Ok(()),
            Reply::Declared(AlterCatalogError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AlterCatalogError::InvalidOperation(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AlterCatalogError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Drops a catalog.
    ///
    /// Hive 3.1.3 and later implement this RPC. Hive 2.3 returns
    /// [`Error::Unsupported`].
    pub async fn drop_catalog(&self, name: &str) -> Result<()> {
        let args = DropCatalogArgs {
            request: DropCatalogRequest {
                name: name.to_owned(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute::<_, DropCatalogResult>("drop_catalog", &args, RpcSemantics::Mutating)
            .await
        {
            Ok(reply) => reply,
            Err(error) if is_unknown_method(&error) => {
                return Err(unsupported_catalog("catalog drop", &error));
            }
            Err(error) => return Err(error),
        };
        match reply {
            Reply::Success(()) => Ok(()),
            Reply::Declared(DropCatalogError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DropCatalogError::InvalidOperation(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DropCatalogError::Meta(exception)) => Err(server_error(exception)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_catalog_keeps_unqualified_database_names() {
        assert_eq!(catalog_db_name("hive", "analytics").unwrap(), "analytics");
    }

    #[test]
    fn non_default_catalog_uses_hive_catalog_marker() {
        assert_eq!(
            catalog_db_name("analytics", "events").unwrap(),
            "@analytics#events"
        );
    }

    #[test]
    fn invalid_catalog_routes_are_rejected_before_sending() {
        assert!(matches!(
            catalog_db_name("", "events"),
            Err(Error::Config(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name("bad#catalog", "events"),
            Err(Error::Config(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name("@catalog", "events"),
            Err(Error::Config(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name("analytics", ""),
            Err(Error::Config(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name("analytics", "database!"),
            Err(Error::Config(ConfigError::InvalidCatalogRoute { .. }))
        ));
    }

    #[test]
    fn mismatched_embedded_catalog_is_rejected() {
        assert!(ensure_catalog_matches("Table.cat_name", "a", Some("a")).is_ok());
        assert!(matches!(
            ensure_catalog_matches("Table.cat_name", "a", Some("b")),
            Err(Error::Config(ConfigError::InvalidCatalogRoute { .. }))
        ));
    }
}
