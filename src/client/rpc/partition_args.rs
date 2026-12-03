//! Wire argument and result structs for Partition RPCs.
//!
//! These are the legacy request forms shared by Hive 2.3, 3.x, and 4.x. A
//! non-default catalog is routed by the catalog-qualified database name; the
//! Hive 4 `*_req` forms are not needed for the RPCs modelled here.

use std::borrow::Cow;

use crate::model::{
    AlreadyExistsException, InvalidObjectException, InvalidOperationException, MetaException,
    NoSuchObjectException, Partition,
};
use crate::wire::{thrift_result, thrift_struct};

thrift_struct! {
    pub(crate) struct AddPartitionArgs<'a> {
        1: required new_part: Cow<'a, Partition>,
    }
}

thrift_result! {
    pub(crate) struct AddPartitionResult {
        success: Partition,
        throws AddPartitionError {
            1: InvalidObject(InvalidObjectException),
            2: AlreadyExists(AlreadyExistsException),
            3: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct AddPartitionsArgs<'a> {
        1: required new_parts: Cow<'a, [Partition]>,
    }
}

thrift_result! {
    pub(crate) struct AddPartitionsResult {
        success: i32,
        throws AddPartitionsError {
            1: InvalidObject(InvalidObjectException),
            2: AlreadyExists(AlreadyExistsException),
            3: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetPartitionArgs {
        1: required db_name: String,
        2: required table_name: String,
        3: required part_vals: Vec<String>,
    }
}

thrift_result! {
    pub(crate) struct GetPartitionResult {
        success: Partition,
        throws GetPartitionError {
            1: Meta(MetaException),
            2: NoSuchObject(NoSuchObjectException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetPartitionsArgs {
        1: required db_name: String,
        2: required table_name: String,
        3: required max_parts: i16,
    }
}

thrift_result! {
    pub(crate) struct GetPartitionsResult {
        success: Vec<Partition>,
        throws GetPartitionsError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetPartitionNamesArgs {
        1: required db_name: String,
        2: required table_name: String,
        3: required max_parts: i16,
    }
}

thrift_struct! {
    /// Field-1 exception for `get_partition_names`, kept unclassified.
    ///
    /// Hive 2.3 declares `MetaException` at field 1; Hive 3.1.3 and 4.0 declare
    /// `NoSuchObjectException` there. The two exceptions have the same wire
    /// shape, so the public method classifies this value from the serving
    /// connection's catalog capability instead of guessing from the payload.
    pub(crate) struct PartitionNamesException {
        1: default message: String,
    }
}

thrift_result! {
    /// Result for `get_partition_names`.
    ///
    /// Field 1 is decoded without a concrete exception type. Field 2 is only
    /// sent by Hive 3.1.3+ and is always `MetaException`.
    pub(crate) struct GetPartitionNamesResult {
        success: Vec<String>,
        throws GetPartitionNamesError {
            1: FieldOne(PartitionNamesException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetPartitionsByNamesArgs {
        1: required db_name: String,
        2: required table_name: String,
        3: required names: Vec<String>,
    }
}

thrift_result! {
    pub(crate) struct GetPartitionsByNamesResult {
        success: Vec<Partition>,
        throws GetPartitionsByNamesError {
            1: Meta(MetaException),
            2: NoSuchObject(NoSuchObjectException),
            3: InvalidObject(InvalidObjectException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetPartitionsByFilterArgs {
        1: required db_name: String,
        2: required table_name: String,
        3: required filter: String,
        4: required max_parts: i16,
    }
}

thrift_result! {
    pub(crate) struct GetPartitionsByFilterResult {
        success: Vec<Partition>,
        throws GetPartitionsByFilterError {
            1: Meta(MetaException),
            2: NoSuchObject(NoSuchObjectException),
        }
    }
}

thrift_struct! {
    pub(crate) struct AlterPartitionArgs<'a> {
        1: required db_name: String,
        2: required table_name: String,
        3: required new_part: Cow<'a, Partition>,
    }
}

thrift_result! {
    pub(crate) struct AlterPartitionResult {
        void,
        throws AlterPartitionError {
            1: InvalidOperation(InvalidOperationException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct AlterPartitionsArgs<'a> {
        1: required db_name: String,
        2: required table_name: String,
        3: required new_parts: Cow<'a, [Partition]>,
    }
}

thrift_result! {
    pub(crate) struct AlterPartitionsResult {
        void,
        throws AlterPartitionsError {
            1: InvalidOperation(InvalidOperationException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct DropPartitionArgs {
        1: required db_name: String,
        2: required table_name: String,
        3: required part_vals: Vec<String>,
        4: required delete_data: bool,
    }
}

thrift_result! {
    pub(crate) struct DropPartitionResult {
        success: bool,
        throws DropPartitionError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}
