use std::collections::{BTreeMap, BTreeSet};

use crate::wire::{
    AllocationBudget, TBinaryEncoder, ThriftValue, UnknownFields, WireConfig, WireReader, WireType,
    thrift_enum, thrift_result, thrift_struct, thrift_union,
};

mod defensive;
mod envelope;
mod fidelity;
mod framed;
mod golden;
mod models;
mod roundtrip;
mod streaming;
mod support;
