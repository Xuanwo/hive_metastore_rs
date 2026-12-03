# Changelog

All notable changes to this workspace are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
semantic versioning with the pre-1.0 compatibility rules described in
[RELEASING.md](./RELEASING.md).

## [Unreleased]

## [0.4.0] - 2026-12-03

`0.4.0` is the native-client release. It replaces the generated `volo`,
`volo-thrift`, and `pilota` API with a typed client, maintains the `0.3`
release on `release/0.3` for critical fixes, and moves Kerberos/GSSAPI into the
optional `hive_metastore_kerberos` companion crate.

### Added

- Typed Database, Table, Catalog, Partition, column-statistics, transaction
  lifecycle, and lock domains with builders and in-place mutable models.
- A pure-Rust HMS Thrift binary codec with explicit field ids, unknown-field
  retention, unknown enum values, and configurable message, field, container,
  depth, allocation, and unknown-byte budgets.
- A compact opaque `Error` with category predicates and typed accessors for
  configuration, transport, timeout, protocol, authentication, TLS, server,
  unsupported, and uncertain-outcome failures, plus `is_not_found` and
  `is_already_exists` helpers for the common server exceptions.
- A Tokio-native client execution core with endpoint failover, per-attempt and
  per-call deadlines, an identity-isolated idle connection pool, idle and
  lifetime eviction, and a concurrent-connection bound per endpoint.
- Buffered (`TBufferedTransport`), framed (`TFramedTransport`), and optional
  TLS/mTLS transports built on rustls.
- Client-side Hadoop SASL (TSASL) with built-in `PLAIN`, optional record
  protection, handshake and record caps, and an extension point for custom
  mechanisms.
- The `hive_metastore_kerberos` companion crate implementing SASL `GSSAPI`
  on Linux with the system MIT Kerberos library.
- `serde` and `tracing` opt-in features. The `serde` representation covers
  modelled fields; retained unknown struct wire bytes stay outside it.
  `ColumnStatisticsData` is the exception: a retained unknown union branch is
  represented under the `unknown` key. `ColumnStatisticsObj` requires
  `stats_data` on deserialization because the union has no default.
- Hive 2.3.7, 3.1.3, and 4.0.0 behavior suites over buffered and framed
  transports, a non-`hive` default catalog row, and a Kerberos L4 suite.
- Wire fuzzing, property tests, and divan benchmarks.
- Long-form [DESIGN.md](./DESIGN.md), [PLATFORM.md](./PLATFORM.md), and
  [SECURITY.md](./SECURITY.md) documentation, runnable examples, and
  docs.rs feature badges.
- Compiler-enforced `forbid(unsafe_code)` and `deny(missing_docs)` in the core
  crate.
- `ClientBuilder::framing`, `ClientBuilder::max_frame_size`, and (with the
  `tls` feature) `ClientBuilder::tls` set the transport fields directly, so a
  client no longer needs a separate fallible `TransportConfig` build just to
  select framed transport or enable TLS. `.transport(config)` still replaces
  the whole transport, and later shortcut calls override only their own field;
  all combined validation stays in `ClientBuilder::build`.
- `UncertainOutcome::error()` returns the typed `Error` cause of an uncertain
  write outcome.

### Changed

- The public API is typed and `#[non_exhaustive]`; the 0.3 generated API is not
  available on `main`.
- Models use `std::collections::{BTreeMap, BTreeSet}` and Thrift `binary`
  fields use `Vec<u8>`; `serde` follows the modelled Rust representation rather
  than the Thrift wire form.
- `Database.location_uri` is `Option<String>`. `None` omits the field so HMS
  chooses the database location, while `Some(uri)` preserves an explicit value,
  including an explicitly empty string.
- `ColumnStatisticsData` encapsulates its union branches: the eight branch
  fields are private, and the single-branch invariant is enforced through
  constructors, `as_*` read accessors, the borrowed `ColumnStatisticsDataRef`
  view, and `set_*` write accessors that replace the current branch. Its
  `serde` representation is a single branch key; an unknown wire branch
  serializes as `{"unknown": {"id", "type", "value"}}`, empty or
  multi-branch maps are rejected, and an `unknown` entry is validated as a
  complete payload for its declared wire type before it is accepted.
- Catalog routing is explicit: `Client` addresses the server's default
  catalog, while `Client::catalog(name)` scopes database, table, partition,
  and statistics RPCs to one catalog. An omitted catalog and an explicit
  `"hive"` are distinct requests.
- `Client::catalog` returns `Result<CatalogClient>`. The handle owns a clone of
  the client instead of borrowing it, so it is `'static` and can be stored in a
  struct or moved into `tokio::spawn`. An empty catalog name, a name containing
  `#`, or a name starting with `@` fails with
  `ConfigError::InvalidCatalogRoute` when the handle is built instead of on the
  first RPC.
- `Client::drop_database` and `CatalogClient::drop_database` take
  `DropDatabaseOptions` with independent `delete_data` and `cascade` flags
  instead of two positional booleans. Both flags default to `false`; for a
  native database, `delete_data` requests data-file cleanup under HMS rules and
  `cascade` drops the remaining objects with the database. A Hive 4 `REMOTE`
  database drop removes its local registration without native contents checks
  or connector table deletion; `cascade` does not control that path,
  while `delete_data` selects whether HMS attempts post-commit directory
  cleanup. `drop_table` keeps its single `delete_data` argument.
- Read-only RPCs may fail over; mutating RPCs are never retried after request
  bytes may have reached the server and return `UncertainOutcome` instead.
- The idle-pool checkout probe performs a direct non-blocking socket check, so
  a peer FIN is detected before a mutating request is encoded even when the
  Tokio readiness cache lags.
- TLS enables rustls without selecting a crypto provider; the application
  chooses a provider or installs a rustls process default.
- The `hive_metastore` archive omits repository tests, fixtures, IDL, fuzz
  targets, and benchmarks; it carries the crate sources, examples, and
  documentation.
- `UncertainOutcome` stores its cause as the typed `Error` instead of a
  type-erased `Box<dyn StdError>`; `UncertainOutcome::new` now accepts
  anything convertible into `Error`. The standard error chain still reaches
  the underlying failure, and the top-level predicates stay mutually
  exclusive with `is_uncertain()`.
- Model builders and statistics constructors accept iterators for collection
  fields. `parameters` takes `(K, V)` pairs from any `IntoIterator`, string
  lists take `IntoIterator<Item = impl Into<String>>`, and model lists take
  `IntoIterator<Item = T>`. Callers can pass a `HashMap`, `BTreeMap`, literal
  array, or iterator chain without converting to `BTreeMap` or `Vec` first.
  Duplicate parameter keys keep the last value in iteration order, and an
  empty `processor_capabilities` iterator stores an empty list while only the
  clear method omits the field. `Partition::name` also accepts an iterator of
  `AsRef<str>` keys.
- Scalar and concrete model setters take `bool`, `i32`, `i64`, models, and
  enums directly instead of redundant `impl Into<T>` bounds.
- SASL quality of protection is configured only on `SaslConfig`.
  `KerberosMechanism::with_qop_policy` and `KerberosMechanism::qop_policy` were
  removed; call `SaslConfig::with_qop_policy` after constructing the
  mechanism. Custom `SaslMechanismFactory` implementations receive the
  configured `QopPolicy` in `validate_config` and a `SaslSessionContext` with
  the endpoint host and the same policy in `create_session`.
- `SaslConfig::with_max_blocking_tasks` clamps its value to
  `1..=tokio::sync::Semaphore::MAX_PERMITS`.
- `StorageDescriptor.location` is `Option<String>`. `None` omits the field, so
  physical table and partition creation can use the IDL default location and a
  virtual view can keep it absent, while `Some(uri)` preserves an explicit
  value, including an explicitly empty string. The builder keeps `.location(..)`
  and adds `.clear_location()`.
- `SerDeInfo.name` is `Option<String>`. `None` omits the field, and HMS may
  leave the name absent; `SerDeInfo::new(..)` sets an explicit name, and
  `SerDeInfo::with_serialization_lib(..)` omits it.

### Removed

- The `volo`, `volo-thrift`, and `pilota` dependency chain from the core.
- The generated request/response API from `main`; the frozen `0.3` API remains
  available on `release/0.3`.
- `Default` from `ColumnStatisticsData` and `ColumnStatisticsObj`: an empty
  column-statistics union is unencodable, so there is no default value, and
  `ColumnStatisticsObj` deserialization requires `stats_data`.

### Fixed

- A pooled connection that the peer closed while idle is discarded before the
  next request, instead of surfacing as `UncertainOutcome` on a mutating RPC.
- A duplicate endpoint keeps its first position, and invalid endpoints,
  deadlines, and TLS roots fail during client build instead of after a
  connection. The statically invalid transport and SASL combinations — SASL
  with framed transport, a missing handshake configuration, a `ugi` with SASL,
  a zero maximum frame size, and a mechanism that requires TLS without it —
  fail there as well. Invalid lock components, partition batches, and
  statistics preconditions are rejected when the RPC is invoked, before any
  connection is opened.
- An empty void result remains success. A void reply that retained only
  unknown fields is reported as `UnrecognizedResult`, and a mutating RPC that
  receives it after sending reports `UncertainOutcome` instead of silently
  succeeding.
- PLAIN rejects a quality-of-protection policy stronger than `auth` during
  client build or before dialing, instead of sending credentials and failing
  after the handshake.
- Kerberos validates its service-principal template (including rejecting a
  realm with an unescaped separator or a trailing escape), receive buffer,
  credential paths, and keytab initiator principal locally during client build.
  Static validation, endpoint expansion, and default-realm selection now use
  one escape-aware parsed representation, so an escaped `@` in a component does
  not suppress default-realm lookup. Raw default-realm data is encoded as
  principal text before target construction, so literal separators survive
  import unchanged.

### Security

- The core crate has no `unsafe` code, C build step, crypto provider, or native
  Kerberos dependency. The companion crate keeps its `unsafe` FFI in a Linux
  GSSAPI module.
- PLAIN credentials require TLS unless the caller explicitly opts in to
  plaintext credentials.
- Tracing never records request payloads, identities, credentials, SASL
  tokens, TLS key material, or server-supplied error text.

## [0.3.0] - 2026-12-02

The final generated-API release. It upgraded the Volo and Pilota runtime and
regenerated the bindings:

- `volo` 0.11.1, `volo-thrift` 0.11.2, and `pilota` 0.12.3.
- Generated enums gained `try_from_i32`.
- Existing `^0.2` dependents were unaffected unless they explicitly opted in
  to `0.3.0`.

The `0.3` line is frozen on `release/0.3` for critical fixes only.

## [0.2.0] - 2025-04-15

The previous generated-API release line. See the `v0.2.0` tag for the full
generated API.

## [0.1.0] - 2024-06-12

The first published generated-API release.

[0.4.0]: https://github.com/Xuanwo/hive_metastore_rs/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/Xuanwo/hive_metastore_rs/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Xuanwo/hive_metastore_rs/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Xuanwo/hive_metastore_rs/releases/tag/v0.1.0
