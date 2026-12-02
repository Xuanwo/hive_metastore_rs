# hive_metastore &emsp; [![Build Status]][actions] [![Latest Version]][crates.io]

[Build Status]: https://img.shields.io/github/actions/workflow/status/Xuanwo/hive_metastore_rs/ci.yml
[actions]: https://github.com/Xuanwo/hive_metastore_rs/actions?query=branch%3Amain
[Latest Version]: https://img.shields.io/crates/v/hive_metastore.svg
[crates.io]: https://crates.io/crates/hive_metastore

`hive_metastore` is a pure-Rust, Tokio-native client for the Apache Hive Metastore (HMS).

## Status

The repository is being rewritten for `0.4`: the client will speak the HMS Thrift protocol directly instead of relying on an external Thrift framework, so the default build stays pure Rust with no C or system Kerberos dependencies.

`main` exposes the first typed HMS domain: Database and Table CRUD with
field-preserving public models, plus an L3 behavior suite against pinned Hive
3.1.3 and 4.0.0 images. The latest published release is `0.3.0`; its API,
examples, and documentation remain available:

- [crates.io](https://crates.io/crates/hive_metastore/0.3.0)
- [docs.rs](https://docs.rs/hive_metastore/0.3.0)
- [`release/0.3` branch](https://github.com/Xuanwo/hive_metastore_rs/tree/release/0.3)
- [0.3 README](https://github.com/Xuanwo/hive_metastore_rs/blob/release/0.3/README.md)
- [0.3 Quick Start](https://github.com/Xuanwo/hive_metastore_rs/blob/f248cb6916cd3bca8ef6d66cf28d966c124a0802/README.md#quick-start) — the working example was added after the `v0.3.0` tag

The `release/0.3` branch is frozen at `v0.3.0` and receives critical fixes only.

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

Models follow the Hive 4.0.0 IDL and are `#[non_exhaustive]`. Known optional
fields preserve `None` versus `Some(default)`, and fields this client does not
model are retained as exact wire bytes across a read/modify/write cycle.

## Workspace

- `hive_metastore` — the core client. It stays pure Rust with no C or system Kerberos dependencies.
- `hive_metastore_kerberos` — companion crate for Kerberos/GSSAPI authentication. It depends on `hive_metastore`, never the other way around. 0.4 supports Linux with the system MIT GSSAPI library; see the [crate README](./hive_metastore_kerberos/README.md) for the credential and service-principal matrix. The core crate and its dependency graph stay free of native Kerberos libraries.

## Contributing

Check out the [CONTRIBUTING.md](./CONTRIBUTING.md) guide for more details on getting started with contributing to this project.

## Getting help

Submit [issues](https://github.com/Xuanwo/hive_metastore_rs/issues/new/choose) for bug report or asking questions in [discussion](https://github.com/Xuanwo/hive_metastore_rs/discussions/new?category=q-a).

#### License

<sup>
Licensed under <a href="./LICENSE">Apache License, Version 2.0</a>.
</sup>
