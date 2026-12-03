# Migrating from `hive_metastore` 0.3 to 0.4

`0.4` replaces the generated `volo` / `volo-thrift` / `pilota` client with a
native Tokio client. This guide covers the dependency, client, model, RPC, and
error changes. It does not describe every RPC that the generated 0.3 API
exposed; the [coverage](#rpc-coverage) section lists what is implemented today.

## Dependency changes

Remove the generated-runtime dependencies from the HMS integration:

```toml
# 0.3
[dependencies]
hive_metastore = "0.3.0"
volo-thrift = "0.11.2"
```

```toml
# 0.4
[dependencies]
hive_metastore = "0.4.0"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

`volo`, `volo-thrift`, and `pilota` are no longer part of the public API.
Applications may still depend on them for other crates; they are not required
by `hive_metastore`.

The default feature set is empty. `tls`, `serde`, and `tracing` are opt-in:

```toml
hive_metastore = { version = "0.4.0", features = ["tls"] }
```

`serde` adds `Serialize` and `Deserialize` for the public models, including the
lock and transaction models, `Endpoint`, and `Ugi`. It covers modelled fields
only; unknown Thrift fields retained by the typed client are not part of the
serde representation. The one exception is `ColumnStatisticsData`, whose
value *is* a single union branch: a retained unknown branch is part of its
serde representation (see [Column statistics are a single-branch
union](#column-statistics-are-a-single-branch-union)), so an unknown value is
never mistaken for an empty one. For the Thrift-derived models, serde defaults
every absent field, including fields the IDL marks required, whereas the
Thrift decoder rejects a missing required field; `ColumnStatisticsObj` is the
corresponding exception and requires `stats_data` on deserialization.
`Endpoint` requires both `host` and `port` on deserialization, while `Ugi`
requires `user` and defaults an absent `groups` list to empty. `tracing` emits
structured connection, failover, capability-probe, and handshake events without
recording payloads, identities, credentials, or free-form error text.

`0.4` requires Rust 1.85, the same MSRV as `0.3`.

## Client construction

The 0.3 generated client was built from a volo address and codec:

```rust
use hive_metastore::{GetTableRequest, ThriftHiveMetastoreClientBuilder};
use volo_thrift::MaybeException;

let address: std::net::SocketAddr = "127.0.0.1:9083".parse()?;
let client = ThriftHiveMetastoreClientBuilder::new("hms")
    .address(address)
    .build();

let response = client
    .get_table_req(GetTableRequest {
        db_name: "default".into(),
        tbl_name: "users".into(),
        capabilities: None,
    })
    .await?;

match response {
    MaybeException::Ok(result) => {
        let table = result.table;
        let database = table.db_name.unwrap_or_default();
        let name = table.table_name.unwrap_or_default();
        println!("found {database}.{name}");
    }
    MaybeException::Exception(exception) => {
        eprintln!("get_table_req failed: {exception:?}");
    }
}
```

The native client is configured once and is cheap to clone:

```rust
use hive_metastore::Client;

let client = Client::builder()
    .uri("thrift://127.0.0.1:9083")
    .build()?;

let table = client.get_table("default", "users").await?;
println!("found {}.{}", table.db_name, table.table_name);
```

`Client::builder()` owns the endpoint list, connection pool, deadlines, and
retry policy. `uri` accepts one `thrift://host:port` URI or a comma-separated
list. Endpoints are tried in the order supplied; a clone shares the same
endpoints and pool. `max_idle_connections_per_endpoint`, `idle_timeout`,
`max_lifetime`, and `max_connections_per_endpoint` bound idle reuse and
concurrent connection use.

The 0.3 builder took a `SocketAddr`, so configuration often stored a bare
`host:port`. Prefix the scheme while normalizing, keep the configured order,
and do not sort the list. The client removes duplicate endpoints while keeping
the first occurrence, then tries the remaining endpoints in order.

`get_table` uses the `get_table_req` RPC on every supported Hive version, so a
direct `get_table_req` call in 0.3 becomes `get_table` in 0.4. There is no need
to construct a `GetTableRequest` for the common lookup.

`GetTableRequest` is an internal wire type in 0.4 and is not exported.
`get_table` fills the request itself. A 0.3 caller that set request-specific
fields such as `capabilities` has no direct 0.4 entry point; open an issue
describing the request field instead of expecting the internal type in the
public API.

## Models

The 0.4 models follow the Hive 4.0.0 IDL names and use Rust strings and maps
instead of `pilota::FastStr` and `pilota::AHashMap`. The common shape change is
that IDL-required fields are plain values and IDL-optional fields are `Option`.
0.3 wrapped almost every field in `Option`.

| 0.3 | 0.4 |
| --- | --- |
| `Database.name: Option<FastStr>` | `Database.name: String` |
| `Database.location_uri: Option<FastStr>` | `Database.location_uri: Option<String>` |
| `Database.parameters: Option<AHashMap<FastStr, FastStr>>` | `Database.parameters: BTreeMap<String, String>` |
| `Table.table_name: Option<FastStr>` | `Table.table_name: String` |
| `FieldSchema.r#type: Option<FastStr>` | `FieldSchema.field_type: String` |
| `StorageDescriptor.cols` | `StorageDescriptor.columns` |
| `StorageDescriptor.bucket_cols` | `StorageDescriptor.bucket_columns` |
| `StorageDescriptor.sort_cols` | `StorageDescriptor.sort_columns` |
| `StorageDescriptor.location: Option<FastStr>` | `StorageDescriptor.location: Option<String>` |
| `SerDeInfo.name: Option<FastStr>` | `SerDeInfo.name: Option<String>` |
| `StorageDescriptor.stored_as_sub_directories` | `StorageDescriptor.stored_as_subdirectories` |
| `PrincipalType` newtype with `USER`/`ROLE`/`GROUP` constants | `#[non_exhaustive]` enum with the same variants |

Construct models through their builders instead of struct literals:

```rust
use hive_metastore::model::{Database, StorageDescriptor, Table};

let database = Database::builder("analytics")
    .description("analytics data")
    .location_uri("file:/tmp/analytics")
    .parameter("owner", "data-platform")
    .build();

let table = Table::builder("analytics", "events")
    .sd(StorageDescriptor::builder()
        .location("file:/tmp/analytics/events")
        .build())
    .table_type("EXTERNAL_TABLE")
    .build();
```

All public models are `#[non_exhaustive]`, so downstream code cannot use a
struct literal to construct them. Read a model, mutate its public fields, and
write it back:

```rust
let mut database = client.get_database("analytics").await?;
database.parameters.insert("owner".to_owned(), "data-platform".to_owned());
client.alter_database("analytics", &database).await?;
```

### Iterable builder inputs

Builder collection inputs accept iterators, so callers do not need to allocate
a `BTreeMap` or `Vec` only to call a setter:

```rust
use std::collections::HashMap;

use hive_metastore::model::{Database, FieldSchema, StorageDescriptor, Table};

let mut parameters = HashMap::new();
parameters.insert("owner", "data-platform");
parameters.insert("team", "analytics");

let database = Database::builder("analytics")
    .parameters(parameters)
    .build();

let table = Table::builder("analytics", "events")
    .partition_keys([FieldSchema::new("dt", "string")])
    .sd(StorageDescriptor::builder()
        .columns([FieldSchema::new("id", "bigint")])
        .bucket_columns(["id"])
        .build())
    .build();
```

`parameters` on `DatabaseBuilder`, `TableBuilder`,
`StorageDescriptorBuilder`, and `PartitionBuilder` accepts
`IntoIterator<Item = (K, V)>` where both types convert into `String`.
`PartitionsStatsResult::new` accepts the same shape with
`(K, Vec<ColumnStatisticsObj>)` items. Duplicate parameter keys keep the last
value, matching `parameter(...)` and the wire decoder.

Owned string-list inputs accept `IntoIterator<Item = impl Into<String>>`:
`Partition::builder`, `PartitionBuilder::values`,
`StorageDescriptorBuilder::bucket_columns`,
`AlterTableRequestBuilder::processor_capabilities`, `TableStatsRequest::new`,
and both lists of `PartitionsStatsRequest::new`. An empty
`processor_capabilities` iterator sets an empty list; only
`clear_processor_capabilities()` omits the field. `Partition::name` accepts
`IntoIterator<Item = impl AsRef<str>>`.

Model-list inputs accept `IntoIterator<Item = T>` on
`StorageDescriptorBuilder::{columns, sort_columns}`,
`TableBuilder::partition_keys`, `ColumnStatisticsBuilder::stats`,
`TableStatsResult::new`, and `SetPartitionsStatsRequest::from_stats`.

An empty iterator still needs a concrete item type: use
`std::iter::empty::<(&str, &str)>()` for a map,
`std::iter::empty::<&str>()` for a string list, or
`Vec::<FieldSchema>::new()` for a model list. Avoid a bare `.into()` on a
collection whose item type is still ambiguous; pass an explicitly typed
iterator instead. A borrowed model slice yields `&T`, so pass
`columns.iter().cloned()` rather than `&columns`.

Scalar and concrete model setters take the concrete type: `bool`, `i32`,
`i64`, `StorageDescriptor`, `PrincipalPrivilegeSet`, and the model enums. Pass
an `i32` to an `i32` field and an `i64` to an `i64` field; the setter does not
apply an integer conversion.

Fields defined by the pinned IDL but not modelled by this client are retained
as exact wire bytes. An edit therefore does not drop metadata written by a
newer Hive release. Known optional fields distinguish absent from explicitly
encoded default values.

### Database location is optional

`Database.location_uri` uses Thrift's default requiredness and is an
`Option<String>` in 0.4. `None` omits field 3 and lets HMS choose the database
location; `Some(uri)` sends that exact URI. An explicitly empty string stays an
explicitly empty value and is not treated as absence: Hive 3.1.3 rejects it on
`create_database` with `Can not create a Path from an empty string`.

Hive 3.1.3 and 4.0.0 accept an omitted location and return the server-selected
root (the warehouse or catalog location) on read-back. The client never
substitutes a location or rewrites an explicitly supplied URI. A downstream
that needs its own layout can still set `location_uri`; the migrated
`iceberg-catalog-hms` no longer has to synthesize
`<configured object-store URI>/<namespace>.db` when its configuration has no
namespace location.

### Storage location and serializer name are optional

`StorageDescriptor.location` (IDL field 2) and `SerDeInfo.name` (IDL field 1)
use Thrift default requiredness, but a request can omit them. The IDL documents
a default location under the Hive warehouse and database locations for
physical table and partition creation; a virtual view can keep its location
absent because it has no data location of its own. The IDL also documents the
table name as the default serializer name, but HMS may leave the name absent, so
call `SerDeInfo::new(name, lib)` when it must be explicit. Both fields are
`Option<String>` in 0.4. `None` omits the field, `Some(value)` sends that exact
value, and `Some("")` stays an explicitly empty string rather than being read as
absence.

The setters keep their previous meaning: `StorageDescriptorBuilder::location(..)`
and `SerDeInfo::new(name, lib)` set an explicit value. Use
`StorageDescriptorBuilder::clear_location()` or
`SerDeInfo::with_serialization_lib(lib)` to omit the field. `SerDeInfo::default()`
also omits the name instead of emitting `name = ""`, but it still sends an
empty serialization library.

A read/modify/write cycle preserves what the server returned: an absent
location or name stays absent, an explicit value stays explicit, and unrelated
fields stay intact, including fields the client does not model.

### Column statistics are a single-branch union

`ColumnStatisticsData` models the Thrift `union ColumnStatisticsData` and
enforces the union invariant through its API instead of public fields.

- The eight branch fields (`boolean_stats`, `long_stats`, ...) are private.
- The constructors (`boolean`, `long`, `double`, `string`, `binary`,
  `decimal`, `date`, `timestamp`) still create each branch.
- Read accessors (`as_boolean`, `as_long`, ...) return the set branch as
  `Option<&T>`; `view()` returns the borrowed `ColumnStatisticsDataRef` enum
  instead, where `ColumnStatisticsDataRef::Unknown` reports a branch this
  client does not know.
- Write accessors (`set_boolean`, `set_long`, ...) replace the current branch
  and drop any retained unknown wire branch, so a value always holds exactly
  one branch.
- `ColumnStatisticsData` no longer implements `Default`; an empty union is
  unencodable, so there is no default value. `ColumnStatisticsObj` loses
  `Default` with it.

A read-only call that used the 0.3 generated union enum migrates to the typed
accessors:

```rust
// 0.3 (generated ColumnStatisticsData enum)
if let ColumnStatisticsData::LongStats(long) = &stat.stats_data { ... }

// 0.4
if let Some(long) = stat.stats_data.as_long() { ... }
// or, to also see the unknown branch:
match stat.stats_data.view() {
    hive_metastore::model::ColumnStatisticsDataRef::Long(long) => { ... }
    _ => { ... }
}
```

The `serde` representation changed from eight optional keys to exactly one
branch key:

- a known branch serializes as `{"boolean_stats": { ... }}` (the branch
  name), as before;
- an unknown branch retained from the wire serializes as
  `{"unknown": {"id": 99, "type": "struct", "value": [ ... ]}}`, where
  `value` is the exact captured wire payload. Deserialization validates the
  payload as a complete value for the declared wire type using the default
  wire budgets, and rejects an `unknown` entry whose field id and wire type
  would read back as a known branch;
- `{}` and maps with more than one branch key are rejected on deserialization,
  and `ColumnStatisticsObj` requires `stats_data` because no default union
  value exists.

Unknown branches continue to survive a Thrift read/modify/write cycle as
re-emitted exact wire bytes.

## RPC signatures and return values

0.3 methods returned `Result<MaybeException<T, Exception>, volo_thrift::ClientError>`.
Callers matched `MaybeException::Ok` versus `MaybeException::Exception` and
handled declared Thrift exceptions themselves.

0.4 methods return `Result<T, hive_metastore::Error>`:

- A declared HMS exception maps to `ServerError` and is available through
  `Error::server_error()`. Variant names match the IDL exception names, for
  example `ServerError::NoSuchObjectException` and
  `ServerError::AlreadyExistsException`. An exception this client does not model
  is `ServerError::Unknown { name, message }`.
- A version-gated RPC that the connected server does not implement returns an
  `Unsupported` error (`Error::is_unsupported()`).
- Transport, protocol, timeout, and authentication failures are available
  through their typed accessors instead of `volo_thrift::ClientError`.

String and list arguments use `&str`, optional `Vec<String>`, and iterators of
`AsRef<str>` rather than `FastStr` and `Vec<FastStr>`:

```rust
// 0.3
client
    .get_database("analytics".into())
    .await?;

// 0.4
client.get_database("analytics").await?;
```

Methods that create or alter objects take a reference to the typed model:
`create_database(&database)`, `create_table(&table)`,
`alter_database(name, &database)`, and
`alter_table(db_name, table_name, &table)`.

### Dropping a database

0.4 replaces the two adjacent positional booleans of `drop_database` with
`DropDatabaseOptions`. Both flags default to `false`, and each setter changes
only its own flag. Choose one of the following calls; each starts from a
database that still exists. The first two calls require an empty native
database; a Hive 4 `REMOTE` database follows the separate behavior described
below.

Drop an empty native database without requesting file cleanup:

```rust
use hive_metastore::DropDatabaseOptions;

client
    .drop_database("analytics", DropDatabaseOptions::new())
    .await?;
```

Request cleanup of the database data files under HMS rules. `delete_data(true)`
alone still requires an empty native database; it does not remove tables:

```rust
use hive_metastore::DropDatabaseOptions;

client
    .drop_database(
        "analytics",
        DropDatabaseOptions::new().delete_data(true),
    )
    .await?;
```

Drop the database itself along with any remaining objects; this does not
promise that their physical files are deleted:

```rust
use hive_metastore::DropDatabaseOptions;

client
    .drop_database("analytics", DropDatabaseOptions::new().cascade(true))
    .await?;
```

For a native database, `delete_data` and `cascade` are independent.
`delete_data(true)` requests data-file cleanup under HMS rules; it does not
remove tables. `cascade(true)` lets HMS drop the remaining objects together
with the database, without promising physical file deletion. For a native
database without `cascade`, the database must already be empty: Hive rejects
the drop when tables or functions remain, and Hive 4 also checks
procedures and packages.
`delete_data(true)` does not change that requirement. In Hive 4, a `REMOTE`
database takes a separate path: the drop removes its local registration and
bypasses the native contents checks and connector table enumeration and
deletion, so `cascade` does not control that path. `delete_data` still selects
whether HMS attempts its post-commit database directory cleanup: `false` skips
that attempt, while `true` can trigger it after the metadata commit.
`Client::drop_database` and `CatalogClient::drop_database` take the same
options; catalog routing is unchanged. `drop_table` keeps its single
`delete_data` boolean because it has no second flag to confuse it with.

## Catalog routing

0.3 exposed raw IDL model fields such as `Database.catalog_name` and
`Table.cat_name`, and callers used the `@catalog#database` string convention
directly. 0.4 keeps those fields and scopes routing with a handle:

- `get_database`, `create_table`, and other convenience methods omit the
  catalog and use the server's configured default catalog.
- `client.catalog("hive")` returns a `Result<CatalogClient>` whose database,
  table, partition, and column-statistics RPCs always name that catalog. The
  handle owns a clone of the client and shares its pool, so it is cheap to
  clone and `'static`: store it in a struct or move it into `tokio::spawn`.
  Building a handle validates the name, so an empty name, a name containing
  `#`, or a name starting with `@` returns `ConfigError::InvalidCatalogRoute`
  immediately instead of on the first RPC.
- A model read back from a catalog carries `catalog_name` / `cat_name`; the
  convenience methods honor it so a read/modify/write cycle stays in the same
  catalog. A catalog handle rejects a model that names a different catalog
  before sending anything.

```rust
// 0.3: routing was encoded into the database name, and the reply was a
// MaybeException
client
    .get_table("@hive#analytics".into(), "users".into())
    .await?;

// 0.4: a catalog handle names the catalog once and returns the table directly
let table = client.catalog("hive")?.get_table("analytics", "users").await?;
```

Catalog RPCs and explicit routing require Hive 3.1.3 or later. Hive 2.3 returns
`Unsupported` before a database or table request is sent. Do not pass an
already encoded `@catalog#database` string to a catalog handle: the client owns
that encoding and rejects empty or delimiter-containing values.

String-list arguments (`get_table_objects_by_name`, `get_partition`,
`get_partitions_by_names`, `drop_partition`, and their scoped counterparts)
accept any iterator of `AsRef<str>`, so a literal slice needs no `Vec<String>`:

```rust
client
    .catalog("hive")?
    .drop_partition("analytics", "events", [value.as_str()], false)
    .await?;
```

## Authentication and TLS

`0.4` makes the transport and authentication policy explicit:

```rust
use hive_metastore::Client;
use hive_metastore::sasl::{PlainMechanism, SaslConfig};

let client = Client::builder()
    .uri("thrift://hms.example.com:9083")
    // This test-only opt-in sends credentials without TLS. Production
    // clients configure TLS on the transport instead.
    .sasl(SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    ))
    .build()?;
```

`ClientBuilder::sasl` is the single source of the client's SASL mode; there is
no second `AuthMode::Sasl` declaration to set on `TransportConfig`. Direct
users of `Transport` and `SaslTransport` still select the mode explicitly.

`ClientBuilder::build` now rejects every statically invalid combination before
dialing instead of deferring to the first RPC: a transport that selects
`AuthMode::Sasl` without `.sasl(...)` fails with
`ConfigError::SaslHandshakeRequired`, SASL with `TFramedTransport` fails with
`ConfigError::SaslWithFramedTransport`, zero SASL limits fail with
`ConfigError::ZeroMaxFrameSize`, `set_ugi` with SASL fails with
`ConfigError::UgiWithSasl`, and a mechanism that requires TLS without a TLS
transport fails with `ConfigError::SaslRequiresTls`. Invalid TLS roots, an
unusable mTLS certificate/key pair when a crypto provider is already
determined, PLAIN credentials, SASL mechanism names, and statically known
handshake payload sizes that do not fit the configured cap are also rejected
before dialing instead of on the first RPC. `Transport` and `SaslTransport`
apply the same static checks when used directly.

Per-message wire resource budgets are configurable through
`ClientBuilder::wire_limits` and `WireLimits`; the defaults are unchanged. The
direction of each limit is:

| Limit | Encode | Decode | Scope |
| --- | --- | --- | --- |
| `max_message_bytes` | Yes | Yes | One complete message |
| `max_field_bytes` | Yes | Yes | One field span, including complete known composite values and preserved raw values |
| `max_container_len` | Yes | Yes | One list, set, or map, including preserved unknown values written back |
| `max_depth` | Yes | Yes | Struct and container nesting, including preserved unknown values written back |
| `max_allocated_bytes` | No | Yes | Heap materialized while decoding |
| `max_unknown_bytes` | No | Yes | Unknown-field bytes retained while decoding |


`PLAIN` requires a trusted TLS connection by default. Plaintext credentials
are sent only after an explicit
`PlainMechanism::with_allow_plaintext_credentials(true)` opt-in. The `tls`
feature provides `TlsConfig` and `ClientIdentity`; it does not choose a crypto
provider. Pass a provider to `TlsConfig::with_crypto_provider` or install a
rustls process default.

Kerberos/GSSAPI lives in the separate `hive_metastore_kerberos` crate. The core
crate never links a Kerberos library.

Quality-of-protection policy belongs to `SaslConfig`, not to an individual
mechanism. Configure it once after constructing the mechanism:

```rust
use hive_metastore::sasl::{PlainMechanism, Qop, QopPolicy, SaslConfig};

let sasl = SaslConfig::new(
    PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
)
.with_qop_policy(QopPolicy::AtLeast(Qop::Auth));
```

`KerberosMechanism::with_qop_policy` and `KerberosMechanism::qop_policy` are not
part of 0.4. Custom `SaslMechanismFactory` implementations must update existing
`validate_config` and `create_session` overrides to the new signatures:
`validate_config(&self, QopPolicy)` and
`create_session(&self, &SaslSessionContext<'_>)`. `validate_config` has a
default that accepts every configuration, so override it when the mechanism
has statically checkable inputs and keep those checks before dialing. The
context carries the endpoint host and the same configured policy. PLAIN rejects
a policy stronger than `auth` before dialing, and the Kerberos companion
rejects malformed local service-principal and credential configuration when
the client is built.

`set_ugi` is a client-level identity, not a per-call argument:

```rust
let client = Client::builder()
    .uri("thrift://127.0.0.1:9083")
    .ugi("alice", ["analytics"])
    .build()?;
```

A `ugi` is rejected when the client authenticates with SASL.

## Errors, retries, and failover

The 0.4 client adds connection pooling, endpoint failover, and retry safety.
Applications should review any retry loop that wrapped 0.3 calls:

- Connection setup failures happen before a request is written and may fail
  over even for mutating RPCs.
- Read-only RPCs may fail over after any failure before a complete reply.
- Mutating RPCs are never retried after request bytes may have reached the
  server. The failure is returned as an `UncertainOutcome` error; the operation
  may or may not have been executed.

`Error::is_uncertain()` reports the last case. Retryability is intentionally
not encoded as a single flag because it also depends on the RPC semantics and
the remaining request deadline.

`Error` is opaque and owns one boxed payload, so `Result` stays compact. Use
the category predicates (`is_config`, `is_transport`, `is_timeout`, `is_protocol`,
`is_auth`, `is_tls`, `is_server`, `is_unsupported`, `is_uncertain`) and the typed
accessors (`config_error`, `transport_error`, `timeout_error`, `protocol_error`,
`auth_error`, `tls_error`, `server_error`, `unsupported`, `uncertain_outcome`)
instead of matching an enum representation. `is_not_found` and
`is_already_exists` classify the typed server exceptions for common caller
branches. Predicates never inspect message text. A timeout after a mutating
request may have written bytes is an uncertain outcome rather than a plain
timeout, with the timeout as its source; read-only timeouts and mutating
timeouts before the first possible write remain typed timeouts. `Display` and
`source()` still expose the category and the underlying error.

`UncertainOutcome` keeps its cause as the typed `Error` that failed the
attempt. `UncertainOutcome::error()` exposes it directly, so callers can tell
an uncertain write caused by a timeout from one caused by a transport or
protocol failure without walking `source()` and downcasting. `Display` and the
standard error chain still reach the underlying failure.

## Builder conventions

`TransportConfig::builder()` returns a `TransportConfigBuilder`. Code that
names the builder type explicitly uses that name. Endpoint entry points are
split by input shape: `uri` takes one URI or a comma-separated list, `uris`
takes an iterator of strings, and `endpoint` / `endpoints` take already-parsed
`Endpoint` values.

Model and request builders are `Clone`, and their optional fields use one
convention: a setter takes the value and stores it, and a matching
`clear_<field>` method removes it. `AlterTableRequestBuilder` follows the same
rule and takes the value directly, not `impl Into<Option<T>>`:

| Builder method | 0.4 setter | Clear with |
| --- | --- | --- |
| `cat_name` | `cat_name(impl Into<String>)` | `clear_cat_name()` |
| `environment_context` | `environment_context(EnvironmentContext)` | `clear_environment_context()` |
| `processor_capabilities` | `processor_capabilities(impl IntoIterator<Item = impl Into<String>>)` | `clear_processor_capabilities()` |

An empty `processor_capabilities` iterator stores `Some(vec![])` and sends an
empty list. Only `clear_processor_capabilities()` sets the field to `None`.

`ClientBuilder` and `TransportConfigBuilder` follow a different shape: every
setting has a definite default, so there are no `clear_*` methods. Deadline
setters take a `Duration`; the pool eviction setters `idle_timeout` and
`max_lifetime` take an `Option<Duration>`, where `None` disables the eviction;
and `TransportConfigBuilder::tls` takes a `TlsConfig` — there is no
`clear_tls()`, and calling `build` without it yields a plaintext transport.

`ClientBuilder` also accepts the transport fields directly: `.framing(...)`,
`.max_frame_size(...)`, and, with the `tls` feature, `.tls(...)`. They exist so
a client does not have to build and validate a separate `TransportConfig` just
to select `Framed` or enable TLS, as `apache/iceberg-rust` needed to. The
settings apply in call order: `.transport(config)` replaces the framing,
frame-size, and TLS of earlier calls without touching the independent `.sasl`
setting, and a later `.framing(...)`, `.max_frame_size(...)`, or `.tls(...)`
overrides only its own field. All combined validation stays in
`ClientBuilder::build`; `TransportConfigBuilder::auth` remains for direct
`Transport` and `SaslTransport` callers.

## RPC coverage

`0.4` implements the following domains:

- Database: create, get, list, alter, and drop, plus the same RPCs scoped to an
  explicit catalog through `client.catalog(...)`.
- Table: create, get (`get_table_req`), get by name, list, alter, rename through
  `alter_table`, conditional `alter_table_req`, and drop.
- Catalog: create, get, list, alter, and drop.
- Partition: add (single and batch), get, list, name lookup, filtered lookup,
  batch lookup, alter (single and batch), and drop.
- Table and partition column statistics: legacy update/read/delete, plus Hive 4
  engine-scoped requests and write-ID/snapshot request fields.
- Transactions, locks, and transaction heartbeats: `open_txns`, `commit_txn`,
  `abort_txn`, `show_locks`, `lock`, `check_lock`, `unlock`, and `heartbeat`.

The generated 0.3 API exposed every RPC in the IDL. RPCs outside the list above
(for example functions, roles and privileges, indexes, delegation tokens, or
`get_meta_conf`) are not part of the 0.4 typed API. Applications that need them
should stay on `0.3` for now and open an issue describing the missing domain.

## Verified downstream migration

The 0.4 API was exercised by migrating `iceberg-catalog-hms` from the
`apache/iceberg-rust` baseline `1d4c20a03` (migration commit `7e3048fe9`) to a
local checkout of `hive_metastore` commit `49ee325` (`0.4.0`). The baseline
resolved `hive_metastore 0.2.0` with `volo`, `volo-thrift`, and `pilota`; the
migrated tree has none of them.

| Hive | HMS crate suite | Loader HMS suite |
| --- | --- | --- |
| 3.1.3 | 18 unit + 2 integration + 1 doctest | 20 (namespace, register, rename, table) |
| 4.0.0 | 18 unit + 2 integration + 1 doctest | 20 (namespace, register, rename, table) |

Both versions used buffered transport and a RustFS S3 object store. Every run
passed and no HMS test was ignored. The table lifecycle writes and reloads
Iceberg metadata in RustFS and checks its deletion. The baseline suite also
passed on both versions (16 unit + 1 integration + 1 doctest, plus the same 20
loader cases), so the migration did not have to work around a pre-existing
downstream failure.

The later `ef938dc` documentation and lint follow-up replaced the
platform-specific `unsafe` socket probe with `socket2`. The peer-close and TLS
liveness tests pass on that commit; the downstream matrix was not rerun there.

The `update_namespace` regression test reads the `Database` returned by HMS,
changes one parameter through the catalog, and compares the full returned object
with the original plus that one change. This covers the fields HMS returned,
including any unknown-field bytes it sent. The fixture does not inject extra
populated unknown fields, so this is not evidence that new unknown fields were
populated; unknown-field round-trip coverage remains in the HMS unit suite.

Reproducible downstream patch and logs are retained with the #47 release
evidence; no third-party remote was written.

## Migration checklist

- Remove direct `volo`, `volo-thrift`, and `pilota` usage from the HMS
  integration.
- Replace `ThriftHiveMetastoreClientBuilder` with `Client::builder()`.
- Replace `MaybeException` matching with `Result`, then inspect failures through
  the `Error` predicates and typed accessors such as `Error::server_error()`.
- Replace struct literals with `builder()` calls and update renamed fields.
- Replace `FastStr` / `AHashMap` arguments and fields with `&str`, `String`, and
  `BTreeMap`.
- Thrift `binary` fields are `Vec<u8>`; a Thrift `list<byte>` remains `Vec<i8>`.
- Change `get_table_req` lookups to `get_table`. `GetTableRequest` is internal;
  request-specific fields such as `capabilities` have no direct entry point.
- Review retry loops for `Error::is_uncertain()` on mutating RPCs.
- Check that any RPC outside the implemented domains is either unused or still
  served by `0.3`.
