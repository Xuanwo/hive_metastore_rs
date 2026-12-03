# Platform support

This page states the supported platforms, Hive versions, Rust versions, and
optional native dependencies for `hive_metastore` 0.4.

## Operating systems

| Platform | Core crate | Kerberos companion |
| --- | --- | --- |
| Linux (x86_64) | Tier 1: build, test, and CI | Tier 1: build, test, and CI with MIT Kerberos |
| Linux (aarch64) | Tier 2: expected to work, not in CI | Tier 2: expected to work, not in CI |
| macOS | Tier 1 for the pure-Rust core | Tier 3: builds, but GSSAPI is not implemented in 0.4 |
| Windows | Tier 1 for the pure-Rust core | Tier 3: builds, but SSPI is not implemented in 0.4 |

Tier 1 means the platform is exercised by the build and unit jobs on the
current stable toolchain and the all-features test matrix. The core has no
C compiler or system library requirement on any tier. The Kerberos companion
links the system GSSAPI library on Linux and returns
`AuthErrorKind::UnsupportedMechanism` when a connection is created on macOS or
Windows; it does not silently fall back to weaker authentication.

The core does not support WASI or targets without Tokio's TCP support. The
Kerberos companion does not support a statically linked MIT Kerberos build in
0.4.

## Hive Metastore versions

The client is tested against Hive 2.3.7, 3.1.3, and 4.0.0 over both the
buffered (`TBufferedTransport`) and framed (`TFramedTransport`) transports.
Other patch releases in those lines are expected to work but are not part of
the CI matrix.

| Capability | Hive 2.3.7 | Hive 3.1.3 | Hive 4.0.0 |
| --- | --- | --- | --- |
| Database, table, and partition CRUD | Yes | Yes | Yes |
| `get_table` via `get_table_req` | Yes | Yes | Yes |
| Catalog CRUD and explicit catalog routing | `Unsupported` | Yes | Yes |
| Conditional table alter | `Unsupported` | `Unsupported` | Yes |
| Column statistics | Legacy read/update | Legacy read/update/delete | Legacy and engine-scoped |
| Transaction lifecycle and locks | Model-compatible; not in the L3 matrix | Yes | Yes |
| SASL and Kerberos | Not in the L3 matrix | `auth`, `auth-int`, `auth-conf` | `auth`, `auth-int`, `auth-conf` |

Hive 2.3 ignores the Hive 4 `show_locks` transaction filter and has no catalog
support. The client returns `Unsupported` for an explicit catalog operation
rather than falling back to the server's default catalog. A request that uses a
Hive 4-only precondition returns `Unsupported` on an older server instead of
silently dropping that precondition.

## Rust version

The workspace MSRV is **Rust 1.85**, set by `rust-version` in the workspace
`Cargo.toml`. The MSRV is checked in CI with the exact 1.85.0 toolchain for
`--no-default-features`, `hive_metastore/tls`, and `--all-features`. The
workspace also compiles on stable, beta, and nightly; nightly is used for
Miri, minimal-versions resolution, fuzzing, and the docs.rs configuration.

An MSRV increase is a user-visible change. It is called out in the changelog
and follows the normal release cadence; it is not raised to pick up an
unrelated dependency update. Dependency minimum versions are checked with
`cargo +nightly update -Z minimal-versions` followed by a stable
`cargo check`, so a dependency bump must remain buildable at its declared
lower bound.

## Optional native dependencies

| Feature or crate | Native requirement |
| --- | --- |
| Core default | None |
| Core `tls` | None; rustls needs a crypto provider selected by the application |
| Core `serde`, `tracing` | None |
| `hive_metastore_kerberos` | `libkrb5-dev` (or the distribution equivalent) and the system GSSAPI library |

The `tls` feature intentionally does not select a crypto provider. The
application chooses one, for example a pure-Rust provider or rustls's default
`aws-lc-rs` provider. rustls deprecated its `ring` provider in 0.23.48 because
*ring* does not support post-quantum key exchange; an application that accepts
that limit can still select it. Selecting a native provider adds its C compiler
and assembly build requirement to the application's dependency graph, not to
the core crate's default graph.

## Feature and target policy

The CI feature matrix is `--no-default-features`, `hive_metastore/tls`, and
`--all-features`. A feature must not change the public model or client API
beyond adding the documented opt-in behavior, and the default build must stay
free of `serde`, `tracing`, crypto providers, C build steps, and Kerberos
libraries. The dependency-graph checks in `.github/workflows/ci.yml` enforce
that boundary.
