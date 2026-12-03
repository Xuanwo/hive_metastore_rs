//! Database and table CRUD against a live Hive Metastore.
//!
//! Start an HMS and run:
//!
//! ```bash
//! HIVE_METASTORE_URI=thrift://127.0.0.1:9083 \
//!     cargo run --example basic_crud
//! ```
//!
//! The example creates a process-unique database and drops it with
//! `cascade = true` before returning. Override the database name only when the
//! target server is disposable.

use std::env;

use hive_metastore::Client;
use hive_metastore::model::{Database, FieldSchema, StorageDescriptor, Table};

#[tokio::main]
async fn main() -> Result<(), hive_metastore::Error> {
    let uri =
        env::var("HIVE_METASTORE_URI").unwrap_or_else(|_| "thrift://127.0.0.1:9083".to_owned());
    let client = Client::builder().uri(uri).build()?;

    let database_name = format!("hive_metastore_example_{}", std::process::id());
    let location = format!("file:/tmp/{database_name}");

    // A previous interrupted run can leave the same process id behind only in
    // unusual environments; remove it so the example is repeatable.
    match client.drop_database(&database_name, true, true).await {
        Ok(()) => {}
        Err(error) if error.is_not_found() => {}
        Err(error) => return Err(error),
    }

    let database = Database::builder(database_name.as_str())
        .description("hive_metastore basic_crud example")
        .location_uri(location.as_str())
        .build();
    client.create_database(&database).await?;
    println!("created database {database_name}");

    let storage = StorageDescriptor::builder()
        .columns([
            FieldSchema::new("id", "bigint"),
            FieldSchema::new("event", "string"),
        ])
        .location(format!("{location}/events"))
        .input_format("org.apache.hadoop.mapred.TextInputFormat")
        .output_format("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat")
        .build();
    let table = Table::builder(database_name.as_str(), "events")
        .owner("hive_metastore example")
        .table_type("MANAGED_TABLE")
        .sd(storage)
        .build();
    client.create_table(&table).await?;
    println!("created table events");

    let mut loaded = client.get_table(&database_name, "events").await?;
    println!("loaded table with {} columns", loaded.sd.columns.len());
    loaded
        .parameters
        .insert("example".to_owned(), "basic_crud".to_owned());
    client
        .alter_table(&database_name, "events", &loaded)
        .await?;

    let tables = client.get_all_tables(&database_name).await?;
    assert!(tables.iter().any(|name| name == "events"));

    client.drop_table(&database_name, "events", true).await?;
    client.drop_database(&database_name, true, true).await?;
    println!("removed example database and table");
    Ok(())
}
