use super::*;

thrift_enum! {
    /// `enum Kind` from the fixture IDL. `FUTURE = 99` is deliberately not
    /// modelled so tests can exercise an unknown enum value.
    pub(crate) enum Kind {
        ALPHA = 1,
        BETA = 2,
    }
}

thrift_enum! {
    /// `enum PrincipalType` from `hive_metastore.thrift`.
    pub(crate) enum PrincipalType {
        USER = 1,
        ROLE = 2,
        GROUP = 3,
    }
}

thrift_struct! {
    /// `struct Inner` from the fixture IDL.
    pub(crate) struct Inner {
        1: required name: String,
        2: optional value: i32,
        3: optional flag: bool,
    }
}

thrift_union! {
    /// `union Choice` from the fixture IDL.
    pub(crate) union Choice {
        1: optional text: String,
        2: optional number: i64,
        3: optional inner: Inner,
    }
}

thrift_struct! {
    /// `struct Outer` from the fixture IDL.
    pub(crate) struct Outer {
        1: required id: String,
        2: optional inner: Inner,
        3: optional inners: Vec<Inner>,
        4: optional tags: BTreeSet<String>,
        5: optional by_name: BTreeMap<String, Inner>,
        6: optional kind: Kind,
        7: optional numbers: BTreeMap<i32, Vec<String>>,
        8: optional_binary payload: Vec<u8>,
        9: optional ratio: f64,
        10: optional big: i64,
        11: optional ints: Vec<i32>,
        12: optional choice: Choice,
    }
}

thrift_struct! {
    /// Model used to exercise binary and list-of-byte field codecs.
    pub(crate) struct BinaryFields {
        1: optional_binary binary_data: Vec<u8>,
        2: optional byte_list: Vec<i8>,
        3: required_binary required_binary_data: Vec<u8>,
    }
}

thrift_struct! {
    /// Small recursive model used to exercise `Box<T>` and nesting charges.
    pub(crate) struct Node {
        1: required value: i32,
        2: optional next: Box<Node>,
    }
}

thrift_struct! {
    /// `struct Database` from `hive_metastore.thrift`, with field 5
    /// (`privileges`) intentionally left unknown to the model.
    pub(crate) struct Database {
        1: required name: String,
        2: required description: String,
        3: required location_uri: String,
        4: required parameters: BTreeMap<String, String>,
        6: optional owner_name: String,
        7: optional owner_type: PrincipalType,
        8: optional catalog_name: String,
    }
}

thrift_struct! {
    /// Arguments for `get_outer` in the fixture IDL.
    pub(crate) struct GetOuterArgs {
        1: required id: String,
    }
}

thrift_struct! {
    /// `exception FixtureError` from the fixture IDL.
    pub(crate) struct FixtureError {
        1: required message: String,
    }
}

thrift_result! {
    /// Result for `get_outer`.
    pub(crate) struct GetOuterResult {
        success: Outer,
        throws GetOuterError {
            1: NoSuchObject(FixtureError),
            2: Meta(FixtureError),
        }
    }
}

thrift_result! {
    /// Result for `drop_outer`.
    pub(crate) struct DropOuterResult {
        void,
        throws DropOuterError {
            1: NoSuchObject(FixtureError),
        }
    }
}
