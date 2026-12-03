//! Table-level column statistics: write, read, and delete.
//!
//! ```bash
//! HIVE_METASTORE_URI=thrift://127.0.0.1:9083 \
//!     cargo run --example column_stats
//! ```
//!
//! The example uses the legacy statistics RPCs available on Hive 2.3, 3.1.3,
//! and 4.0.0. It creates a database and table with names unique to this
//! process and execution time, then removes only the objects it successfully
//! created. It never pre-drops a database. If creation is ambiguous, it leaves
//! the object for inspection rather than guessing and deleting it.

use std::env;
use std::time::{SystemTime, UNIX_EPOCH};

use hive_metastore::Client;
use hive_metastore::DropDatabaseOptions;
use hive_metastore::model::{
    ColumnStatistics, ColumnStatisticsData, ColumnStatisticsDesc, ColumnStatisticsObj, Database,
    FieldSchema, LongColumnStatsData, StorageDescriptor, Table,
};

#[tokio::main]
async fn main() -> Result<(), hive_metastore::Error> {
    let uri =
        env::var("HIVE_METASTORE_URI").unwrap_or_else(|_| "thrift://127.0.0.1:9083".to_owned());
    let client = Client::builder().uri(uri).build()?;
    let database_name = unique_name("hive_metastore_stats");
    let location = format!("file:/tmp/{database_name}");

    let database = Database::builder(database_name.as_str())
        .location_uri(location.as_str())
        .build();
    if let Err(error) = client.create_database(&database).await {
        report_create_failure("database", &database_name, &error);
        return Err(error);
    }
    println!("created database {database_name}");

    let table = Table::builder(database_name.as_str(), "events")
        .table_type("MANAGED_TABLE")
        .sd(StorageDescriptor::builder()
            .columns([FieldSchema::new("id", "bigint")])
            .location(format!("{location}/events"))
            .build())
        .build();
    if let Err(error) = client.create_table(&table).await {
        cleanup_after_failure(&client, &database_name, false).await;
        report_create_failure("table", "events", &error);
        return Err(error);
    }
    println!("created table events");

    let outcome = exercise(&client, &database_name).await;
    let cleanup = cleanup_created(&client, &database_name, true).await;
    match outcome {
        Err(error) => {
            if let Err(cleanup_error) = cleanup {
                eprintln!(
                    "could not remove objects created by this example in database \
                     `{database_name}`: {cleanup_error}"
                );
                eprintln!(
                    "inspect that database before retrying; cleanup is not retried automatically"
                );
            }
            Err(error)
        }
        Ok(()) => {
            cleanup?;
            println!("removed example database and table");
            Ok(())
        }
    }
}

async fn exercise(client: &Client, database_name: &str) -> Result<(), hive_metastore::Error> {
    let stats = ColumnStatistics::builder(ColumnStatisticsDesc::table(database_name, "events"))
        .stat(ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(LongColumnStatsData::new(0, 128)),
        ))
        .build();
    let updated = client.update_table_column_statistics(&stats).await?;
    println!("statistics update accepted: {updated}");

    let stored = client
        .get_table_column_statistics(database_name, "events", "id")
        .await?;
    println!(
        "stored {} object(s) for {}",
        stored.stats_obj.len(),
        stored.stats_desc.table_name
    );

    let deleted = client
        .delete_table_column_statistics(database_name, "events", "id", None)
        .await?;
    println!("statistics delete accepted: {deleted}");
    Ok(())
}

/// Removes only objects this execution confirmed it created.
///
/// `table_created` is false when table creation failed or never ran. In that
/// case the native database is dropped without `cascade`, so an unconfirmed
/// table or another actor's object is never deleted. The drop requests
/// data-file cleanup under HMS rules.
async fn cleanup_created(
    client: &Client,
    database_name: &str,
    table_created: bool,
) -> Result<(), hive_metastore::Error> {
    if table_created {
        client.drop_table(database_name, "events", true).await?;
    }
    client
        .drop_database(database_name, DropDatabaseOptions::new().delete_data(true))
        .await
}

async fn cleanup_after_failure(client: &Client, database_name: &str, table_created: bool) {
    if let Err(error) = cleanup_created(client, database_name, table_created).await {
        eprintln!(
            "could not remove objects created by this example in database `{database_name}`: \
             {error}"
        );
        eprintln!("inspect that database before retrying; cleanup is not retried automatically");
    }
}

fn report_create_failure(kind: &str, name: &str, error: &hive_metastore::Error) {
    if error.is_already_exists() {
        eprintln!(
            "refusing to use the existing {kind} `{name}`; this example does not drop \
             pre-existing objects"
        );
    } else if error.is_uncertain() {
        eprintln!(
            "{kind} `{name}` creation has an uncertain outcome; it was not cleaned up because \
             the server may have created it; inspect it before retrying"
        );
    } else {
        eprintln!("{kind} `{name}` creation failed: {error}");
    }
}

fn unique_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{prefix}_{}_{nanos}", std::process::id())
}
