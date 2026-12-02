//! Table and partition column-statistics RPCs.

use crate::client::Client;
use crate::client::RpcSemantics;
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
        let args = GetTableColumnStatisticsArgs {
            db_name: db_name.to_owned(),
            tbl_name: table_name.to_owned(),
            col_name: column_name.to_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetTableColumnStatisticsResult>(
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
        let args = GetPartitionColumnStatisticsArgs {
            db_name: db_name.to_owned(),
            tbl_name: table_name.to_owned(),
            part_name: partition_name.to_owned(),
            col_name: column_name.to_owned(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetPartitionColumnStatisticsResult>(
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
    /// The request is sent as-is. Hive 4 uses `engine` and
    /// `valid_write_id_list` to select the engine row and enforce snapshot
    /// visibility. Hive 3.1.3 ignores fields 5 through 7 because its request
    /// struct ends at `catName`; a snapshot-qualified read therefore has no
    /// Hive 3 equivalent and is only meaningful against Hive 4.
    pub async fn get_table_statistics(
        &self,
        request: &TableStatsRequest,
    ) -> Result<TableStatsResult> {
        let args = GetTableStatisticsArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetTableStatisticsResult>(
                "get_table_statistics_req",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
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
    /// The request is sent as-is. Hive 4 uses `engine` and
    /// `valid_write_id_list` to select the engine rows and enforce snapshot
    /// visibility. Hive 3.1.3 ignores fields 6 and 7 because its request
    /// struct ends at `catName`; a snapshot-qualified read therefore has no
    /// Hive 3 equivalent and is only meaningful against Hive 4.
    pub async fn get_partitions_statistics(
        &self,
        request: &PartitionsStatsRequest,
    ) -> Result<PartitionsStatsResult> {
        let args = GetPartitionsStatisticsArgs {
            request: request.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, GetPartitionsStatisticsResult>(
                "get_partitions_statistics_req",
                &args,
                RpcSemantics::ReadOnly,
            )
            .await?
        {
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
    /// no engine or transactional write id, so on Hive 4 it writes the `hive`
    /// engine and HMS rejects it for a transactional table. Use
    /// [`Client::update_table_column_statistics_req`] for a transactional
    /// update; this method never silently substitutes a different RPC.
    pub async fn update_table_column_statistics(&self, stats: &ColumnStatistics) -> Result<bool> {
        let args = UpdateTableColumnStatisticsArgs {
            stats_obj: stats.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, UpdateTableColumnStatisticsResult>(
                "update_table_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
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
    /// no engine or transactional write id, so on Hive 4 it writes the `hive`
    /// engine and HMS rejects it for a transactional table. Use
    /// [`Client::update_partition_column_statistics_req`] for a transactional
    /// update; this method never silently substitutes a different RPC.
    pub async fn update_partition_column_statistics(
        &self,
        stats: &ColumnStatistics,
    ) -> Result<bool> {
        let args = UpdatePartitionColumnStatisticsArgs {
            stats_obj: stats.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, UpdatePartitionColumnStatisticsResult>(
                "update_partition_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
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
    /// The `update_table_column_statistics_req` RPC was added in Hive 4. On
    /// Hive 3 this method returns [`Error::Unsupported`] and never falls back
    /// to the legacy `update_table_column_statistics` RPC, which cannot carry
    /// the write id or engine.
    pub async fn update_table_column_statistics_req(
        &self,
        request: &SetPartitionsStatsRequest,
    ) -> Result<bool> {
        validate_stats_update(request).map_err(Error::Config)?;
        let args = UpdateTableColumnStatisticsReqArgs {
            req: request.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, UpdateTableColumnStatisticsReqResult>(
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
    /// The `update_partition_column_statistics_req` RPC was added in Hive 4.
    /// On Hive 3 this method returns [`Error::Unsupported`] and never falls
    /// back to the legacy `update_partition_column_statistics` RPC, which
    /// cannot carry the write id or engine.
    pub async fn update_partition_column_statistics_req(
        &self,
        request: &SetPartitionsStatsRequest,
    ) -> Result<bool> {
        validate_stats_update(request).map_err(Error::Config)?;
        let args = UpdatePartitionColumnStatisticsReqArgs {
            req: request.clone(),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, UpdatePartitionColumnStatisticsReqResult>(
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
    /// the argument, which Hive 4 treats as "any engine" and Hive 3 treats the
    /// same as its single statistics row. The 4th argument is the Hive 4
    /// position; Hive 3.1.3 ignores the extra field.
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
        let args = DeleteTableColumnStatisticsArgs {
            db_name: db_name.to_owned(),
            tbl_name: table_name.to_owned(),
            col_name: column_name.to_owned(),
            engine: engine.map(str::to_owned),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, DeleteTableColumnStatisticsResult>(
                "delete_table_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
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
    /// the argument, which Hive 4 treats as "any engine" and Hive 3 treats the
    /// same as its single statistics row. The 5th argument is the Hive 4
    /// position; Hive 3.1.3 ignores the extra field.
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
        let args = DeletePartitionColumnStatisticsArgs {
            db_name: db_name.to_owned(),
            tbl_name: table_name.to_owned(),
            part_name: partition_name.to_owned(),
            col_name: column_name.to_owned(),
            engine: engine.map(str::to_owned),
            unknown_fields: Default::default(),
        };
        match self
            .execute::<_, DeletePartitionColumnStatisticsResult>(
                "delete_partition_column_statistics",
                &args,
                RpcSemantics::Mutating,
            )
            .await?
        {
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

fn validate_stats_update(request: &SetPartitionsStatsRequest) -> Result<(), ConfigError> {
    if request.col_stats.len() != 1 {
        return Err(ConfigError::InvalidColumnStatisticsRequest {
            reason: "the Hive 4 update requests accept exactly one statistics object".to_owned(),
        });
    }
    if request.need_merge == Some(true) {
        return Err(ConfigError::InvalidColumnStatisticsRequest {
            reason: "the non-aggregate update requests do not support needMerge".to_owned(),
        });
    }
    match (&request.write_id, &request.valid_write_id_list) {
        (None, None) => Ok(()),
        (Some(write_id), Some(_)) if *write_id > 0 => Ok(()),
        (Some(write_id), Some(_)) => Err(ConfigError::InvalidColumnStatisticsRequest {
            reason: format!(
                "write_id must be positive when valid_write_id_list is set, got {write_id}"
            ),
        }),
        _ => Err(ConfigError::InvalidColumnStatisticsRequest {
            reason: "write_id and valid_write_id_list must be set together".to_owned(),
        }),
    }
}
