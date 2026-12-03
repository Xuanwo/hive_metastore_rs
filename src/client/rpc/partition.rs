//! Partition RPCs and their catalog routing.
//!
//! The default route omits the catalog and uses whatever catalog the server is
//! configured to use. An explicit route names a catalog, including the
//! conventional `hive` name, and keeps that identity even when the server's
//! configured default is different.
//!
//! For the legacy string-addressed RPCs, an explicit catalog is sent as
//! `@<catalog>#<database>`, which Hive 3.1.3 and later parse. `add_partition`
//! and `add_partitions` take a partition object instead of a database string;
//! Hive 3.1.3 and later read the catalog from [`Partition::cat_name`].
//!
//! On Hive 2.3, an explicit catalog returns [`Unsupported`] before the
//! business request is sent. The check is tied to the actual serving
//! connection, so failover cannot reuse a capability learned from a different
//! endpoint. The client never silently reads or writes the default catalog
//! when the caller named another one.
//!
//! | RPC | Explicit catalog routing |
//! | --- | --- |
//! | `add_partition`, `add_partitions` | `Partition.cat_name` |
//! | `get_partition`, `get_partitions` | `@catalog#database` |
//! | `get_partition_names` | `@catalog#database` |
//! | `get_partitions_by_names` | `@catalog#database` |
//! | `get_partitions_by_filter` | `@catalog#database` |
//! | `alter_partition`, `alter_partitions` | `@catalog#database` and `Partition.cat_name` |
//! | `drop_partition` | `@catalog#database` |

use std::borrow::Cow;

use crate::client::CatalogClient;
use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::catalog::{CatalogRoute, catalog_db_name};
use crate::client::rpc::{
    AddPartitionArgs, AddPartitionError, AddPartitionResult, AddPartitionsArgs, AddPartitionsError,
    AddPartitionsResult, AlterPartitionArgs, AlterPartitionError, AlterPartitionResult,
    AlterPartitionsArgs, AlterPartitionsError, AlterPartitionsResult, DropPartitionArgs,
    DropPartitionError, DropPartitionResult, GetPartitionArgs, GetPartitionError,
    GetPartitionNamesArgs, GetPartitionNamesError, GetPartitionNamesResult, GetPartitionResult,
    GetPartitionsArgs, GetPartitionsByFilterArgs, GetPartitionsByFilterError,
    GetPartitionsByFilterResult, GetPartitionsByNamesArgs, GetPartitionsByNamesError,
    GetPartitionsByNamesResult, GetPartitionsError, GetPartitionsResult, server_error, string_list,
};
use crate::error::{ConfigError, Error, Result, ServerError};
use crate::model::Partition;
use crate::wire::Reply;

impl Client {
    /// Adds one partition in the catalog named by `partition.cat_name`.
    ///
    /// When `cat_name` is absent, the server's default catalog is used. On
    /// Hive 2.3, an explicit non-default catalog returns
    /// [`Unsupported`](crate::error::Unsupported) instead of adding the partition to the default
    /// catalog.
    pub async fn add_partition(&self, partition: &Partition) -> Result<Partition> {
        let route = CatalogRoute::from_object(partition.cat_name.as_deref());
        self.add_partition_routed(route, partition).await
    }

    async fn add_partition_routed(
        &self,
        route: CatalogRoute<'_>,
        partition: &Partition,
    ) -> Result<Partition> {
        ensure_partition_catalog_matches(route, partition.cat_name.as_deref())?;

        // A partition that already names a catalog is encoded from the
        // caller's value; only an omitted catalog needs a rewritten copy.
        let partition = match (route, partition.cat_name.is_none()) {
            (CatalogRoute::Explicit(catalog), true) => {
                let mut owned = partition.clone();
                owned.cat_name = Some(catalog.to_owned());
                Cow::Owned(owned)
            }
            _ => Cow::Borrowed(partition),
        };
        let args = AddPartitionArgs {
            new_part: partition,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<AddPartitionArgs, AddPartitionResult>(
                route,
                "partition creation in a non-default catalog",
                "add_partition",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
            Reply::Success(partition) => Ok(partition),
            Reply::Declared(AddPartitionError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AddPartitionError::AlreadyExists(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AddPartitionError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Adds a batch of partitions in the catalog named by the first partition.
    ///
    /// Hive determines the target table from the first partition, so every
    /// partition must name the same database, table, and catalog. A mixed batch
    /// is rejected before sending. A partition that omits `cat_name` is given
    /// the first partition's catalog; a catalog the caller named is encoded
    /// exactly as written.
    pub async fn add_partitions(&self, partitions: &[Partition]) -> Result<i32> {
        validate_implicit_batch_catalog("add_partitions", partitions)?;
        let route = CatalogRoute::from_object(
            partitions
                .first()
                .and_then(|partition| partition.cat_name.as_deref()),
        );
        self.add_partitions_routed(route, partitions).await
    }

    async fn add_partitions_routed(
        &self,
        route: CatalogRoute<'_>,
        partitions: &[Partition],
    ) -> Result<i32> {
        validate_partition_batch("add_partitions", route, partitions)?;

        let partitions = routed_partitions(route, partitions);
        let args = AddPartitionsArgs {
            new_parts: partitions,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<AddPartitionsArgs, AddPartitionsResult>(
                route,
                "partition batch creation in a non-default catalog",
                "add_partitions",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
            Reply::Success(count) => Ok(count),
            Reply::Declared(AddPartitionsError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AddPartitionsError::AlreadyExists(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AddPartitionsError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Reads one partition by its values in the server's default catalog.
    pub async fn get_partition(
        &self,
        db_name: &str,
        table_name: &str,
        values: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Partition> {
        self.get_partition_routed(
            CatalogRoute::Default,
            db_name,
            table_name,
            string_list(values),
        )
        .await
    }

    async fn get_partition_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        values: Vec<String>,
    ) -> Result<Partition> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetPartitionArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            part_vals: values,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<GetPartitionArgs, GetPartitionResult>(
                route,
                "partition lookup in a non-default catalog",
                "get_partition",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(partition) => Ok(partition),
            Reply::Declared(GetPartitionError::Meta(exception)) => Err(server_error(exception)),
            Reply::Declared(GetPartitionError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Lists the partitions of a table in the server's default catalog.
    ///
    /// `max_parts` is passed to Hive as-is; `-1` asks for Hive's default.
    pub async fn get_partitions(
        &self,
        db_name: &str,
        table_name: &str,
        max_parts: i16,
    ) -> Result<Vec<Partition>> {
        self.get_partitions_routed(CatalogRoute::Default, db_name, table_name, max_parts)
            .await
    }

    async fn get_partitions_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        max_parts: i16,
    ) -> Result<Vec<Partition>> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetPartitionsArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            max_parts,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<GetPartitionsArgs, GetPartitionsResult>(
                route,
                "partition listing in a non-default catalog",
                "get_partitions",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(partitions) => Ok(partitions),
            Reply::Declared(GetPartitionsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetPartitionsError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Lists partition names of a table in the server's default catalog.
    pub async fn get_partition_names(
        &self,
        db_name: &str,
        table_name: &str,
        max_parts: i16,
    ) -> Result<Vec<String>> {
        self.get_partition_names_routed(CatalogRoute::Default, db_name, table_name, max_parts)
            .await
    }

    async fn get_partition_names_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        max_parts: i16,
    ) -> Result<Vec<String>> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetPartitionNamesArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            max_parts,
            unknown_fields: Default::default(),
        };
        let (reply, catalog_support) = self
            .execute_routed_with_classification::<GetPartitionNamesArgs, GetPartitionNamesResult>(
                route,
                "partition name listing in a non-default catalog",
                "get_partition_names",
                &args,
                RpcSemantics::ReadOnly,
                partition_names_needs_classification,
            )
            .await?;
        match reply {
            Reply::Success(names) => Ok(names),
            // Hive 2.3 uses field 1 for MetaException; Hive 3.1.3+ uses it for
            // NoSuchObjectException. The serving connection's catalog support
            // is the only reliable discriminator. A cold omitted route probes
            // the same connection after the declared reply, without replaying
            // the business request. If the remaining deadline or connection
            // cannot complete that probe, expose the ambiguity instead of
            // guessing a missing object or a meta failure.
            Reply::Declared(GetPartitionNamesError::FieldOne(exception)) => {
                let message = exception.message;
                let error = match catalog_support {
                    Some(true) => ServerError::NoSuchObjectException { message },
                    Some(false) => ServerError::MetaException { message },
                    None => ServerError::Unknown {
                        name: "get_partition_names field 1 (ambiguous between MetaException and \
                               NoSuchObjectException)"
                            .to_owned(),
                        message,
                    },
                };
                Err(Error::from(error))
            }
            Reply::Declared(GetPartitionNamesError::Meta(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Reads several partitions by name in the server's default catalog.
    ///
    /// Names use Hive's `key=value/key=value` form. Hive returns only the
    /// partitions that exist and does not preserve the requested order.
    pub async fn get_partitions_by_names(
        &self,
        db_name: &str,
        table_name: &str,
        names: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Vec<Partition>> {
        self.get_partitions_by_names_routed(
            CatalogRoute::Default,
            db_name,
            table_name,
            string_list(names),
        )
        .await
    }

    async fn get_partitions_by_names_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        names: Vec<String>,
    ) -> Result<Vec<Partition>> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetPartitionsByNamesArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            names,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<GetPartitionsByNamesArgs, GetPartitionsByNamesResult>(
                route,
                "partition lookup by name in a non-default catalog",
                "get_partitions_by_names",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(partitions) => Ok(partitions),
            Reply::Declared(GetPartitionsByNamesError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetPartitionsByNamesError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetPartitionsByNamesError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Lists partitions matching a Hive filter in the server's default catalog.
    ///
    /// The filter uses Hive's JDO push-down syntax, for example
    /// `dt = '2026-12-02'`. `max_parts` is passed as-is; `-1` uses Hive's
    /// default.
    pub async fn get_partitions_by_filter(
        &self,
        db_name: &str,
        table_name: &str,
        filter: &str,
        max_parts: i16,
    ) -> Result<Vec<Partition>> {
        self.get_partitions_by_filter_routed(
            CatalogRoute::Default,
            db_name,
            table_name,
            filter,
            max_parts,
        )
        .await
    }

    async fn get_partitions_by_filter_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        filter: &str,
        max_parts: i16,
    ) -> Result<Vec<Partition>> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetPartitionsByFilterArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            filter: filter.to_owned(),
            max_parts,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<GetPartitionsByFilterArgs, GetPartitionsByFilterResult>(
                route,
                "filtered partition listing in a non-default catalog",
                "get_partitions_by_filter",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
            Reply::Success(partitions) => Ok(partitions),
            Reply::Declared(GetPartitionsByFilterError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetPartitionsByFilterError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Applies a partition alter in the catalog named by `partition.cat_name`.
    ///
    /// Mutate the object returned by [`Client::get_partition`] so unmodelled
    /// fields and optional-field presence survive the round trip.
    pub async fn alter_partition(
        &self,
        db_name: &str,
        table_name: &str,
        partition: &Partition,
    ) -> Result<()> {
        let route = CatalogRoute::from_object(partition.cat_name.as_deref());
        self.alter_partition_routed(route, db_name, table_name, partition)
            .await
    }

    async fn alter_partition_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        partition: &Partition,
    ) -> Result<()> {
        ensure_partition_catalog_matches(route, partition.cat_name.as_deref())?;
        validate_partition_scope(
            "alter_partition",
            db_name,
            table_name,
            std::slice::from_ref(partition),
        )?;
        let db_name = catalog_db_name(route, db_name)?;

        let partition = match (route, partition.cat_name.is_none()) {
            (CatalogRoute::Explicit(catalog), true) => {
                let mut owned = partition.clone();
                owned.cat_name = Some(catalog.to_owned());
                Cow::Owned(owned)
            }
            _ => Cow::Borrowed(partition),
        };
        let args = AlterPartitionArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            new_part: partition,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<AlterPartitionArgs, AlterPartitionResult>(
                route,
                "partition alteration in a non-default catalog",
                "alter_partition",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(AlterPartitionError::InvalidOperation(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AlterPartitionError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Applies several partition alters atomically in the catalog named by the
    /// first partition.
    ///
    /// Every partition must name the same database, table, and catalog. A mixed
    /// batch is rejected before sending.
    pub async fn alter_partitions(
        &self,
        db_name: &str,
        table_name: &str,
        partitions: &[Partition],
    ) -> Result<()> {
        validate_implicit_batch_catalog("alter_partitions", partitions)?;
        let route = CatalogRoute::from_object(
            partitions
                .first()
                .and_then(|partition| partition.cat_name.as_deref()),
        );
        self.alter_partitions_routed(route, db_name, table_name, partitions)
            .await
    }

    async fn alter_partitions_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        partitions: &[Partition],
    ) -> Result<()> {
        validate_partition_batch("alter_partitions", route, partitions)?;
        validate_partition_scope("alter_partitions", db_name, table_name, partitions)?;
        let db_name = catalog_db_name(route, db_name)?;

        let partitions = routed_partitions(route, partitions);
        let args = AlterPartitionsArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            new_parts: partitions,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<AlterPartitionsArgs, AlterPartitionsResult>(
                route,
                "partition batch alteration in a non-default catalog",
                "alter_partitions",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
            Reply::Success(()) => Ok(()),
            Reply::Declared(AlterPartitionsError::InvalidOperation(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(AlterPartitionsError::Meta(exception)) => Err(server_error(exception)),
        }
    }

    /// Drops one partition in the server's default catalog.
    ///
    /// Returns Hive's boolean result. When `delete_data` is true, Hive deletes
    /// the partition directory as part of the same operation.
    pub async fn drop_partition(
        &self,
        db_name: &str,
        table_name: &str,
        values: impl IntoIterator<Item = impl AsRef<str>>,
        delete_data: bool,
    ) -> Result<bool> {
        self.drop_partition_routed(
            CatalogRoute::Default,
            db_name,
            table_name,
            string_list(values),
            delete_data,
        )
        .await
    }

    async fn drop_partition_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        values: Vec<String>,
        delete_data: bool,
    ) -> Result<bool> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = DropPartitionArgs {
            db_name: db_name.into_owned(),
            table_name: table_name.to_owned(),
            part_vals: values,
            delete_data,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<DropPartitionArgs, DropPartitionResult>(
                route,
                "partition drop in a non-default catalog",
                "drop_partition",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
            Reply::Success(dropped) => Ok(dropped),
            Reply::Declared(DropPartitionError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DropPartitionError::Meta(exception)) => Err(server_error(exception)),
        }
    }
}

impl CatalogClient<'_> {
    /// Adds one partition in this handle's catalog.
    ///
    /// A partition that omits `cat_name` is added to this handle's catalog; a
    /// partition that names a different catalog is rejected before any request
    /// is sent. Hive 2.3 returns [`Unsupported`](crate::error::Unsupported)
    /// instead of adding the partition to its default catalog.
    pub async fn add_partition(&self, partition: &Partition) -> Result<Partition> {
        self.client()
            .add_partition_routed(self.route(), partition)
            .await
    }

    /// Adds a batch of partitions in this handle's catalog.
    ///
    /// Every partition must name the same database, table, and catalog. Hive
    /// determines the target table from the first partition, so a mixed batch
    /// is rejected before sending. Hive validates the batch before inserting;
    /// a rejected batch does not partially add rows.
    pub async fn add_partitions(&self, partitions: &[Partition]) -> Result<i32> {
        self.client()
            .add_partitions_routed(self.route(), partitions)
            .await
    }

    /// Reads one partition by its values from this handle's catalog.
    pub async fn get_partition(
        &self,
        db_name: &str,
        table_name: &str,
        values: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Partition> {
        self.client()
            .get_partition_routed(self.route(), db_name, table_name, string_list(values))
            .await
    }

    /// Lists the partitions of a table in this handle's catalog.
    ///
    /// `max_parts` is passed to Hive as-is; `-1` asks for Hive's default.
    pub async fn get_partitions(
        &self,
        db_name: &str,
        table_name: &str,
        max_parts: i16,
    ) -> Result<Vec<Partition>> {
        self.client()
            .get_partitions_routed(self.route(), db_name, table_name, max_parts)
            .await
    }

    /// Lists partition names of a table in this handle's catalog.
    pub async fn get_partition_names(
        &self,
        db_name: &str,
        table_name: &str,
        max_parts: i16,
    ) -> Result<Vec<String>> {
        self.client()
            .get_partition_names_routed(self.route(), db_name, table_name, max_parts)
            .await
    }

    /// Reads several partitions by name from this handle's catalog.
    ///
    /// Names use Hive's `key=value/key=value` form. Hive returns only the
    /// partitions that exist and does not preserve the requested order.
    pub async fn get_partitions_by_names(
        &self,
        db_name: &str,
        table_name: &str,
        names: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Vec<Partition>> {
        self.client()
            .get_partitions_by_names_routed(self.route(), db_name, table_name, string_list(names))
            .await
    }

    /// Lists partitions matching a Hive filter in this handle's catalog.
    ///
    /// The filter uses Hive's JDO push-down syntax, for example
    /// `dt = '2026-12-02'`. `max_parts` is passed as-is; `-1` uses Hive's
    /// default.
    pub async fn get_partitions_by_filter(
        &self,
        db_name: &str,
        table_name: &str,
        filter: &str,
        max_parts: i16,
    ) -> Result<Vec<Partition>> {
        self.client()
            .get_partitions_by_filter_routed(self.route(), db_name, table_name, filter, max_parts)
            .await
    }

    /// Applies a partition alter in this handle's catalog.
    ///
    /// Mutate the object returned by [`Client::get_partition`] or
    /// [`CatalogClient::get_partition`] so unmodelled fields and optional-field
    /// presence survive the round trip.
    pub async fn alter_partition(
        &self,
        db_name: &str,
        table_name: &str,
        partition: &Partition,
    ) -> Result<()> {
        self.client()
            .alter_partition_routed(self.route(), db_name, table_name, partition)
            .await
    }

    /// Applies several partition alters atomically in this handle's catalog.
    ///
    /// Every partition must name the same database, table, and catalog. Hive
    /// applies all pre-hooks, the changes, and all post-hooks as one operation.
    pub async fn alter_partitions(
        &self,
        db_name: &str,
        table_name: &str,
        partitions: &[Partition],
    ) -> Result<()> {
        self.client()
            .alter_partitions_routed(self.route(), db_name, table_name, partitions)
            .await
    }

    /// Drops one partition from this handle's catalog.
    ///
    /// Returns Hive's boolean result. When `delete_data` is true, Hive deletes
    /// the partition directory as part of the same operation.
    pub async fn drop_partition(
        &self,
        db_name: &str,
        table_name: &str,
        values: impl IntoIterator<Item = impl AsRef<str>>,
        delete_data: bool,
    ) -> Result<bool> {
        self.client()
            .drop_partition_routed(
                self.route(),
                db_name,
                table_name,
                string_list(values),
                delete_data,
            )
            .await
    }
}

/// Returns `true` when a declared `get_partition_names` reply needs catalog
/// capability evidence to choose between Hive 2.3's and Hive 3.1.3+'s field-1
/// exception type. Field 2 is unambiguously `MetaException` on every version
/// that sends it.
fn partition_names_needs_classification(error: &GetPartitionNamesError) -> bool {
    matches!(error, GetPartitionNamesError::FieldOne(_))
}

/// Borrows a partition batch unless some member has to be given the route's
/// catalog.
///
/// `validate_partition_batch` has already rejected a partition that names a
/// different catalog, so a rewrite only fills an omitted catalog and every
/// catalog the caller wrote keeps its own spelling.
fn routed_partitions<'a>(
    route: CatalogRoute<'_>,
    partitions: &'a [Partition],
) -> Cow<'a, [Partition]> {
    let CatalogRoute::Explicit(catalog) = route else {
        return Cow::Borrowed(partitions);
    };
    if partitions
        .iter()
        .all(|partition| partition.cat_name.is_some())
    {
        return Cow::Borrowed(partitions);
    }
    let mut owned = partitions.to_vec();
    for partition in &mut owned {
        if partition.cat_name.is_none() {
            partition.cat_name = Some(catalog.to_owned());
        }
    }
    Cow::Owned(owned)
}

/// Applies Hive's identifier normalization to a catalog, database, or table
/// name.
///
/// Hive's `StringUtils.normalizeIdentifier` trims and lowercases identifiers
/// before lookup. Partition values are not identifiers and are never
/// normalized.
fn normalize_identifier(value: &str) -> String {
    value.trim().to_lowercase()
}

/// Compares an embedded partition catalog with the route's catalog using Hive
/// identifier normalization.
fn ensure_partition_catalog_matches(route: CatalogRoute<'_>, embedded: Option<&str>) -> Result<()> {
    let Some(embedded) = embedded else {
        return Ok(());
    };
    let route_catalog = route.name();
    if let Some(route_catalog) = route_catalog {
        if normalize_identifier(route_catalog) == normalize_identifier(embedded) {
            return Ok(());
        }
    }
    Err(Error::from(ConfigError::InvalidCatalogRoute {
        reason: format!(
            "Partition.cat_name names catalog {embedded:?}, but the request routes to catalog \
             {:?}",
            route_catalog.unwrap_or("<omitted>")
        ),
    }))
}

/// Rejects a mixed implicit batch before a catalog route is chosen.
///
/// The convenience batch writers derive the catalog from the first partition.
/// A later partition with a different catalog presence would otherwise be
/// silently rewritten to the first catalog, or applied to the wrong table when
/// the first partition omitted its catalog. Both orderings are rejected.
fn validate_implicit_batch_catalog(rpc: &str, partitions: &[Partition]) -> Result<()> {
    let Some(first) = partitions.first() else {
        return Ok(());
    };
    let first_catalog = first.cat_name.as_deref().map(normalize_identifier);
    for (index, partition) in partitions.iter().enumerate().skip(1) {
        if partition.cat_name.as_deref().map(normalize_identifier) != first_catalog {
            return Err(Error::from(ConfigError::InvalidPartitionBatch {
                reason: format!(
                    "{rpc} mixes catalog {:?} in the first partition with catalog {:?} in \
                     partition {index}; send an explicit catalog for the whole batch instead",
                    first_catalog,
                    partition.cat_name.as_deref()
                ),
            }));
        }
    }
    Ok(())
}

/// Verifies that every partition in a batch names the same catalog.
fn validate_partition_batch(
    rpc: &str,
    route: CatalogRoute<'_>,
    partitions: &[Partition],
) -> Result<()> {
    for partition in partitions {
        ensure_partition_catalog_matches(route, partition.cat_name.as_deref())?;
    }
    let Some(first) = partitions.first() else {
        return Ok(());
    };
    for partition in &partitions[1..] {
        if normalize_identifier(&partition.db_name) != normalize_identifier(&first.db_name)
            || normalize_identifier(&partition.table_name)
                != normalize_identifier(&first.table_name)
        {
            return Err(Error::from(ConfigError::InvalidPartitionBatch {
                reason: format!(
                    "{rpc} uses the first partition's table {}.{}, but another partition names \
                     {}.{}; Hive would apply the whole batch to the first table",
                    first.db_name, first.table_name, partition.db_name, partition.table_name
                ),
            }));
        }
    }
    Ok(())
}

/// Verifies that a batch's partitions belong to the requested table.
fn validate_partition_scope(
    rpc: &str,
    db_name: &str,
    table_name: &str,
    partitions: &[Partition],
) -> Result<()> {
    let db_name = normalize_identifier(db_name);
    let table_name = normalize_identifier(table_name);
    for partition in partitions {
        if normalize_identifier(&partition.db_name) != db_name
            || normalize_identifier(&partition.table_name) != table_name
        {
            return Err(Error::from(ConfigError::InvalidPartitionBatch {
                reason: format!(
                    "{rpc} targets {db_name}.{table_name}, but a partition names {}.{}",
                    partition.db_name, partition.table_name
                ),
            }));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn partition(db: &str, table: &str, value: &str) -> Partition {
        Partition::builder(db, table, vec![value.to_owned()]).build()
    }

    #[test]
    fn batch_with_different_tables_is_rejected() {
        let batch = vec![
            partition("analytics", "events", "a"),
            partition("analytics", "other", "b"),
        ];
        let error = validate_partition_batch("add_partitions", CatalogRoute::Default, &batch)
            .expect_err("a batch must share one table");
        assert!(matches!(
            error.config_error(),
            Some(ConfigError::InvalidPartitionBatch { .. })
        ));
    }

    #[test]
    fn batch_with_different_catalogs_is_rejected() {
        let mut other = partition("analytics", "events", "b");
        other.cat_name = Some("other".to_owned());
        let batch = vec![partition("analytics", "events", "a"), other];
        let error = validate_partition_batch("add_partitions", CatalogRoute::Default, &batch)
            .expect_err("a batch must share one catalog");
        assert!(matches!(
            error.config_error(),
            Some(ConfigError::InvalidCatalogRoute { .. })
        ));
    }

    #[test]
    fn alter_batch_outside_the_requested_scope_is_rejected() {
        let batch = vec![partition("analytics", "events", "a")];
        let error = validate_partition_scope("alter_partitions", "analytics", "other", &batch)
            .expect_err("a batch must match the requested table");
        assert!(matches!(
            error.config_error(),
            Some(ConfigError::InvalidPartitionBatch { .. })
        ));
    }

    #[test]
    fn empty_batch_is_allowed() {
        validate_partition_batch("add_partitions", CatalogRoute::Default, &[]).unwrap();
        validate_partition_scope("alter_partitions", "analytics", "events", &[]).unwrap();
    }
}
