//! Wire argument and result structs for column-statistics RPCs.

use std::borrow::Cow;

use crate::model::{
    ColumnStatistics, Database, InvalidInputException, InvalidObjectException, MetaException,
    NoSuchObjectException, PartitionsStatsRequest, PartitionsStatsResult,
    SetPartitionsStatsRequest, SetPartitionsStatsResponse, TableStatsRequest, TableStatsResult,
};
use crate::wire::{thrift_result, thrift_struct};

thrift_struct! {
    pub(crate) struct GetTableColumnStatisticsArgs {
        1: required db_name: String,
        2: required tbl_name: String,
        3: required col_name: String,
    }
}

thrift_result! {
    pub(crate) struct GetTableColumnStatisticsResult {
        success: ColumnStatistics,
        throws GetTableColumnStatisticsError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
            3: InvalidInput(InvalidInputException),
            4: InvalidObject(InvalidObjectException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetPartitionColumnStatisticsArgs {
        1: required db_name: String,
        2: required tbl_name: String,
        3: required part_name: String,
        4: required col_name: String,
    }
}

thrift_result! {
    pub(crate) struct GetPartitionColumnStatisticsResult {
        success: ColumnStatistics,
        throws GetPartitionColumnStatisticsError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
            3: InvalidInput(InvalidInputException),
            4: InvalidObject(InvalidObjectException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetTableStatisticsArgs<'a> {
        1: required request: Cow<'a, TableStatsRequest>,
    }
}

thrift_result! {
    pub(crate) struct GetTableStatisticsResult {
        success: TableStatsResult,
        throws GetTableStatisticsError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetPartitionsStatisticsArgs<'a> {
        1: required request: Cow<'a, PartitionsStatsRequest>,
    }
}

thrift_result! {
    pub(crate) struct GetPartitionsStatisticsResult {
        success: PartitionsStatsResult,
        throws GetPartitionsStatisticsError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct UpdateTableColumnStatisticsArgs<'a> {
        1: required stats_obj: Cow<'a, ColumnStatistics>,
    }
}

thrift_result! {
    pub(crate) struct UpdateTableColumnStatisticsResult {
        success: bool,
        throws UpdateTableColumnStatisticsError {
            1: NoSuchObject(NoSuchObjectException),
            2: InvalidObject(InvalidObjectException),
            3: Meta(MetaException),
            4: InvalidInput(InvalidInputException),
        }
    }
}

thrift_struct! {
    pub(crate) struct UpdatePartitionColumnStatisticsArgs<'a> {
        1: required stats_obj: Cow<'a, ColumnStatistics>,
    }
}

thrift_result! {
    pub(crate) struct UpdatePartitionColumnStatisticsResult {
        success: bool,
        throws UpdatePartitionColumnStatisticsError {
            1: NoSuchObject(NoSuchObjectException),
            2: InvalidObject(InvalidObjectException),
            3: Meta(MetaException),
            4: InvalidInput(InvalidInputException),
        }
    }
}

thrift_struct! {
    pub(crate) struct UpdateTableColumnStatisticsReqArgs<'a> {
        1: required req: Cow<'a, SetPartitionsStatsRequest>,
    }
}

thrift_result! {
    pub(crate) struct UpdateTableColumnStatisticsReqResult {
        success: SetPartitionsStatsResponse,
        throws UpdateTableColumnStatisticsReqError {
            1: NoSuchObject(NoSuchObjectException),
            2: InvalidObject(InvalidObjectException),
            3: Meta(MetaException),
            4: InvalidInput(InvalidInputException),
        }
    }
}

thrift_struct! {
    pub(crate) struct UpdatePartitionColumnStatisticsReqArgs<'a> {
        1: required req: Cow<'a, SetPartitionsStatsRequest>,
    }
}

thrift_result! {
    pub(crate) struct UpdatePartitionColumnStatisticsReqResult {
        success: SetPartitionsStatsResponse,
        throws UpdatePartitionColumnStatisticsReqError {
            1: NoSuchObject(NoSuchObjectException),
            2: InvalidObject(InvalidObjectException),
            3: Meta(MetaException),
            4: InvalidInput(InvalidInputException),
        }
    }
}

thrift_struct! {
    pub(crate) struct DeleteTableColumnStatisticsArgs {
        1: required db_name: String,
        2: required tbl_name: String,
        3: required col_name: String,
        4: optional engine: String,
    }
}

thrift_result! {
    pub(crate) struct DeleteTableColumnStatisticsResult {
        success: bool,
        throws DeleteTableColumnStatisticsError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
            3: InvalidObject(InvalidObjectException),
            4: InvalidInput(InvalidInputException),
        }
    }
}

thrift_struct! {
    pub(crate) struct DeletePartitionColumnStatisticsArgs {
        1: required db_name: String,
        2: required tbl_name: String,
        3: required part_name: String,
        4: required col_name: String,
        5: optional engine: String,
    }
}

thrift_result! {
    pub(crate) struct DeletePartitionColumnStatisticsResult {
        success: bool,
        throws DeletePartitionColumnStatisticsError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
            3: InvalidObject(InvalidObjectException),
            4: InvalidInput(InvalidInputException),
        }
    }
}

thrift_struct! {
    /// Low-level request used only to detect Hive 4 statistics features.
    ///
    /// `get_database_req` is a read-only RPC added in Hive 4. Hive 3 and older
    /// answer `UNKNOWN_METHOD`, which lets the client reject engine- or
    /// snapshot-scoped statistics requests on the endpoint that would
    /// otherwise ignore those fields.
    pub(crate) struct GetDatabaseProbeRequest {
        1: required name: String,
    }
}

thrift_struct! {
    pub(crate) struct GetDatabaseProbeArgs {
        1: required req: GetDatabaseProbeRequest,
    }
}

thrift_result! {
    pub(crate) struct GetDatabaseProbeResult {
        success: Database,
        throws GetDatabaseProbeError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}
