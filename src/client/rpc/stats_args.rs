//! Wire argument and result structs for column-statistics RPCs.

use crate::model::{
    ColumnStatistics, InvalidInputException, InvalidObjectException, MetaException,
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
    pub(crate) struct GetTableStatisticsArgs {
        1: required request: TableStatsRequest,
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
    pub(crate) struct GetPartitionsStatisticsArgs {
        1: required request: PartitionsStatsRequest,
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
    pub(crate) struct UpdateTableColumnStatisticsArgs {
        1: required stats_obj: ColumnStatistics,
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
    pub(crate) struct UpdatePartitionColumnStatisticsArgs {
        1: required stats_obj: ColumnStatistics,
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
    pub(crate) struct UpdateTableColumnStatisticsReqArgs {
        1: required req: SetPartitionsStatsRequest,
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
    pub(crate) struct UpdatePartitionColumnStatisticsReqArgs {
        1: required req: SetPartitionsStatsRequest,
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
