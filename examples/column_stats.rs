//! Table-level column statistics: write, read, and delete.
//!
//! ```bash
//! HIVE_METASTORE_URI=thrift://127.0.0.1:9083 \
//!     cargo run --example column_stats
//! ```
//!
//! The example uses the legacy statistics RPCs available on Hive 2.3, 3.1.3,
//! and 4.0.0. It creates a small process-unique database and table, writes one
//! `bigint` column's statistics, reads them back, and removes both objects.

use std::env;

use hive_metastore::Client;
use hive_metastore::model::{
    ColumnStatistics, ColumnStatisticsData, ColumnStatisticsDesc, ColumnStatisticsObj, Database,
    FieldSchema, LongColumnStatsData, StorageDescriptor, Table,
};

#[tokio::main]
async fn main() -> Result<(), hive_metastore::Error> {
    let uri =
        env::var("HIVE_METASTORE_URI").unwrap_or_else(|_| "thrift://127.0.0.1:9083".to_owned());
    let client = Client::builder().uri(uri).build()?;
    let database_name = format!("hive_metastore_stats_{}", std::process::id());
    let location = format!("file:/tmp/{database_name}");

    match client.drop_database(&database_name, true, true).await {
        Ok(()) => {}
        Err(error) if error.is_not_found() => {}
        Err(error) => return Err(error),
    }

    client
        .create_database(
            &Database::builder(database_name.as_str())
                .location_uri(location.as_str())
                .build(),
        )
        .await?;
    let table = Table::builder(database_name.as_str(), "events")
        .table_type("MANAGED_TABLE")
        .sd(StorageDescriptor::builder()
            .columns([FieldSchema::new("id", "bigint")])
            .location(format!("{location}/events"))
            .build())
        .build();
    client.create_table(&table).await?;

    let stats = ColumnStatistics::builder(ColumnStatisticsDesc::table(
        database_name.as_str(),
        "events",
    ))
    .stat(ColumnStatisticsObj::new(
        "id",
        "bigint",
        ColumnStatisticsData::long(LongColumnStatsData::new(0, 128)),
    ))
    .build();
    let updated = client.update_table_column_statistics(&stats).await?;
    println!("statistics update accepted: {updated}");

    let stored = client
        .get_table_column_statistics(&database_name, "events", "id")
        .await?;
    println!(
        "stored {} object(s) for {}",
        stored.stats_obj.len(),
        stored.stats_desc.table_name
    );

    let deleted = client
        .delete_table_column_statistics(&database_name, "events", "id", None)
        .await?;
    println!("statistics delete accepted: {deleted}");

    client.drop_table(&database_name, "events", true).await?;
    client.drop_database(&database_name, true, true).await?;
    Ok(())
}
