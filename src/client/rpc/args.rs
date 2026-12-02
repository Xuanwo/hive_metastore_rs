//! Wire argument and result structs for Database and Table RPCs.

use crate::model::{
    AlreadyExistsException, AlterTableRequest, AlterTableResponse, Database,
    InvalidObjectException, InvalidOperationException, MetaException, NoSuchObjectException, Table,
    UnknownDbException,
};
use crate::wire::{thrift_result, thrift_struct};

thrift_struct! {
    pub(crate) struct CreateDatabaseArgs {
        1: required database: Database,
    }
}

thrift_result! {
    pub(crate) struct CreateDatabaseResult {
        void,
        throws CreateDatabaseError {
            1: AlreadyExists(AlreadyExistsException),
            2: InvalidObject(InvalidObjectException),
            3: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetDatabaseArgs {
        1: required name: String,
    }
}

thrift_result! {
    pub(crate) struct GetDatabaseResult {
        success: Database,
        throws GetDatabaseError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct DropDatabaseArgs {
        1: required name: String,
        2: required delete_data: bool,
        3: required cascade: bool,
    }
}

thrift_result! {
    pub(crate) struct DropDatabaseResult {
        void,
        throws DropDatabaseError {
            1: NoSuchObject(NoSuchObjectException),
            2: InvalidOperation(InvalidOperationException),
            3: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetAllDatabasesArgs {}
}

thrift_result! {
    pub(crate) struct GetAllDatabasesResult {
        success: Vec<String>,
        throws GetAllDatabasesError {
            1: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetDatabasesArgs {
        1: required pattern: String,
    }
}

thrift_result! {
    pub(crate) struct GetDatabasesResult {
        success: Vec<String>,
        throws GetDatabasesError {
            1: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct AlterDatabaseArgs {
        1: required db_name: String,
        2: required database: Database,
    }
}

thrift_result! {
    pub(crate) struct AlterDatabaseResult {
        void,
        throws AlterDatabaseError {
            1: Meta(MetaException),
            2: NoSuchObject(NoSuchObjectException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetAllTablesArgs {
        1: required db_name: String,
    }
}

thrift_result! {
    pub(crate) struct GetAllTablesResult {
        success: Vec<String>,
        throws GetAllTablesError {
            1: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct CreateTableArgs {
        1: required table: Table,
    }
}

thrift_result! {
    pub(crate) struct CreateTableResult {
        void,
        throws CreateTableError {
            1: AlreadyExists(AlreadyExistsException),
            2: InvalidObject(InvalidObjectException),
            3: Meta(MetaException),
            4: NoSuchObject(NoSuchObjectException),
        }
    }
}

thrift_struct! {
    /// `struct GetTableRequest` from the Hive 4.0.0 IDL.
    ///
    /// Hive 2.3 and 3.1.3 define the same first two fields. Hive 3.1.3 adds
    /// the optional `catName` field used for non-default catalog routing.
    pub(crate) struct GetTableRequest {
        1: required db_name: String,
        2: required tbl_name: String,
        4: optional cat_name: String,
    }
}

thrift_struct! {
    /// `struct GetTableResult` from the Hive 4.0.0 IDL.
    pub(crate) struct GetTableResult {
        1: required table: Table,
    }
}

thrift_struct! {
    pub(crate) struct GetTableReqArgs {
        1: required req: GetTableRequest,
    }
}

thrift_result! {
    pub(crate) struct GetTableReqResult {
        success: GetTableResult,
        throws GetTableReqError {
            1: Meta(MetaException),
            2: NoSuchObject(NoSuchObjectException),
        }
    }
}

thrift_struct! {
    pub(crate) struct GetTableObjectsByNameArgs {
        1: required db_name: String,
        2: required table_names: Vec<String>,
    }
}

thrift_result! {
    pub(crate) struct GetTableObjectsByNameResult {
        success: Vec<Table>,
        throws GetTableObjectsByNameError {
            1: Meta(MetaException),
            2: InvalidOperation(InvalidOperationException),
            3: UnknownDb(UnknownDbException),
        }
    }
}

thrift_struct! {
    pub(crate) struct AlterTableArgs {
        1: required db_name: String,
        2: required table_name: String,
        3: required table: Table,
    }
}

thrift_result! {
    pub(crate) struct AlterTableResult {
        void,
        throws AlterTableError {
            1: InvalidOperation(InvalidOperationException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct AlterTableReqArgs {
        1: required req: AlterTableRequest,
    }
}

thrift_result! {
    pub(crate) struct AlterTableReqResult {
        success: AlterTableResponse,
        throws AlterTableReqError {
            1: InvalidOperation(InvalidOperationException),
            2: Meta(MetaException),
        }
    }
}

thrift_struct! {
    pub(crate) struct DropTableArgs {
        1: required db_name: String,
        2: required table_name: String,
        3: required delete_data: bool,
    }
}

thrift_result! {
    pub(crate) struct DropTableResult {
        void,
        throws DropTableError {
            1: NoSuchObject(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}
