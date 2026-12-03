//! Catalog RPCs and the shared non-default-catalog routing rules.
//!
//! Hive 3.1.3 and later implement the catalog management RPCs and accept
//! catalog-qualified database names. Hive 2.3 implements neither. A request
//! that names a non-default catalog on Hive 2.3 must fail with
//! [`Unsupported`] instead of being sent against the default catalog.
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
    AlreadyExistsException, Catalog, InvalidObjectException, InvalidOperationException,
    MetaException, NoSuchObjectException,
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

/// Where a request gets its catalog.
///
/// `Default` is the omission form: the request is sent without a catalog name
/// and uses whatever catalog the server is configured to use. `Explicit` names
/// a catalog, including the conventional `hive` name. Keeping these separate
/// matters on a modern HMS whose configured default is not `hive`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CatalogRoute<'a> {
    /// The caller did not name a catalog.
    Default,
    /// The caller named a catalog explicitly.
    Explicit(&'a str),
}

impl<'a> CatalogRoute<'a> {
    /// Builds a route from a model's optional catalog field.
    pub(crate) fn from_object(catalog: Option<&'a str>) -> Self {
        match catalog {
            Some(catalog) => Self::Explicit(catalog),
            None => Self::Default,
        }
    }

    /// Returns the explicit catalog name, or `None` for an omitted catalog.
    pub(crate) fn name(self) -> Option<&'a str> {
        match self {
            Self::Default => None,
            Self::Explicit(catalog) => Some(catalog),
        }
    }
}

/// Validates a catalog name before it is placed in a routing argument.
pub(crate) fn validate_catalog_name(catalog: &str) -> Result<()> {
    if catalog.is_empty() {
        return Err(Error::from(ConfigError::InvalidCatalogRoute {
            reason: "the catalog name is empty".to_owned(),
        }));
    }
    if catalog.contains('#') {
        return Err(Error::from(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the catalog name {catalog:?} contains '#' which Hive uses as its catalog/database separator"
            ),
        }));
    }
    if catalog.starts_with('@') {
        return Err(Error::from(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the catalog name {catalog:?} starts with '@' which Hive uses as its catalog marker"
            ),
        }));
    }
    Ok(())
}

/// Validates a database name or pattern passed to a legacy HMS RPC.
///
/// The client owns catalog qualification. A value that already starts with the
/// catalog marker, or that ends with the separator/empty marker Hive uses in
/// qualified names, would change meaning when prefixed and is rejected before
/// any request is sent. This validation applies to both omitted and explicit
/// catalog routes so the same input cannot silently take different paths.
fn validate_legacy_name(kind: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        return Err(Error::from(ConfigError::InvalidCatalogRoute {
            reason: format!("the {kind} is empty"),
        }));
    }
    if value.starts_with('@') {
        return Err(Error::from(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the {kind} {value:?} already starts with '@', which Hive uses as its catalog marker"
            ),
        }));
    }
    if value.ends_with('#') {
        return Err(Error::from(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the {kind} {value:?} ends with '#', which Hive uses as its catalog/database separator"
            ),
        }));
    }
    if value.ends_with('!') {
        return Err(Error::from(ConfigError::InvalidCatalogRoute {
            reason: format!(
                "the {kind} {value:?} ends with '!', which Hive uses as its empty-name marker"
            ),
        }));
    }
    Ok(())
}

/// Validates an unqualified database name.
pub(crate) fn validate_db_name(db_name: &str) -> Result<()> {
    validate_legacy_name("database name", db_name)
}

/// Validates an unqualified database-name pattern.
pub(crate) fn validate_db_pattern(pattern: &str) -> Result<()> {
    validate_legacy_name("database pattern", pattern)
}

/// Returns the legacy string-addressed database name for `route`.
///
/// `Default` keeps the plain name. `Explicit` always produces
/// `@<catalog>#<database>`, including for the conventional `hive` name.
pub(crate) fn catalog_db_name<'a>(
    route: CatalogRoute<'_>,
    db_name: &'a str,
) -> Result<Cow<'a, str>> {
    validate_db_name(db_name)?;
    match route {
        CatalogRoute::Default => Ok(Cow::Borrowed(db_name)),
        CatalogRoute::Explicit(catalog) => {
            validate_catalog_name(catalog)?;
            Ok(Cow::Owned(format!("@{catalog}#{db_name}")))
        }
    }
}

/// Returns the legacy database-name pattern for `route`.
pub(crate) fn catalog_db_pattern<'a>(
    route: CatalogRoute<'_>,
    pattern: &'a str,
) -> Result<Cow<'a, str>> {
    validate_db_pattern(pattern)?;
    match route {
        CatalogRoute::Default => Ok(Cow::Borrowed(pattern)),
        CatalogRoute::Explicit(catalog) => {
            validate_catalog_name(catalog)?;
            Ok(Cow::Owned(format!("@{catalog}#{pattern}")))
        }
    }
}

/// Rejects an object whose embedded catalog disagrees with the routed one.
pub(crate) fn ensure_catalog_matches(
    field: &str,
    routed: Option<&str>,
    embedded: Option<&str>,
) -> Result<()> {
    let Some(embedded) = embedded else {
        return Ok(());
    };
    if routed != Some(embedded) {
        return Err(catalog_mismatch(
            field,
            routed.unwrap_or("<omitted>"),
            embedded,
        ));
    }
    Ok(())
}

/// Builds the configuration error for a mismatched embedded catalog.
pub(crate) fn catalog_mismatch(field: &str, routed: &str, object: &str) -> Error {
    Error::from(ConfigError::InvalidCatalogRoute {
        reason: format!(
            "{field} names catalog {object:?}, but the request routes to catalog {routed:?}"
        ),
    })
}

/// Maps a definitive `UNKNOWN_METHOD` reply to an explicit unsupported error.
pub(crate) fn unsupported_catalog(feature: &str, error: &Error) -> Error {
    Error::from(Unsupported::new(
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
    Error::from(Unsupported::new(
        feature,
        "the connected Hive Metastore previously replied UNKNOWN_METHOD to get_catalogs \
         (Hive 2.3); refusing to silently use the default catalog",
    ))
}

impl Client {
    /// Creates a catalog.
    ///
    /// Hive 3.1.3 and later implement this RPC. Hive 2.3 returns
    /// [`Unsupported`].
    pub async fn create_catalog(&self, catalog: &Catalog) -> Result<()> {
        let args = CreateCatalogArgs {
            catalog: CreateCatalogRequest {
                catalog: catalog.clone(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute_requiring_catalog::<_, CreateCatalogResult>(
                "catalog creation",
                "create_catalog",
                &args,
                RpcSemantics::Mutating,
            )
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
    /// [`Unsupported`].
    pub async fn get_catalog(&self, name: &str) -> Result<Catalog> {
        let args = GetCatalogArgs {
            request: GetCatalogRequest {
                name: name.to_owned(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute_requiring_catalog::<_, GetCatalogResult>(
                "catalog lookup",
                "get_catalog",
                &args,
                RpcSemantics::ReadOnly,
            )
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
    /// [`Unsupported`].
    pub async fn get_catalogs(&self) -> Result<Vec<String>> {
        let args = GetCatalogsArgs {
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute_catalog_listing::<_, GetCatalogsResult>(
                "catalog listing",
                "get_catalogs",
                &args,
                RpcSemantics::ReadOnly,
            )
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
    /// [`Unsupported`].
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
            .execute_requiring_catalog::<_, AlterCatalogResult>(
                "catalog alteration",
                "alter_catalog",
                &args,
                RpcSemantics::Mutating,
            )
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
    /// [`Unsupported`].
    pub async fn drop_catalog(&self, name: &str) -> Result<()> {
        let args = DropCatalogArgs {
            request: DropCatalogRequest {
                name: name.to_owned(),
                unknown_fields: Default::default(),
            },
            unknown_fields: Default::default(),
        };
        let reply = match self
            .execute_requiring_catalog::<_, DropCatalogResult>(
                "catalog drop",
                "drop_catalog",
                &args,
                RpcSemantics::Mutating,
            )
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
    fn omitted_and_explicit_hive_routes_are_distinct() {
        assert_eq!(CatalogRoute::from_object(None), CatalogRoute::Default);
        assert_eq!(
            CatalogRoute::from_object(Some("hive")),
            CatalogRoute::Explicit("hive")
        );
    }

    #[test]
    fn omitted_catalog_keeps_unqualified_database_names() {
        assert_eq!(
            catalog_db_name(CatalogRoute::Default, "analytics").unwrap(),
            "analytics"
        );
    }

    #[test]
    fn explicit_catalog_uses_hive_catalog_marker_including_hive() {
        assert_eq!(
            catalog_db_name(CatalogRoute::Explicit("analytics"), "events").unwrap(),
            "@analytics#events"
        );
        assert_eq!(
            catalog_db_name(CatalogRoute::Explicit("hive"), "events").unwrap(),
            "@hive#events"
        );
    }

    #[test]
    fn invalid_catalog_routes_are_rejected_before_sending() {
        assert!(matches!(
            catalog_db_name(CatalogRoute::Explicit(""), "events"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name(CatalogRoute::Explicit("bad#catalog"), "events"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name(CatalogRoute::Explicit("@catalog"), "events"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name(CatalogRoute::Explicit("analytics"), ""),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name(CatalogRoute::Explicit("analytics"), "database!"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name(CatalogRoute::Explicit("analytics"), "database#"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_name(CatalogRoute::Default, "@other#database"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_pattern(CatalogRoute::Explicit("analytics"), "@other#*"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_pattern(CatalogRoute::Explicit("analytics"), "database#"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            catalog_db_pattern(CatalogRoute::Default, "database!"),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert_eq!(
            catalog_db_pattern(CatalogRoute::Explicit("analytics"), "shared_*").unwrap(),
            "@analytics#shared_*"
        );
    }

    #[test]
    fn mismatched_embedded_catalog_is_rejected() {
        assert!(ensure_catalog_matches("Table.cat_name", Some("a"), Some("a")).is_ok());
        assert!(ensure_catalog_matches("Table.cat_name", None, None).is_ok());
        assert!(matches!(
            ensure_catalog_matches("Table.cat_name", Some("a"), Some("b")),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
        assert!(matches!(
            ensure_catalog_matches("Table.cat_name", None, Some("hive")),
            Err(error) if matches!(error.config_error(), Some(ConfigError::InvalidCatalogRoute { .. }))
        ));
    }
}
