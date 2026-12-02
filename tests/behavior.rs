//! L3 behavior tests against a real Hive Metastore.
//!
//! Run through `tests/behavior/run.sh` or set the `HMS_TEST_*` variables
//! described in `tests/behavior/harness.rs`.

#[path = "behavior/harness.rs"]
mod harness;

#[path = "behavior/database_table.rs"]
mod database_table;

#[path = "behavior/catalog.rs"]
mod catalog;
