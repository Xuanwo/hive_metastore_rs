# hive_metastore &emsp; [![Build Status]][actions] [![Latest Version]][crates.io]

[Build Status]: https://img.shields.io/github/actions/workflow/status/Xuanwo/hive_metastore_rs/ci.yml
[actions]: https://github.com/Xuanwo/hive_metastore_rs/actions?query=branch%3Amain
[Latest Version]: https://img.shields.io/crates/v/hive_metastore.svg
[crates.io]: https://crates.io/crates/hive_metastore

`hive_metastore` is the hive metastore client for Rust.

## Quick Start

Add the client, its `volo-thrift` runtime types, and a Tokio runtime:

```toml
[dependencies]
hive_metastore = "0.3.0"
volo-thrift = "0.11.2"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

The `get_table_req` call looks up an existing table by database and table name.
The successful response contains the metastore `Table` record:

```rust
use hive_metastore::{GetTableRequest, ThriftHiveMetastoreClientBuilder};
use volo_thrift::MaybeException;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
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

    Ok(())
}
```

## Thrift Runtime

We are using [`volo`](https://github.com/cloudwego/volo) as our thrift runtime.


## Contributing

Check out the [CONTRIBUTING.md](./CONTRIBUTING.md) guide for more details on getting started with contributing to this project.

## Getting help

Submit [issues](https://github.com/Xuanwo/hive_metastore_rs/issues/new/choose) for bug report or asking questions in [discussion](https://github.com/Xuanwo/hive_metastore_rs/discussions/new?category=q-a).

#### License

<sup>
Licensed under <a href="./LICENSE">Apache License, Version 2.0</a>.
</sup>
