# hive_metastore &emsp; [![Build Status]][actions] [![Latest Version]][crates.io]

[Build Status]: https://img.shields.io/github/actions/workflow/status/Xuanwo/hive_metastore_rs/ci.yml
[actions]: https://github.com/Xuanwo/hive_metastore_rs/actions?query=branch%3Amain
[Latest Version]: https://img.shields.io/crates/v/hive_metastore.svg
[crates.io]: https://crates.io/crates/hive_metastore

`hive_metastore` is a pure-Rust, Tokio-native client for the Apache Hive Metastore (HMS). It speaks the HMS Thrift binary protocol directly and does not depend on a Thrift framework, a C compiler, or a system Kerberos library.

## Status

`0.4` is the native-client release. It removes the generated `volo` / `volo-thrift` / `pilota` API used by `0.3`, adds typed Database, Table, Catalog, Partition, column-statistics, transaction, and lock domains, and keeps unknown IDL fields across a read/modify/write cycle.

The previous `0.3.0` release remains available with its generated API, examples, and documentation:

- [crates.io](https://crates.io/crates/hive_metastore/0.3.0)
- [docs.rs](https://docs.rs/hive_metastore/0.3.0)
- [`release/0.3` branch](https://github.com/Xuanwo/hive_metastore_rs/tree/release/0.3)
- [0.3 README](https://github.com/Xuanwo/hive_metastore_rs/blob/release/0.3/README.md)
- [0.3 Quick Start](https://github.com/Xuanwo/hive_metastore_rs/blob/f248cb6916cd3bca8ef6d66cf28d966c124a0802/README.md#quick-start) — the working example was added after the `v0.3.0` tag

The `release/0.3` branch is frozen at `v0.3.0` and receives critical fixes only. See [MIGRATION.md](./MIGRATION.md) for the `0.3` to `0.4` changes.

## Documentation

- [DESIGN.md](./DESIGN.md): codec, unknown-field fidelity, retry safety, catalog routing, and the companion-crate boundary.
- [PLATFORM.md](./PLATFORM.md): supported operating systems, Hive versions, MSRV policy, and optional native dependencies.
- [SECURITY.md](./SECURITY.md): vulnerability reporting and security boundaries.
- [CONTRIBUTING.md](./CONTRIBUTING.md): L1-L4 test workflows, the Hive fixtures, IDL pinning, and documentation checks.
- [CHANGELOG.md](./CHANGELOG.md): release history and the current release notes.
- [RELEASING.md](./RELEASING.md): tag, package, and trusted-publishing flow.

## Usage

```rust,no_run
use hive_metastore::model::{Database, StorageDescriptor, Table};

# async fn example(client: &hive_metastore::Client) -> Result<(), hive_metastore::Error> {
let database = Database::builder("analytics")
    .description("analytics data")
    .location_uri("file:/tmp/analytics")
    .build();
client.create_database(&database).await?;

let table = Table::builder("analytics", "events")
    .sd(StorageDescriptor::builder().location("file:/tmp/analytics/events").build())
    .build();
client.create_table(&table).await?;

let mut table = client.get_table("analytics", "events").await?;
table.parameters.insert("owner".to_owned(), "data-platform".to_owned());
client.alter_table("analytics", "events", &table).await?;
# Ok(())
# }
```

Models follow the Hive 4.0.0 IDL and are `#[non_exhaustive]`. Known optional fields preserve `None` versus `Some(default)`, and fields this client does not model are retained as exact wire bytes across a read/modify/write cycle. `Database::builder` omits the location URI unless `.location_uri(...)` is called, so HMS chooses the database location. A `StorageDescriptor` omits its location unless `.location(...)` is called; physical table and partition creation then uses the IDL default, and a virtual view keeps it absent. `SerDeInfo::with_serialization_lib` omits the serializer name, which HMS may leave absent; use `SerDeInfo::new` to set one. Map and set fields use `std::collections::BTreeMap` and `BTreeSet`; Thrift `binary` fields use `Vec<u8>`, while a Thrift `list<byte>` remains `Vec<i8>`.

## Domains

- **Database and Table** CRUD, listing, lookup, rename through `alter_table`, and conditional alter.
- **Catalog** CRUD and explicit catalog routing.
- **Partition** create, batch create, lookup, list, filtered list, alter, batch alter, and drop.
- **Column statistics** for tables and partitions, including Hive 4 engine-scoped requests and write-ID/snapshot request fields.
- **Transactions, locks, and transaction heartbeats**: open, commit, and abort
  transactions, inspect server locks, and renew transactional work, with the
  recovery contracts documented in the `txn` and `lock` modules.
- **Transports**: Hive `TBufferedTransport`, `TFramedTransport`, and optional TLS/mTLS.
- **Authentication**: no authentication, non-secure `set_ugi`, SASL `PLAIN`, and Kerberos `GSSAPI` through the companion crate.

## Hive versions and catalog routing

Catalog management and explicit catalog routing require Hive 3.1.3 or later. The client probes `get_catalogs` on the exact connection that will serve the request; a failover or reconnect probes again. Hive 2.3 answers `UNKNOWN_METHOD`, so an explicit catalog request fails with an `Unsupported` error before any database or table operation is sent.

An omitted catalog and an explicit `"hive"` are different requests. Default convenience methods such as `get_database` and `create_table` omit the catalog and use the server's configured default, even when that default is not named `hive`. `Client::catalog` returns a handle whose RPCs always name one catalog:

```rust,no_run
# async fn example(client: &hive_metastore::Client) -> Result<(), hive_metastore::Error> {
// Omitted: uses the server's configured default catalog.
client.get_database("analytics").await?;

// Explicit: always targets the catalog named "hive".
let hive = client.catalog("hive")?;
hive.get_database("analytics").await?;
# Ok(())
# }
```

The handle owns a clone of the client and shares its connection pool, so it is
cheap to keep and `'static`: store it in a struct or move it into a spawned
task. Building one validates the name, so an empty name, a name containing `#`,
or a name starting with `@` fails with `ConfigError::InvalidCatalogRoute`
rather than on the first RPC. The handle exposes the database, table, partition,
and column-statistics RPCs, while catalog CRUD stays on `Client`.

Database and Table objects read back from a catalog carry `catalog_name` /
`cat_name`. The default convenience methods honor those fields, so a
read/modify/write cycle stays in its own catalog. A catalog handle rejects an
object whose embedded catalog disagrees with it before any request is sent, and
adds its own catalog to an object that omitted one.

| Request | Omitted catalog | Explicit catalog (`client.catalog(name)?`) |
| --- | --- | --- |
| `create_catalog`, `get_catalog`, `get_catalogs`, `alter_catalog`, `drop_catalog` | N/A | Hive 3.1.3+/4.x native RPCs; Hive 2.3 returns `Unsupported` |
| `create_database` | No `catalogName` | `Database.catalogName` |
| `alter_database` | No `catalogName` | `@catalog#database` and `Database.catalogName` |
| `get_database`, `drop_database`, `get_databases`, `get_all_databases`, `get_all_tables`, `get_table_objects_by_name`, `drop_table` | Plain database name or pattern | `@catalog#database`, `@catalog#pattern`, or `@catalog#` |
| `get_table` | No `catName` | `GetTableRequest.catName` |
| `create_table` | No `catName` | `Table.catName` |
| `alter_table` | No `catName` | `@catalog#database` and `Table.catName` |
| `alter_table_req` | No `catName` | `AlterTableRequest.catName` |
| `get_table_statistics`, `get_partitions_statistics` | No `catName` | The request's `catName` field |
| `update_*_column_statistics`, `update_*_column_statistics_req` | No `catName` | `ColumnStatistics.statsDesc.catName` |
| `add_partition`, `add_partitions` | No `catName` | `Partition.catName` |
| `alter_partition`, `alter_partitions` | No `catName` | `@catalog#database` and `Partition.catName` |
| `get_partition`, `get_partitions`, `get_partition_names`, `get_partitions_by_names`, `get_partitions_by_filter`, `drop_partition` | Plain database name | `@catalog#database` |

The catalog name is encoded as `@<catalog>#<database>` for the legacy
string-addressed RPCs. Because the client owns that encoding, database names and
patterns must be unqualified: a catalog handle rejects empty values, values
starting with `@`, and values ending in `#` or `!` before sending. Those forms
would otherwise be parsed as a different Hive request. Hive 2.3 keeps working
through the omitted-catalog methods.

String-list arguments such as partition values and batch table names accept any
iterator of `AsRef<str>`, so a literal slice needs no `Vec<String>`:

```rust,no_run
# async fn example(client: &hive_metastore::Client) -> Result<(), hive_metastore::Error> {
let partition = client
    .catalog("hive")?
    .get_partition("analytics", "events", ["2026-12-02"])
    .await?;
println!("{}", partition.table_name);
# Ok(())
# }
```

## Authentication and TLS

`ClientBuilder` selects the transport directly: `.framing(...)` picks `TBufferedTransport` or `TFramedTransport`, `.max_frame_size(...)` bounds framed messages, and, with the `tls` feature, `.tls(TlsConfig)` enables TLS/mTLS. `.transport(TransportConfig)` remains for callers that share or reuse a validated transport configuration. Transport settings apply in call order: `.transport(config)` replaces the framing, frame-size, and TLS settings of earlier calls, and a later `.framing(...)`, `.max_frame_size(...)`, or `.tls(...)` overrides only its own field.

```rust,no_run
use hive_metastore::Client;
use hive_metastore::transport::Framing;

# fn example() -> Result<(), hive_metastore::Error> {
let client = Client::builder()
    .uri("thrift://hms.example.com:9083")
    .framing(Framing::Framed)
    .max_frame_size(16 * 1024 * 1024)
    .build()?;
# let _ = client;
# Ok(())
# }
```

SASL mode is selected by `ClientBuilder::sasl`, which is the single source of the client's authentication mode, so callers do not also set `AuthMode::Sasl` on the transport. `AuthMode` remains available to applications that use `Transport` or `SaslTransport` directly. SASL is mutually exclusive with `TFramedTransport`, because the SASL handshake runs on the raw byte stream and post-handshake records carry their own framing.

`ClientBuilder::build` validates every statically known authentication and transport constraint before dialing: framed transport plus SASL, `set_ugi` plus SASL, a SASL transport without `SaslConfig`, zero SASL limits, unparsable TLS roots, an unusable mTLS certificate/key pair when a crypto provider is already determined, PLAIN credentials and quality-of-protection policies stronger than `auth`, SASL mechanism names and statically known handshake sizes that do not fit the handshake cap, and a mechanism that requires TLS without a TLS transport. The same static checks run when `Transport` or `SaslTransport` is used directly. A client with a config error never opens a socket.

SASL `PLAIN` is built into the core crate. It requires a trusted TLS connection unless the caller explicitly opts in to plaintext credentials:

```rust,no_run
use hive_metastore::Client;
use hive_metastore::sasl::{PlainMechanism, SaslConfig};

# fn example() -> Result<(), hive_metastore::Error> {
// PLAIN requires trusted TLS. This opt-in is for a test endpoint without
// TLS; a production client configures TLS on the transport instead.
let client = Client::builder()
    .uri("thrift://hms.example.com:9083")
    .sasl(SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    ))
    .build()?;
# Ok(())
# }
```

`uri` accepts one `thrift://host:port` URI or a comma-separated list, while `uris`, `endpoint`, and `endpoints` append a collection or already-parsed `Endpoint` values. Endpoints are tried in the order supplied; duplicates keep their first position.

Per-message wire budgets can be tuned for very wide tables or large `get_partitions` replies with `WireLimits`:

```rust,no_run
use hive_metastore::{Client, WireLimits};

# fn example() -> Result<(), hive_metastore::Error> {
let client = Client::builder()
    .uri("thrift://127.0.0.1:9083")
    .wire_limits(WireLimits::default().with_max_message_bytes(128 * 1024 * 1024))
    .build()?;
# Ok(())
# }
```

The limits apply to every encoded request and decoded reply, including connection setup:

| Limit | Encode | Decode | Scope |
| --- | --- | --- | --- |
| `max_message_bytes` | Yes | Yes | One complete message |
| `max_field_bytes` | Yes | Yes | One field span, including complete known composite values and preserved raw values |
| `max_container_len` | Yes | Yes | One list, set, or map, including preserved unknown values written back |
| `max_depth` | Yes | Yes | Struct and container nesting, including preserved unknown values written back |
| `max_allocated_bytes` | No | Yes | Heap materialized while decoding |
| `max_unknown_bytes` | No | Yes | Unknown-field bytes retained while decoding |

The defaults bound one message to 64 MiB, one field to 16 MiB, one container to 1,000,000 elements, nesting to 64 levels, decode allocation to 64 MiB, and retained unknown fields to 4 MiB.

The `tls` feature adds rustls-based TLS and mTLS. It deliberately does not enable a crypto provider, so the default dependency graph stays free of C and assembly code. Select a provider with `TlsConfig::with_crypto_provider` or install a rustls process default.

Kerberos/GSSAPI lives in the separate [`hive_metastore_kerberos`](https://crates.io/crates/hive_metastore_kerberos) crate. It depends on `hive_metastore`, never the other way around, so applications that do not need Kerberos do not inherit a native GSSAPI dependency through Cargo feature unification. The core crate and its dependency graph stay free of native Kerberos libraries.

### Optional `serde` and `tracing` features

The default build does not depend on `serde` or `tracing`. The `serde` feature implements `Serialize` and `Deserialize` for the public `model::*`, `lock::*`, and `txn::*` types, `Endpoint`, and `Ugi`. The representation uses Rust field and enum names, not the Thrift wire form, and covers modelled fields only: fields retained as unknown struct wire bytes are skipped, so a serde round trip cannot carry them. `ColumnStatisticsData` is the exception: a retained unknown statistics union branch is represented explicitly under the `unknown` key. Use the typed client when an object must preserve struct fields this release does not model. For the Thrift-derived models, deserialization fills every absent field from the model defaults, including fields the IDL marks required; the Thrift decoder instead rejects a missing required field. `ColumnStatisticsObj` is the exception and requires `stats_data` because no default union value exists. Fill required fields before encoding a partially deserialized model. `Endpoint` requires both `host` and `port`, and `Ugi` requires `user` while an absent `groups` list defaults to empty; both deserialize through their validating constructors.

```toml
hive_metastore = { version = "0.4.0", features = ["serde"] }
```

The `tracing` feature emits structured spans and events for connection dial, reuse and eviction, endpoint failover, `get_catalogs` and `get_database_req` capability probes, SASL/TLS handshake outcomes, dirty connection drops, and `UncertainOutcome`. Neither feature changes the client or model APIs. Tracing never records request payloads, user/group identities, SASL credentials, or free-form or server-supplied error text; failures are reported by stable diagnostic category so a peer cannot echo request bytes into a trace.

```toml
hive_metastore = { version = "0.4.0", features = ["tracing"] }
```

## Hive compatibility and test coverage

The CI matrix runs the behavior suite against pinned Hive 2.3.7, 3.1.3, and 4.0.0 images over both buffered and framed transports, plus a non-`hive` default catalog and a Kerberos L4 stack.

| Area | Hive 2.3.7 | Hive 3.1.3 | Hive 4.0.0 |
| --- | --- | --- | --- |
| Database, Table, Partition CRUD | Yes | Yes | Yes |
| `get_table` via `get_table_req` | Yes | Yes | Yes |
| Catalog CRUD and explicit catalog routing | `Unsupported` | Yes | Yes |
| Conditional alter (`expectedParameter*`) | `Unsupported` | `Unsupported` | Yes |
| Column statistics | Legacy update/read; explicit catalog rejected | Legacy update/read/delete; scoped requests rejected | Legacy and engine-scoped |
| Locks and heartbeats | Not exercised | Yes | Yes |
| SASL and Kerberos L4 | Not exercised | `auth`, `auth-int`, `auth-conf` | `auth`, `auth-int`, `auth-conf` |

Hive 2.3 exercises the non-transactional table-statistics update and read against the default catalog, then verifies that explicit catalog requests are rejected without changing those statistics. Hive 3.1.3 exercises the legacy table and partition statistics paths and rejects engine- and write-ID/snapshot-scoped requests as unsupported. Hive 4.0.0 exercises the legacy paths and the engine-scoped paths, including per-engine isolation. Write-ID/snapshot-scoped request construction and validation are covered by unit tests, not by a successful real-HMS update in this matrix.

## Errors, retries, and failover

`Error` is a compact, opaque error with one typed payload: configuration (`ConfigError`), transport (`TransportError`), timeout (`TimeoutError`), protocol (`ProtocolError`), authentication (`AuthError`), TLS (`TlsError`), a typed HMS server exception (`ServerError`), unsupported behavior (`Unsupported`), or an uncertain write outcome (`UncertainOutcome`). Inspect it with the category predicates and typed accessors such as `Error::server_error()` and `Error::is_uncertain()`. `Error::is_not_found()` and `Error::is_already_exists()` cover the common server-exception branches without inspecting message text. `UncertainOutcome::error()` exposes the typed cause of an uncertain write, so callers can distinguish a timeout from a transport failure without downcasting the error chain.

A declared HMS exception keeps its IDL variant name, for example `ServerError::NoSuchObjectException`, and is available through `Error::server_error()`.

The client retries only when it can do so safely:

- Connection setup failures happen before a business request is written and may fail over even for mutating RPCs.
- Read-only RPCs may fail over after any failure before a complete reply.
- Mutating RPCs are never retried once request bytes may have reached the server. Such a failure is returned as an `UncertainOutcome` error; `Error::is_uncertain()` reports it.

`connect_timeout`, `attempt_timeout`, and `request_timeout` bound one connection attempt, one request attempt, and the whole logical call across failover attempts.

The idle pool is bounded and validated before reuse. `idle_timeout` and `max_lifetime` discard pooled connections by age, and a connection found closed by the peer is dropped before the next request is encoded, so a mutating RPC is never written into a stale socket. `max_connections_per_endpoint` bounds concurrent requests and connection setup per endpoint; idle pooled connections do not hold a slot.

## Workspace

- `hive_metastore` — the core client. It stays pure Rust with no C or system Kerberos dependencies.
- `hive_metastore_kerberos` — companion crate for Kerberos/GSSAPI authentication. 0.4 supports Linux with the system MIT GSSAPI library; see the [companion crate documentation](https://docs.rs/hive_metastore_kerberos) for the credential and service-principal matrix.

The MSRV is Rust 1.85. See [PLATFORM.md](./PLATFORM.md) for the OS, Hive
version, and dependency support tiers.

## Examples

The repository includes runnable examples that read their endpoint and
credentials from environment variables:

- `examples/basic_crud.rs` creates, reads, alters, and removes a database and table.
- `examples/tls_mtls.rs` configures rustls TLS and optional mTLS (`--features tls`).
- `examples/sasl_plain.rs` shows the explicit PLAIN plaintext decision and the TLS path.
- `examples/locks_and_txns.rs` opens a transaction, takes a lock, heartbeats it, and commits.
- `examples/column_stats.rs` writes, reads, and deletes table-level column statistics.
- `hive_metastore_kerberos/examples/kerberos.rs` connects with a keytab or ambient credential cache.

For example:

```bash
HIVE_METASTORE_URI=thrift://127.0.0.1:9083 cargo run --example basic_crud
```

## Contributing

Check out the [CONTRIBUTING.md](./CONTRIBUTING.md) guide for more details on getting started with contributing to this project.

## Getting help

Submit [issues](https://github.com/Xuanwo/hive_metastore_rs/issues/new/choose) for bug report or asking questions in [discussion](https://github.com/Xuanwo/hive_metastore_rs/discussions/new?category=q-a).

#### License

<sup>
Licensed under <a href="./LICENSE">Apache License, Version 2.0</a>.
</sup>
