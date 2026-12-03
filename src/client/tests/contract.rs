//! Compile-time contracts for the public handles and their RPC futures.
//!
//! These cases have no runtime behaviour beyond building a client: if a handle
//! stops being `Send + Sync`, or an RPC starts returning a `!Send` future, this
//! target fails to compile instead of failing at a downstream `tokio::spawn`.
//! No RPC is awaited, so no connection is opened.

use std::future::Future;

use crate::client::rpc::catalog::{CatalogRoute, validate_catalog_name};
use crate::client::{CatalogClient, Client, ClientBuilder, DropDatabaseOptions};
use crate::error::{ConfigError, Error};
use crate::model::{
    AlterTableRequest, ColumnStatistics, ColumnStatisticsDesc, Database, Partition,
    PartitionsStatsRequest, Table, TableStatsRequest,
};
use crate::wire::{AllocationBudget, ThriftValue, WireConfig, WireReader};

use super::builder;

fn assert_send_sync<T: Send + Sync>() {}

fn assert_send_future<F: Future + Send>(_: F) {}

fn client() -> Client {
    builder(&["thrift://127.0.0.1:19083"])
        .build()
        .expect("client")
}

#[test]
fn handles_and_errors_are_send_and_sync() {
    assert_send_sync::<Client>();
    assert_send_sync::<ClientBuilder>();
    assert_send_sync::<CatalogClient>();
    assert_send_sync::<Error>();
}

#[test]
fn models_are_send_and_sync() {
    assert_send_sync::<Database>();
    assert_send_sync::<Table>();
    assert_send_sync::<Partition>();
    assert_send_sync::<AlterTableRequest>();
    assert_send_sync::<ColumnStatistics>();
    assert_send_sync::<TableStatsRequest>();
    assert_send_sync::<PartitionsStatsRequest>();
}

#[test]
fn routes_are_send_and_sync() {
    assert_send_sync::<CatalogRoute<'static>>();
}

#[test]
fn default_catalog_rpc_futures_are_send() {
    let client = client();
    let database = Database::builder("analytics").build();
    let table = Table::builder("analytics", "events").build();
    let partition = Partition::builder("analytics", "events", vec!["us".to_owned()]).build();
    let alter = AlterTableRequest::builder("analytics", "events", table.clone()).build();
    let stats =
        ColumnStatistics::builder(ColumnStatisticsDesc::table("analytics", "events")).build();
    let table_stats = TableStatsRequest::new("analytics", "events", vec!["id".to_owned()]);

    assert_send_future(client.get_database("analytics"));
    assert_send_future(client.create_database(&database));
    assert_send_future(client.drop_database("analytics", DropDatabaseOptions::default()));
    assert_send_future(client.get_table("analytics", "events"));
    assert_send_future(client.get_table_objects_by_name("analytics", ["events"]));
    assert_send_future(client.create_table(&table));
    assert_send_future(client.alter_table_req(&alter));
    assert_send_future(client.get_partition("analytics", "events", ["us"]));
    assert_send_future(client.get_partitions_by_names("analytics", "events", ["region=us"]));
    assert_send_future(client.add_partition(&partition));
    assert_send_future(client.get_partition_names("analytics", "events", -1));
    assert_send_future(client.get_table_statistics(&table_stats));
    assert_send_future(client.update_table_column_statistics(&stats));
    assert_send_future(client.delete_table_column_statistics("analytics", "events", "id", None));
}

#[test]
fn catalog_rpc_futures_are_send() {
    let client = client();
    let spark = client.catalog("spark").expect("catalog");
    let database = Database::builder("analytics").build();
    let table = Table::builder("analytics", "events").build();
    let partition = Partition::builder("analytics", "events", vec!["us".to_owned()]).build();
    let alter = AlterTableRequest::builder("analytics", "events", table.clone()).build();
    let stats =
        ColumnStatistics::builder(ColumnStatisticsDesc::table("analytics", "events")).build();
    let table_stats = TableStatsRequest::new("analytics", "events", vec!["id".to_owned()]);

    assert_send_future(spark.get_all_databases());
    assert_send_future(spark.create_database(&database));
    assert_send_future(spark.get_database("analytics"));
    assert_send_future(
        spark.drop_database("analytics", DropDatabaseOptions::default().cascade(true)),
    );
    assert_send_future(spark.get_all_tables("analytics"));
    assert_send_future(spark.get_table("analytics", "events"));
    assert_send_future(spark.get_table_objects_by_name("analytics", ["events"]));
    assert_send_future(spark.create_table(&table));
    assert_send_future(spark.alter_table("analytics", "events", &table));
    assert_send_future(spark.alter_table_req(&alter));
    assert_send_future(spark.add_partitions(std::slice::from_ref(&partition)));
    assert_send_future(spark.get_partition("analytics", "events", ["us"]));
    assert_send_future(spark.get_partitions_by_filter("analytics", "events", "region = 'us'", -1));
    assert_send_future(
        spark.get_partitions_statistics(&PartitionsStatsRequest::new(
            "analytics",
            "events",
            vec!["id".to_owned()],
            vec!["region=us".to_owned()],
        )),
    );
    assert_send_future(spark.drop_partition("analytics", "events", ["us"], false));
    assert_send_future(spark.drop_table("analytics", "events", false));
    assert_send_future(spark.get_table_statistics(&table_stats));
    assert_send_future(spark.update_table_column_statistics(&stats));
    assert_send_future(spark.delete_table_column_statistics("analytics", "events", "id", None));
}

#[test]
fn boxed_decode_futures_are_send() {
    let config = WireConfig::default();
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input: &[u8] = &[];
    let mut reader = WireReader::new(&mut input, config, &budget);

    assert_send_future(<Box<String> as ThriftValue>::decode(&mut reader));
}

#[test]
fn catalog_names_are_validated_at_handle_construction() {
    let client = client();
    for name in ["", "spark#analytics", "@spark"] {
        let error = client
            .catalog(name)
            .expect_err("an unrouteable catalog name must not build a handle");
        assert!(error.is_config());
        assert!(matches!(
            error.config_error(),
            Some(ConfigError::InvalidCatalogRoute { .. })
        ));
    }
    // The shared route validation stays in place for catalog fields embedded in
    // models and for the Hive 2.3 capability probe.
    let error = validate_catalog_name("spark#analytics").expect_err("a name cannot carry '#'");
    assert!(error.is_config());
    assert_eq!(client.catalog("spark").expect("catalog").catalog(), "spark");
}

#[tokio::test]
async fn catalog_handle_is_static_and_can_be_spawned() {
    // The handle is built from a client that does not outlive this scope.
    let spark = {
        let client = client();
        client.catalog("spark").expect("catalog")
    };
    assert_eq!(spark.catalog(), "spark");
    assert_eq!(spark.client().endpoints().len(), 1);

    // Moving the handle into a spawned task needs `'static`. The task only
    // reads the handle, so it opens no connection.
    let catalog = tokio::spawn(async move { spark.catalog().to_owned() })
        .await
        .expect("spawned task");
    assert_eq!(catalog, "spark");
}
