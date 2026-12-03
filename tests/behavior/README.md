# L3 behavior suite

These tests run against a real Hive Metastore image. They are skipped when
`HMS_TEST_URI` is absent; CI sets `HMS_TEST_REQUIRE=1` so a missing endpoint is
a failure instead of a silent skip.

## Runner

```bash
HMS_TEST_HIVE_VERSION=2.3.7 HMS_TEST_SCOPE=core tests/behavior/run.sh
HMS_TEST_HIVE_VERSION=2.3.7 HMS_TEST_TRANSPORT=framed HMS_TEST_SCOPE=core tests/behavior/run.sh
HMS_TEST_HIVE_VERSION=3.1.3 HMS_TEST_TRANSPORT=buffered tests/behavior/run.sh
HMS_TEST_HIVE_VERSION=4.0.0 HMS_TEST_TRANSPORT=framed tests/behavior/run.sh
HMS_TEST_HIVE_VERSION=4.0.0 HMS_TEST_SCOPE=default_catalog \
  HMS_TEST_DEFAULT_CATALOG=spark tests/behavior/run.sh
```

The runner starts the pinned HMS image with Derby, waits for a real Thrift
readiness probe, compiles the Java cross-client helper against the container's
pinned jars, and runs `cargo test --workspace --tests`. `HMS_TEST_SCOPE=core`
runs the `behavior` target plus `behavior_partition` and `behavior_statistics`
when present; the 2.3 core-path CI jobs use it.
`HMS_TEST_SCOPE=default_catalog` starts Hive with
`metastore.catalog.default` set to `HMS_TEST_DEFAULT_CATALOG` and runs the
`behavior_default_catalog` target. The runner removes the container on exit.

Pinned images:

- `godatadriven/hive-metastore@sha256:e7ca1a60d7912ab53a8d9d8288f6d9b63a5821e2b9255037d3fc036d8931f8c1`
  (Hive 2.3.7; there is no official Apache Hive 2.3 image)
- `apache/hive:3.1.3`
- `apache/hive:4.0.0`

## Environment

| Variable | Meaning |
| --- | --- |
| `HMS_TEST_URI` | Host HMS endpoint, for example `thrift://127.0.0.1:19083`. |
| `HMS_TEST_HIVE_VERSION` | Server version; selects the Hive 2.3, 3.1.3+, and 4 capabilities. |
| `HMS_TEST_TRANSPORT` | `buffered` (default) or `framed`; must match the server configuration. |
| `HMS_TEST_SCOPE` | `full` (default), `core`, or `default_catalog`. |
| `HMS_TEST_DEFAULT_CATALOG` | Non-`hive` server default catalog for the `default_catalog` scope. |
| `HMS_TEST_CAPABILITIES` | Comma-separated capabilities the run declares. A declared capability the server cannot exercise fails immediately. |
| `HMS_TEST_REQUIRE` | Fail instead of skipping when a required endpoint or scenario input is absent. |
| `HMS_TEST_LOCK_TIMEOUT_SECS` | Server transaction/lock timeout. Required by the lock renewal/expiry scenario in a required run. |
| `HMS_TEST_JAVA_CONTAINER` | Container running the Java helper. |
| `HMS_TEST_JAVA_URI` | HMS URI as seen from inside that container. |
| `HMS_TEST_JAVA_CLASSES` | Class directory copied into the container. |

`run.sh` sets `hive.txn.timeout`/`metastore.txn.timeout` to
`HMS_TEST_LOCK_TIMEOUT_SECS` (default 12) and runs the timeout reaper every 3
seconds, so lock heartbeat expiry is observable in bounded time. It also adds
the version-specific `AcidHouseKeeperService` to `metastore.task.threads.always`
for Hive 4.0.0, where the standalone image does not start the remote task list
by default. On every Hive version it points
`hive.metastore.warehouse.dir` at `/tmp/hms-behavior-warehouse`, so a
database created without an explicit location lands on a writable
server-selected root. All full-scope matrix rows export the same short timeout.
Lock scenarios live in `tests/behavior/lock.rs` and the `tests/behavior_lock.rs`
target and use the same harness:

```rust
#[path = "behavior/harness.rs"]
mod harness;
#[path = "behavior/lock.rs"]
mod lock;
```

## Coverage

- Database create/get/list/alter/drop and `NoSuchObjectException` /
  `AlreadyExistsException` behavior. On Hive 3.1.3 and 4.0.0, a database
  created without `location_uri` reads back the server-selected location, and
  an explicit URI is preserved across create, read, and alter.
- Table create/get/list/get-by-name/alter/drop/rename, with `get_table`
  backed by `get_table_req`; dropping a missing table maps
  `NoSuchObjectException`.
- Iceberg-shaped table rename on Hive 3.1.3 and 4.0.0: create an
  `EXTERNAL_TABLE` with `table_type=ICEBERG` and `metadata_location`, fetch it
  through `get_table_req`, change the embedded database/table identity, alter
  it into another database, and verify the old name returns
  `NoSuchObjectException` while the new name preserves the metadata location
  and marker.
- Partition create (single and batch), get/list/name lookup, filtered lookup,
  get-by-name batch lookup, alter (single and batch), and drop. The
  get-mutate-alter case verifies storage-descriptor columns, bucket count,
  SerDe parameters, and partition parameters survive a real round trip. A
  non-default catalog is exercised on 3.1.3+ through `@catalog#database`; on
  Hive 2.3 the same request must return an `Unsupported` error instead of
  touching the default catalog.
- Hive 4 conditional `alter_table_req` with matching and mismatched
  `expectedParameterKey`/`Value`; Hive 3.1 must return an `Unsupported` error
  rather than dropping the condition.
- Java writes a populated Database and Table, Rust reads and mutates a
  parameter, and Java reads back and verifies every persisted field, including
  an absent column comment and absent view texts.
- Catalog CRUD and two catalogs with identically named databases and tables,
  read, listed, altered, and dropped without cross-catalog leakage on Hive
  3.1.3 and 4.0.0.
- Hive 2.3 rejects every explicit non-default catalog operation with
  an `Unsupported` error and leaves the default catalog unchanged.
- On Hive with a non-`hive` configured default, omitted-catalog and explicit
  `"hive"` Database/Table operations, lists, pattern matching, and
  read/modify/write stay in their respective catalogs.
- Two-client lock contention, repeated standalone unlock, and heartbeat
  renewal/expiry with the waiter acquiring after the holder expires.
- Transaction lifecycle on Hive 2.3.7, 3.1.3, and 4.0.0: `open_txns` ->
  transactional `lock` -> `heartbeat` -> `show_locks` -> `commit_txn`, and
  `open_txns` -> transactional `lock` -> `abort_txn`, including released locks,
  typed `NoSuchTxnException`/`TxnAbortedException` failures, and the
  version-specific replay result of an empty commit.
- `show_locks` filters two transactions holding different database locks:
  database filtering selects the right lock on every version, Hive 4 filters by
  transaction, older versions ignore the unknown transaction field, and
  `is_extended` does not change the extended response rows.
- Buffered and framed transports, each against a matching server.
