//! Table and partition column-statistics RPCs.
//!
//! The catalog of a statistics request depends on the request form:
//!
//! - The legacy single-column RPCs (`get_table_column_statistics`,
//!   `get_partition_column_statistics`, `delete_*`) address a database by name,
//!   so an explicit catalog is sent as `@<catalog>#<database>`.
//! - The request-struct RPCs (`*_statistics_req`, `update_*_req`) carry the
//!   catalog in `catName` fields that Hive 3.1.3 and later read, so the client
//!   fills an omitted `catName` instead of qualifying `dbName`.
//!
//! Either form rejects a request whose embedded catalog disagrees with the
//! route, and Hive 2.3 returns [`Error::Unsupported`] for any explicit route
//! instead of falling back to its default catalog.

use std::borrow::Cow;

use crate::client::CatalogClient;
use crate::client::Client;
use crate::client::RpcSemantics;
use crate::client::rpc::catalog::{CatalogRoute, catalog_db_name, ensure_catalog_matches};
use crate::client::rpc::{
    DeletePartitionColumnStatisticsArgs, DeletePartitionColumnStatisticsError,
    DeletePartitionColumnStatisticsResult, DeleteTableColumnStatisticsArgs,
    DeleteTableColumnStatisticsError, DeleteTableColumnStatisticsResult,
    GetPartitionColumnStatisticsArgs, GetPartitionColumnStatisticsError,
    GetPartitionColumnStatisticsResult, GetPartitionsStatisticsArgs, GetPartitionsStatisticsError,
    GetPartitionsStatisticsResult, GetTableColumnStatisticsArgs, GetTableColumnStatisticsError,
    GetTableColumnStatisticsResult, GetTableStatisticsArgs, GetTableStatisticsError,
    GetTableStatisticsResult, UpdatePartitionColumnStatisticsArgs,
    UpdatePartitionColumnStatisticsError, UpdatePartitionColumnStatisticsReqArgs,
    UpdatePartitionColumnStatisticsReqError, UpdatePartitionColumnStatisticsReqResult,
    UpdatePartitionColumnStatisticsResult, UpdateTableColumnStatisticsArgs,
    UpdateTableColumnStatisticsError, UpdateTableColumnStatisticsReqArgs,
    UpdateTableColumnStatisticsReqError, UpdateTableColumnStatisticsReqResult,
    UpdateTableColumnStatisticsResult, is_unknown_method, server_error,
};
use crate::error::{ConfigError, Error, ProtocolErrorKind, Result, ServerError, Unsupported};
use crate::model::{
    ColumnStatistics, PartitionsStatsRequest, PartitionsStatsResult, SetPartitionsStatsRequest,
    TableStatsRequest, TableStatsResult,
};
use crate::wire::Reply;

impl Client {
    /// Reads one column's table-level statistics through the legacy
    /// `get_table_column_statistics` RPC.
    ///
    /// This method is available on Hive 2.3, 3.x, and 4.x. On Hive 4 the
    /// server always reads the `hive` engine; use [`Client::get_table_statistics`]
    /// when the engine or a transactional write id list matters.
    pub async fn get_table_column_statistics(
        &self,
        db_name: &str,
        table_name: &str,
        column_name: &str,
    ) -> Result<ColumnStatistics> {
        self.get_table_column_statistics_routed(
            CatalogRoute::Default,
            db_name,
            table_name,
            column_name,
        )
        .await
    }

    async fn get_table_column_statistics_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        column_name: &str,
    ) -> Result<ColumnStatistics> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetTableColumnStatisticsArgs {
            db_name: db_name.into_owned(),
            tbl_name: table_name.to_owned(),
            col_name: column_name.to_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, GetTableColumnStatisticsResult>(
                route,
                "table column statistics read in an explicit catalog",
                "get_table_column_statistics",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await
            .map_err(missing_column_statistics)?
        {
            Reply::Success(stats) => Ok(stats),
            Reply::Declared(GetTableColumnStatisticsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetTableColumnStatisticsError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetTableColumnStatisticsError::InvalidInput(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetTableColumnStatisticsError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Reads one column's partition-level statistics through the legacy
    /// `get_partition_column_statistics` RPC.
    ///
    /// This method is available on Hive 2.3, 3.x, and 4.x. On Hive 4 the
    /// server always reads the `hive` engine; use
    /// [`Client::get_partitions_statistics`] when the engine or a
    /// transactional write id list matters.
    pub async fn get_partition_column_statistics(
        &self,
        db_name: &str,
        table_name: &str,
        partition_name: &str,
        column_name: &str,
    ) -> Result<ColumnStatistics> {
        self.get_partition_column_statistics_routed(
            CatalogRoute::Default,
            db_name,
            table_name,
            partition_name,
            column_name,
        )
        .await
    }

    async fn get_partition_column_statistics_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        partition_name: &str,
        column_name: &str,
    ) -> Result<ColumnStatistics> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = GetPartitionColumnStatisticsArgs {
            db_name: db_name.into_owned(),
            tbl_name: table_name.to_owned(),
            part_name: partition_name.to_owned(),
            col_name: column_name.to_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, GetPartitionColumnStatisticsResult>(
                route,
                "partition column statistics read in an explicit catalog",
                "get_partition_column_statistics",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await
            .map_err(missing_column_statistics)?
        {
            Reply::Success(stats) => Ok(stats),
            Reply::Declared(GetPartitionColumnStatisticsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetPartitionColumnStatisticsError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetPartitionColumnStatisticsError::InvalidInput(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetPartitionColumnStatisticsError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Reads table-level column statistics through `get_table_statistics_req`.
    ///
    /// Hive 4 uses `engine` and `valid_write_id_list` to select the engine row
    /// and enforce snapshot visibility. Hive 3.1.3 has no equivalent fields,
    /// so a request that sets either one returns [`Error::Unsupported`]
    /// without being sent. A request with neither field is supported on Hive
    /// 3.1.3.
    pub async fn get_table_statistics(
        &self,
        request: &TableStatsRequest,
    ) -> Result<TableStatsResult> {
        let route = CatalogRoute::from_object(request.cat_name.as_deref());
        self.get_table_statistics_routed(route, request).await
    }

    async fn get_table_statistics_routed(
        &self,
        route: CatalogRoute<'_>,
        request: &TableStatsRequest,
    ) -> Result<TableStatsResult> {
        ensure_catalog_matches(
            "TableStatsRequest.cat_name",
            route.name(),
            request.cat_name.as_deref(),
        )?;
        let request = match (route, request.cat_name.is_none()) {
            (CatalogRoute::Explicit(catalog), true) => {
                let mut owned = request.clone();
                owned.cat_name = Some(catalog.to_owned());
                Cow::Owned(owned)
            }
            _ => Cow::Borrowed(request),
        };
        let engine_scoped = request.engine.is_some() || request.valid_write_id_list.is_some();
        let args = GetTableStatisticsArgs {
            request,
            unknown_fields: Default::default(),
        };
        let reply = if engine_scoped {
            self.execute_routed_hive4_stats::<_, GetTableStatisticsResult>(
                route,
                "engine- or snapshot-scoped table statistics read",
                "get_table_statistics_req",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        } else {
            self.execute_routed::<_, GetTableStatisticsResult>(
                route,
                "table statistics read in an explicit catalog",
                "get_table_statistics_req",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        };
        match reply {
            Reply::Success(result) => Ok(result),
            Reply::Declared(GetTableStatisticsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetTableStatisticsError::Meta(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Reads partition-level column statistics through
    /// `get_partitions_statistics_req`.
    ///
    /// Hive 4 uses `engine` and `valid_write_id_list` to select the engine
    /// rows and enforce snapshot visibility. Hive 3.1.3 has no equivalent
    /// fields, so a request that sets either one returns
    /// [`Error::Unsupported`] without being sent. A request with neither field
    /// is supported on Hive 3.1.3.
    pub async fn get_partitions_statistics(
        &self,
        request: &PartitionsStatsRequest,
    ) -> Result<PartitionsStatsResult> {
        let route = CatalogRoute::from_object(request.cat_name.as_deref());
        self.get_partitions_statistics_routed(route, request).await
    }

    async fn get_partitions_statistics_routed(
        &self,
        route: CatalogRoute<'_>,
        request: &PartitionsStatsRequest,
    ) -> Result<PartitionsStatsResult> {
        ensure_catalog_matches(
            "PartitionsStatsRequest.cat_name",
            route.name(),
            request.cat_name.as_deref(),
        )?;
        let request = match (route, request.cat_name.is_none()) {
            (CatalogRoute::Explicit(catalog), true) => {
                let mut owned = request.clone();
                owned.cat_name = Some(catalog.to_owned());
                Cow::Owned(owned)
            }
            _ => Cow::Borrowed(request),
        };
        let engine_scoped = request.engine.is_some() || request.valid_write_id_list.is_some();
        let args = GetPartitionsStatisticsArgs {
            request,
            unknown_fields: Default::default(),
        };
        let reply = if engine_scoped {
            self.execute_routed_hive4_stats::<_, GetPartitionsStatisticsResult>(
                route,
                "engine- or snapshot-scoped partition statistics read",
                "get_partitions_statistics_req",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        } else {
            self.execute_routed::<_, GetPartitionsStatisticsResult>(
                route,
                "partition statistics read in an explicit catalog",
                "get_partitions_statistics_req",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        };
        match reply {
            Reply::Success(result) => Ok(result),
            Reply::Declared(GetPartitionsStatisticsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(GetPartitionsStatisticsError::Meta(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Writes table-level column statistics through the legacy
    /// `update_table_column_statistics` RPC.
    ///
    /// This method is available on Hive 2.3, 3.x, and 4.x. Its wire shape has
    /// no transactional write id. On Hive 4 the inner
    /// [`ColumnStatistics::engine`](crate::model::ColumnStatistics::engine)
    /// selects the stored row and defaults to `hive` when absent, so setting
    /// `engine` explicitly can write a non-default engine. Hive 3 has no
    /// engine dimension; an explicit engine returns [`Error::Unsupported`]
    /// instead of being silently ignored.
    ///
    /// This RPC has no write id. On Hive 4, a transactional table's outcome
    /// depends on the server's `HIVE_TXN_STATS_ENABLED` setting and the
    /// current `COLUMN_STATS_ACCURATE` state: ObjectStore may accept the write
    /// while invalidating basic statistics, or reject it with `MetaException`
    /// when transactional verification requires the missing write state. The
    /// client does not invent that context. Use
    /// [`Client::update_table_column_statistics_req`] when the server requires
    /// it; this method never silently substitutes a different RPC.
    pub async fn update_table_column_statistics(&self, stats: &ColumnStatistics) -> Result<bool> {
        let route = CatalogRoute::from_object(stats.stats_desc.cat_name.as_deref());
        self.update_table_column_statistics_routed(route, stats)
            .await
    }

    async fn update_table_column_statistics_routed(
        &self,
        route: CatalogRoute<'_>,
        stats: &ColumnStatistics,
    ) -> Result<bool> {
        ensure_catalog_matches(
            "ColumnStatistics.stats_desc.cat_name",
            route.name(),
            stats.stats_desc.cat_name.as_deref(),
        )?;
        let stats = match (route, stats.stats_desc.cat_name.is_none()) {
            (CatalogRoute::Explicit(catalog), true) => {
                let mut owned = stats.clone();
                owned.stats_desc.cat_name = Some(catalog.to_owned());
                Cow::Owned(owned)
            }
            _ => Cow::Borrowed(stats),
        };
        let engine_scoped = stats.engine.is_some();
        let args = UpdateTableColumnStatisticsArgs {
            stats_obj: stats,
            unknown_fields: Default::default(),
        };
        let reply = if engine_scoped {
            self.execute_routed_hive4_stats::<_, UpdateTableColumnStatisticsResult>(
                route,
                "engine-scoped legacy table statistics update",
                "update_table_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        } else {
            self.execute_routed::<_, UpdateTableColumnStatisticsResult>(
                route,
                "legacy table statistics update in an explicit catalog",
                "update_table_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        };
        match reply {
            Reply::Success(result) => Ok(result),
            Reply::Declared(UpdateTableColumnStatisticsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(UpdateTableColumnStatisticsError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(UpdateTableColumnStatisticsError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(UpdateTableColumnStatisticsError::InvalidInput(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Writes partition-level column statistics through the legacy
    /// `update_partition_column_statistics` RPC.
    ///
    /// This method is available on Hive 2.3, 3.x, and 4.x. Its wire shape has
    /// no transactional write id. On Hive 4 the inner
    /// [`ColumnStatistics::engine`](crate::model::ColumnStatistics::engine)
    /// selects the stored row and defaults to `hive` when absent, so setting
    /// `engine` explicitly can write a non-default engine. Hive 3 has no
    /// engine dimension; an explicit engine returns [`Error::Unsupported`]
    /// instead of being silently ignored.
    ///
    /// This RPC has no write id. On Hive 4, a transactional table's outcome
    /// depends on the server's `HIVE_TXN_STATS_ENABLED` setting and the
    /// current `COLUMN_STATS_ACCURATE` state: ObjectStore may accept the write
    /// while invalidating basic statistics, or reject it with `MetaException`
    /// when transactional verification requires the missing write state. The
    /// client does not invent that context. Use
    /// [`Client::update_partition_column_statistics_req`] when the server
    /// requires it; this method never silently substitutes a different RPC.
    pub async fn update_partition_column_statistics(
        &self,
        stats: &ColumnStatistics,
    ) -> Result<bool> {
        let route = CatalogRoute::from_object(stats.stats_desc.cat_name.as_deref());
        self.update_partition_column_statistics_routed(route, stats)
            .await
    }

    async fn update_partition_column_statistics_routed(
        &self,
        route: CatalogRoute<'_>,
        stats: &ColumnStatistics,
    ) -> Result<bool> {
        ensure_catalog_matches(
            "ColumnStatistics.stats_desc.cat_name",
            route.name(),
            stats.stats_desc.cat_name.as_deref(),
        )?;
        let stats = match (route, stats.stats_desc.cat_name.is_none()) {
            (CatalogRoute::Explicit(catalog), true) => {
                let mut owned = stats.clone();
                owned.stats_desc.cat_name = Some(catalog.to_owned());
                Cow::Owned(owned)
            }
            _ => Cow::Borrowed(stats),
        };
        let engine_scoped = stats.engine.is_some();
        let args = UpdatePartitionColumnStatisticsArgs {
            stats_obj: stats,
            unknown_fields: Default::default(),
        };
        let reply = if engine_scoped {
            self.execute_routed_hive4_stats::<_, UpdatePartitionColumnStatisticsResult>(
                route,
                "engine-scoped legacy partition statistics update",
                "update_partition_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        } else {
            self.execute_routed::<_, UpdatePartitionColumnStatisticsResult>(
                route,
                "legacy partition statistics update in an explicit catalog",
                "update_partition_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        };
        match reply {
            Reply::Success(result) => Ok(result),
            Reply::Declared(UpdatePartitionColumnStatisticsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(UpdatePartitionColumnStatisticsError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(UpdatePartitionColumnStatisticsError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(UpdatePartitionColumnStatisticsError::InvalidInput(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Writes table-level column statistics with Hive 4's transactional
    /// precondition and engine.
    ///
    /// The request must contain exactly one statistics object, must not set
    /// `needMerge`, and must set `writeId` and `validWriteIdList` together
    /// (with a positive write id) or leave both absent.
    ///
    /// Hive selects the row by the inner
    /// [`ColumnStatistics::engine`](crate::model::ColumnStatistics::engine).
    /// An engine set on [`SetPartitionsStatsRequest`] is applied to inner
    /// objects that omit one; an outer/inner mismatch is rejected before any
    /// connection is attempted. This keeps an explicit engine selection from
    /// silently overwriting the `hive` row.
    ///
    /// The `update_table_column_statistics_req` RPC was added in Hive 4. On
    /// Hive 3 this method returns [`Error::Unsupported`] and never falls back
    /// to the legacy `update_table_column_statistics` RPC, which cannot carry
    /// the write id or engine.
    pub async fn update_table_column_statistics_req(
        &self,
        request: &SetPartitionsStatsRequest,
    ) -> Result<bool> {
        let route = CatalogRoute::from_object(stats_update_catalog(request));
        self.update_table_column_statistics_req_routed(route, request)
            .await
    }

    async fn update_table_column_statistics_req_routed(
        &self,
        route: CatalogRoute<'_>,
        request: &SetPartitionsStatsRequest,
    ) -> Result<bool> {
        let request = normalize_stats_update(route, request)?;
        let args = UpdateTableColumnStatisticsReqArgs {
            req: request,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, UpdateTableColumnStatisticsReqResult>(
                route,
                "transactional table statistics update in an explicit catalog",
                "update_table_column_statistics_req",
                &args,
                RpcSemantics::Mutating,
            )
            .await
        {
            Ok(Reply::Success(response)) => Ok(response.result),
            Ok(Reply::Declared(UpdateTableColumnStatisticsReqError::NoSuchObject(exception))) => {
                Err(server_error(exception))
            }
            Ok(Reply::Declared(UpdateTableColumnStatisticsReqError::InvalidObject(exception))) => {
                Err(server_error(exception))
            }
            Ok(Reply::Declared(UpdateTableColumnStatisticsReqError::Meta(exception))) => {
                Err(server_error(exception))
            }
            Ok(Reply::Declared(UpdateTableColumnStatisticsReqError::InvalidInput(exception))) => {
                Err(server_error(exception))
            }
            Err(error) if is_unknown_method(&error) => Err(Error::Unsupported(Unsupported::new(
                "transactional table column statistics update",
                format!(
                    "the connected Hive Metastore does not implement \
                     update_table_column_statistics_req; refusing to drop the writeId \
                     and engine preconditions (server: {error})"
                ),
            ))),
            Err(error) => Err(error),
        }
    }

    /// Writes partition-level column statistics with Hive 4's transactional
    /// precondition and engine.
    ///
    /// The request must contain exactly one statistics object, must not set
    /// `needMerge`, and must set `writeId` and `validWriteIdList` together
    /// (with a positive write id) or leave both absent.
    ///
    /// Hive selects the row by the inner
    /// [`ColumnStatistics::engine`](crate::model::ColumnStatistics::engine).
    /// An engine set on [`SetPartitionsStatsRequest`] is applied to inner
    /// objects that omit one; an outer/inner mismatch is rejected before any
    /// connection is attempted. This keeps an explicit engine selection from
    /// silently overwriting the `hive` row.
    ///
    /// The `update_partition_column_statistics_req` RPC was added in Hive 4.
    /// On Hive 3 this method returns [`Error::Unsupported`] and never falls
    /// back to the legacy `update_partition_column_statistics` RPC, which
    /// cannot carry the write id or engine.
    pub async fn update_partition_column_statistics_req(
        &self,
        request: &SetPartitionsStatsRequest,
    ) -> Result<bool> {
        let route = CatalogRoute::from_object(stats_update_catalog(request));
        self.update_partition_column_statistics_req_routed(route, request)
            .await
    }

    async fn update_partition_column_statistics_req_routed(
        &self,
        route: CatalogRoute<'_>,
        request: &SetPartitionsStatsRequest,
    ) -> Result<bool> {
        let request = normalize_stats_update(route, request)?;
        let args = UpdatePartitionColumnStatisticsReqArgs {
            req: request,
            unknown_fields: Default::default(),
        };
        match self
            .execute_routed::<_, UpdatePartitionColumnStatisticsReqResult>(
                route,
                "transactional partition statistics update in an explicit catalog",
                "update_partition_column_statistics_req",
                &args,
                RpcSemantics::Mutating,
            )
            .await
        {
            Ok(Reply::Success(response)) => Ok(response.result),
            Ok(Reply::Declared(UpdatePartitionColumnStatisticsReqError::NoSuchObject(
                exception,
            ))) => Err(server_error(exception)),
            Ok(Reply::Declared(UpdatePartitionColumnStatisticsReqError::InvalidObject(
                exception,
            ))) => Err(server_error(exception)),
            Ok(Reply::Declared(UpdatePartitionColumnStatisticsReqError::Meta(exception))) => {
                Err(server_error(exception))
            }
            Ok(Reply::Declared(UpdatePartitionColumnStatisticsReqError::InvalidInput(
                exception,
            ))) => Err(server_error(exception)),
            Err(error) if is_unknown_method(&error) => Err(Error::Unsupported(Unsupported::new(
                "transactional partition column statistics update",
                format!(
                    "the connected Hive Metastore does not implement \
                     update_partition_column_statistics_req; refusing to drop the writeId \
                     and engine preconditions (server: {error})"
                ),
            ))),
            Err(error) => Err(error),
        }
    }

    /// Deletes table-level column statistics.
    ///
    /// `engine` selects a Hive 4 statistics row by engine name. `None` omits
    /// the argument. On Hive 4 that means "no engine predicate"; it is only
    /// unambiguous when the column has one engine row, because HMS rejects an
    /// ambiguous multi-row delete. Hive 3 stores one row per column, so `None`
    /// deletes that row. An explicit engine returns [`Error::Unsupported`] on
    /// Hive 3 instead of being silently ignored. The 4th argument is the Hive
    /// 4 position.
    ///
    /// Hive 4 rejects this RPC for a transactional table because a plain
    /// delete has no write id. That failure is returned as a server error; the
    /// client does not invent a transactional delete.
    pub async fn delete_table_column_statistics(
        &self,
        db_name: &str,
        table_name: &str,
        column_name: &str,
        engine: Option<&str>,
    ) -> Result<bool> {
        self.delete_table_column_statistics_routed(
            CatalogRoute::Default,
            db_name,
            table_name,
            column_name,
            engine,
        )
        .await
    }

    async fn delete_table_column_statistics_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        column_name: &str,
        engine: Option<&str>,
    ) -> Result<bool> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = DeleteTableColumnStatisticsArgs {
            db_name: db_name.into_owned(),
            tbl_name: table_name.to_owned(),
            col_name: column_name.to_owned(),
            engine: engine.map(str::to_owned),
            unknown_fields: Default::default(),
        };
        let reply = if args.engine.is_some() {
            self.execute_routed_hive4_stats::<_, DeleteTableColumnStatisticsResult>(
                route,
                "engine-scoped table statistics delete",
                "delete_table_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        } else {
            self.execute_routed::<_, DeleteTableColumnStatisticsResult>(
                route,
                "table statistics delete in an explicit catalog",
                "delete_table_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        };
        match reply {
            Reply::Success(result) => Ok(result),
            Reply::Declared(DeleteTableColumnStatisticsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DeleteTableColumnStatisticsError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DeleteTableColumnStatisticsError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DeleteTableColumnStatisticsError::InvalidInput(exception)) => {
                Err(server_error(exception))
            }
        }
    }

    /// Deletes partition-level column statistics.
    ///
    /// `engine` selects a Hive 4 statistics row by engine name. `None` omits
    /// the argument. On Hive 4 that means "no engine predicate"; it is only
    /// unambiguous when the partition has one engine row, because HMS rejects
    /// an ambiguous multi-row delete. Hive 3 stores one row per partition, so
    /// `None` deletes that row. An explicit engine returns
    /// [`Error::Unsupported`] on Hive 3 instead of being silently ignored. The
    /// 5th argument is the Hive 4 position.
    ///
    /// Hive 4 rejects this RPC for a transactional table because a plain
    /// delete has no write id. That failure is returned as a server error; the
    /// client does not invent a transactional delete.
    pub async fn delete_partition_column_statistics(
        &self,
        db_name: &str,
        table_name: &str,
        partition_name: &str,
        column_name: &str,
        engine: Option<&str>,
    ) -> Result<bool> {
        self.delete_partition_column_statistics_routed(
            CatalogRoute::Default,
            db_name,
            table_name,
            partition_name,
            column_name,
            engine,
        )
        .await
    }

    async fn delete_partition_column_statistics_routed(
        &self,
        route: CatalogRoute<'_>,
        db_name: &str,
        table_name: &str,
        partition_name: &str,
        column_name: &str,
        engine: Option<&str>,
    ) -> Result<bool> {
        let db_name = catalog_db_name(route, db_name)?;
        let args = DeletePartitionColumnStatisticsArgs {
            db_name: db_name.into_owned(),
            tbl_name: table_name.to_owned(),
            part_name: partition_name.to_owned(),
            col_name: column_name.to_owned(),
            engine: engine.map(str::to_owned),
            unknown_fields: Default::default(),
        };
        let reply = if args.engine.is_some() {
            self.execute_routed_hive4_stats::<_, DeletePartitionColumnStatisticsResult>(
                route,
                "engine-scoped partition statistics delete",
                "delete_partition_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        } else {
            self.execute_routed::<_, DeletePartitionColumnStatisticsResult>(
                route,
                "partition statistics delete in an explicit catalog",
                "delete_partition_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        };
        match reply {
            Reply::Success(result) => Ok(result),
            Reply::Declared(DeletePartitionColumnStatisticsError::NoSuchObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DeletePartitionColumnStatisticsError::Meta(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DeletePartitionColumnStatisticsError::InvalidObject(exception)) => {
                Err(server_error(exception))
            }
            Reply::Declared(DeletePartitionColumnStatisticsError::InvalidInput(exception)) => {
                Err(server_error(exception))
            }
        }
    }
}

impl CatalogClient<'_> {
    /// Reads one column's table-level statistics from this handle's catalog
    /// through the legacy `get_table_column_statistics` RPC.
    ///
    /// On Hive 4 the server always reads the `hive` engine; use
    /// [`CatalogClient::get_table_statistics`] when the engine or a
    /// transactional write id list matters.
    pub async fn get_table_column_statistics(
        &self,
        db_name: &str,
        table_name: &str,
        column_name: &str,
    ) -> Result<ColumnStatistics> {
        self.client()
            .get_table_column_statistics_routed(self.route(), db_name, table_name, column_name)
            .await
    }

    /// Reads one column's partition-level statistics from this handle's
    /// catalog through the legacy `get_partition_column_statistics` RPC.
    ///
    /// On Hive 4 the server always reads the `hive` engine; use
    /// [`CatalogClient::get_partitions_statistics`] when the engine or a
    /// transactional write id list matters.
    pub async fn get_partition_column_statistics(
        &self,
        db_name: &str,
        table_name: &str,
        partition_name: &str,
        column_name: &str,
    ) -> Result<ColumnStatistics> {
        self.client()
            .get_partition_column_statistics_routed(
                self.route(),
                db_name,
                table_name,
                partition_name,
                column_name,
            )
            .await
    }

    /// Reads table-level column statistics from this handle's catalog.
    ///
    /// A request that omits `cat_name` is read from this handle's catalog; a
    /// request that names a different catalog is rejected before any request
    /// is sent.
    pub async fn get_table_statistics(
        &self,
        request: &TableStatsRequest,
    ) -> Result<TableStatsResult> {
        self.client()
            .get_table_statistics_routed(self.route(), request)
            .await
    }

    /// Reads partition-level column statistics from this handle's catalog.
    ///
    /// A request that omits `cat_name` is read from this handle's catalog; a
    /// request that names a different catalog is rejected before any request
    /// is sent.
    pub async fn get_partitions_statistics(
        &self,
        request: &PartitionsStatsRequest,
    ) -> Result<PartitionsStatsResult> {
        self.client()
            .get_partitions_statistics_routed(self.route(), request)
            .await
    }

    /// Writes table-level column statistics through the legacy
    /// `update_table_column_statistics` RPC in this handle's catalog.
    pub async fn update_table_column_statistics(&self, stats: &ColumnStatistics) -> Result<bool> {
        self.client()
            .update_table_column_statistics_routed(self.route(), stats)
            .await
    }

    /// Writes partition-level column statistics through the legacy
    /// `update_partition_column_statistics` RPC in this handle's catalog.
    pub async fn update_partition_column_statistics(
        &self,
        stats: &ColumnStatistics,
    ) -> Result<bool> {
        self.client()
            .update_partition_column_statistics_routed(self.route(), stats)
            .await
    }

    /// Writes table-level column statistics with Hive 4's transactional
    /// precondition in this handle's catalog.
    ///
    /// A request whose statistics omit `stats_desc.cat_name` is written to
    /// this handle's catalog; a request that names a different catalog is
    /// rejected before any request is sent.
    pub async fn update_table_column_statistics_req(
        &self,
        request: &SetPartitionsStatsRequest,
    ) -> Result<bool> {
        self.client()
            .update_table_column_statistics_req_routed(self.route(), request)
            .await
    }

    /// Writes partition-level column statistics with Hive 4's transactional
    /// precondition in this handle's catalog.
    ///
    /// A request whose statistics omit `stats_desc.cat_name` is written to
    /// this handle's catalog; a request that names a different catalog is
    /// rejected before any request is sent.
    pub async fn update_partition_column_statistics_req(
        &self,
        request: &SetPartitionsStatsRequest,
    ) -> Result<bool> {
        self.client()
            .update_partition_column_statistics_req_routed(self.route(), request)
            .await
    }

    /// Deletes table-level column statistics from this handle's catalog.
    pub async fn delete_table_column_statistics(
        &self,
        db_name: &str,
        table_name: &str,
        column_name: &str,
        engine: Option<&str>,
    ) -> Result<bool> {
        self.client()
            .delete_table_column_statistics_routed(
                self.route(),
                db_name,
                table_name,
                column_name,
                engine,
            )
            .await
    }

    /// Deletes partition-level column statistics from this handle's catalog.
    pub async fn delete_partition_column_statistics(
        &self,
        db_name: &str,
        table_name: &str,
        partition_name: &str,
        column_name: &str,
        engine: Option<&str>,
    ) -> Result<bool> {
        self.client()
            .delete_partition_column_statistics_routed(
                self.route(),
                db_name,
                table_name,
                partition_name,
                column_name,
                engine,
            )
            .await
    }
}

/// Hive returns a null success value, rather than a declared
/// `NoSuchObjectException`, when a legacy statistics read finds nothing. The
/// IDL still documents the missing-statistics outcome as `NoSuchObject`, so
/// expose it as a typed server error instead of a protocol violation.
fn missing_column_statistics(error: Error) -> Error {
    if matches!(
        &error,
        Error::Protocol(protocol) if protocol.kind() == ProtocolErrorKind::MissingResult
    ) {
        return Error::Server(ServerError::NoSuchObjectException {
            message: "column statistics do not exist".to_owned(),
        });
    }
    error
}

/// Returns the catalog a Hive 4 statistics update names, if any.
///
/// The update RPCs carry the catalog on the nested statistics objects, so the
/// first object decides the route; `normalize_stats_update` rejects an object
/// that disagrees.
fn stats_update_catalog(request: &SetPartitionsStatsRequest) -> Option<&str> {
    request
        .col_stats
        .first()
        .and_then(|stats| stats.stats_desc.cat_name.as_deref())
}

/// Validates and prepares a Hive 4 statistics update request for `route`.
///
/// The rewrite is skipped entirely when the request already names the route's
/// catalog and every object already names an engine, so a complete request is
/// encoded from the caller's value. Otherwise the request is copied once and
/// only the omitted fields are filled in.
fn normalize_stats_update<'a>(
    route: CatalogRoute<'_>,
    request: &'a SetPartitionsStatsRequest,
) -> Result<Cow<'a, SetPartitionsStatsRequest>> {
    validate_stats_update(request)?;
    for stats in &request.col_stats {
        ensure_catalog_matches(
            "ColumnStatistics.stats_desc.cat_name",
            route.name(),
            stats.stats_desc.cat_name.as_deref(),
        )?;
    }

    let engine = request.engine.as_deref();
    let fill_catalog = matches!(route, CatalogRoute::Explicit(_))
        && request
            .col_stats
            .iter()
            .any(|stats| stats.stats_desc.cat_name.is_none());
    let fill_engine = engine.is_some_and(|_| {
        request
            .col_stats
            .iter()
            .any(|stats| stats.engine.as_deref().is_none())
    });
    if !fill_catalog && !fill_engine {
        return Ok(Cow::Borrowed(request));
    }

    let mut owned = request.clone();
    if let CatalogRoute::Explicit(catalog) = route {
        for stats in &mut owned.col_stats {
            if stats.stats_desc.cat_name.is_none() {
                stats.stats_desc.cat_name = Some(catalog.to_owned());
            }
        }
    }
    if let Some(engine) = engine {
        for stats in &mut owned.col_stats {
            if stats.engine.is_none() {
                stats.engine = Some(engine.to_owned());
            }
        }
    }
    Ok(Cow::Owned(owned))
}

/// Rejects a statistics update that the Hive 4 `*_req` RPCs cannot carry.
fn validate_stats_update(request: &SetPartitionsStatsRequest) -> Result<()> {
    if request.col_stats.len() != 1 {
        return Err(Error::Config(ConfigError::InvalidColumnStatisticsRequest {
            reason: "the Hive 4 update requests accept exactly one statistics object".to_owned(),
        }));
    }
    if request.need_merge == Some(true) {
        return Err(Error::Config(ConfigError::InvalidColumnStatisticsRequest {
            reason: "the non-aggregate update requests do not support needMerge".to_owned(),
        }));
    }
    match (&request.write_id, &request.valid_write_id_list) {
        (None, None) => {}
        (Some(write_id), Some(_)) if *write_id > 0 => {}
        (Some(write_id), Some(_)) => {
            return Err(Error::Config(ConfigError::InvalidColumnStatisticsRequest {
                reason: format!(
                    "write_id must be positive when valid_write_id_list is set, got {write_id}"
                ),
            }));
        }
        _ => {
            return Err(Error::Config(ConfigError::InvalidColumnStatisticsRequest {
                reason: "write_id and valid_write_id_list must be set together".to_owned(),
            }));
        }
    }

    if let Some(engine) = request.engine.as_deref() {
        for stats in &request.col_stats {
            if let Some(inner) = stats.engine.as_deref() {
                if inner != engine {
                    return Err(Error::Config(ConfigError::InvalidColumnStatisticsRequest {
                        reason: format!(
                            "the request engine {engine:?} conflicts with the inner \
                             ColumnStatistics.engine {inner:?}"
                        ),
                    }));
                }
            }
        }
    }
    Ok(())
}
