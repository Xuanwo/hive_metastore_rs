# Design

`hive_metastore` is a pure-Rust, Tokio-native client for the Apache Hive
Metastore (HMS). It speaks the HMS Thrift binary protocol directly and keeps
the wire, model, transport, authentication, and retry decisions in separate
layers. This document records the contracts that are not obvious from a single
module.

## Boundaries

The workspace has two crates with a one-way dependency:

| Crate | Responsibility | Native dependencies |
| --- | --- | --- |
| `hive_metastore` | Wire codec, models, client, transports, SASL `PLAIN` | None |
| `hive_metastore_kerberos` | SASL `GSSAPI` through the system Kerberos library | `libkrb5` on Linux |

The core never depends on the companion, and a Cargo feature cannot pull the
companion into a core build. Applications that do not need Kerberos therefore
never inherit a native GSSAPI library through feature unification. The
companion implements the same `SaslMechanismFactory` and `SaslSession` traits
that a user-defined mechanism would use; it has no privileged hook into the
client.

The default core feature set is empty. `tls`, `serde`, and `tracing` are
opt-in. The `tls` feature enables rustls but deliberately selects no crypto
provider, so the default and TLS-enabled dependency graphs stay free of C and
assembly code. The application supplies a provider or installs a rustls
process default.

## Layering

```text
public models and RPC methods
        |
client execution core: endpoints, failover, deadlines, pool, retry policy
        |
transport: buffered or framed, optional TLS
        |
SASL: TSASL handshake and optional record protection
        |
Thrift binary codec: explicit field ids, unknown-field retention, budgets
        |
Tokio TcpStream
```

The client owns one connection for the duration of one request. A connection
is marked dirty before the first byte that may carry a business request and is
returned to the pool only after the complete matching reply is consumed. A
dropped future, timeout, or I/O or protocol failure discards the connection
instead of pooling a possibly desynchronized stream.

Catalog routing is a separate axis. `Client` sends the request exactly as the
caller built it and therefore addresses the server's configured default
catalog, or the catalog embedded in the object. `Client::catalog(name)?` scopes
database, table, partition, and statistics RPCs to one explicit catalog. The
handle owns a clone of the client, so it is `'static`, and it validates the
name when it is built. The legacy string-addressed RPCs encode that scope as
`@catalog#database`; the typed RPCs use their own catalog field. An omitted
catalog and an explicit `"hive"` catalog are different requests.

## Wire codec and unknown-field fidelity

The codec implements the subset of Thrift `TBinaryProtocol` that HMS uses:
structs, unions, enums, lists, sets, maps, strings, binary values, and the
primitive integer and floating-point types. Field ids are always written
explicitly; field names never appear on the wire. The encoder requires known
fields in ascending id order so it can interleave retained unknown fields
without ambiguity.

The model types follow the pinned Hive 4.0.0 IDL and are `#[non_exhaustive]`.
The codec aims to preserve what the server sent even when this release does
not model a field:

- A field with a known id and matching wire type is decoded into the model.
- A field with a known id but a different wire type is retained as an exact
  unknown value instead of being coerced.
- Unknown ids are retained as exact value bytes.
- Matching duplicate known fields are last-wins. Unknown duplicates keep the
  last value.
- An unknown enum value stays visible as `Unknown(i32)`.
- A union with no known branch retains one raw branch and re-emits it; a union
  with more than one known branch is an encode error.
- On encode, a set known field wins over retained bytes at that id. An unset
  optional known field re-emits the retained value at that id.

This makes a read/modify/write cycle safe for fields added by a newer Hive.
The public `serde` representation is deliberately different: it covers the
modelled fields only, uses Rust names, and cannot carry retained unknown
struct bytes. `ColumnStatisticsData` is the exception: its retained unknown
union branch is represented explicitly under the `unknown` key. Deserializing
a Thrift-derived model fills absent fields from the model defaults, including
fields that the Thrift decoder requires, except `ColumnStatisticsObj::stats_data`,
which is required because the union has no default value. Encode a partially
deserialized model only after filling those required fields.

Every message is decoded under `WireLimits`: total message bytes, one field,
one container length, nesting depth, decode allocation, and retained unknown
bytes. The encoder applies the same message, field, and container budgets to
outgoing requests and rechecks preserved unknown values written back. A zero
limit is not replaced with a default, so the first message that needs the
resource fails with a protocol resource-limit error.

Framed replies are read through `Transport::next_frame`. Direct `AsyncBufRead`
access concatenates frames and is not a valid reply boundary. The buffered
transport has no message boundaries and is read directly.

## Retry safety and deadlines

Retryability depends on RPC semantics, failure stage, and the remaining
deadline, not on an error message:

- Connection setup failures happen before a business request is written and
  may fail over even for a mutating RPC.
- A read-only RPC may fail over after any failure before a complete reply.
- A mutating RPC never retries once request bytes may have reached the server.
  Such a failure is returned as `UncertainOutcome`. `Error::is_uncertain()`
  says what happened; it is not a retry decision on its own.

A declared HMS exception is a complete reply, not an uncertain outcome. The
RPC layers map declared exceptions to typed `ServerError` values and keep
message text out of the classification.

Before an idle connection is handed to a new request, the client checks the
socket without waiting for a readiness event. A peer FIN can already be in the
kernel while the Tokio reactor has not delivered readiness; a readiness-based
probe would then report `Pending` for a closed socket. The checkout probe
performs a direct non-blocking `peek` for plain TCP and bounded encrypted-byte
inspection for TLS. It never consumes application bytes, and a dirty or
partially consumed transport is discarded. `idle_timeout` and `max_lifetime`
retire pooled connections by age on the same clock used for deadlines.

`connect_timeout` bounds one TCP/TLS/authentication setup. `attempt_timeout`
bounds one attempt's write and reply. `request_timeout` bounds the whole
logical call across failover attempts. A read-only retry may use another
endpoint only while the overall deadline remains.

## Transaction and lock recovery

The `txn` and `lock` modules document version-specific recovery constraints:
retained replication mappings and their removal on commit, transaction-store
versus request-level listener callbacks, the `COMPLETED_TXN_COMPONENTS` lookup
after Hive 4 cleanup, replication marker ordering, and the fact that
`NoSuchTxnException` after a replay can mean committed, aborted, expired, or
cleaned up. The client never invents a reconciliation step that the server
cannot support. See the module documentation rather than reconstructing the
rules from the RPC signatures.

## Compatible IDL and version policy

The wire definitions are pinned to the Hive 4.0.0 IDL under `thrift_idl/`.
Hive 3.1.3 and 2.3 models are the same models with newer optional fields left
unset; absent optional fields are not encoded. A request that requires a
capability the connected server does not implement returns `Unsupported`
instead of silently dropping a precondition. The tested version matrix and
platform tiers are in [PLATFORM.md](https://github.com/Xuanwo/hive_metastore_rs/blob/main/PLATFORM.md).

## Testing architecture

The test levels are:

- **L1**: unit tests and doctests. No external process.
- **L2**: protocol, codec, property, fuzz, benchmark, Miri, and in-process fake
  server tests.
- **L3**: the behavior suite against pinned Hive 2.3.7, 3.1.3, and 4.0.0
  servers.
- **L4**: the Kerberos/GSSAPI end-to-end suite against a disposable MIT KDC and
  SASL-enabled HMS.

The L3 harness declares the capabilities each server row is expected to
support; a declared capability that cannot be exercised fails instead of
skipping. The L4 suite covers `auth`, `auth-int`, `auth-conf`, minimum-QOP
rejection, and invalid credentials. See [CONTRIBUTING.md](https://github.com/Xuanwo/hive_metastore_rs/blob/main/CONTRIBUTING.md)
for the commands.
