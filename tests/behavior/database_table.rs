//! Database and Table behavior against a real Hive Metastore.

use std::time::{SystemTime, UNIX_EPOCH};

use hive_metastore::error::ServerError;
use hive_metastore::model::{
    AlterTableRequest, Database, FieldSchema, Order, SerDeInfo, StorageDescriptor, Table,
};
use hive_metastore::{Client, DropDatabaseOptions, Error};

use crate::harness::{Config, TestDatabase, java, unique_name};

fn now() -> i32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_secs() as i32
}

/// Builds a table with the fields and parameters Iceberg writes through its
/// HMS catalog conversion.
fn iceberg_table(db_name: &str, table_name: &str, metadata_location: &str) -> Table {
    let location = format!("file:/tmp/hive_metastore_rs/{db_name}/{table_name}");
    Table::builder(db_name, table_name)
        .owner("hmrs-iceberg")
        .create_time(now())
        .last_access_time(0)
        .sd(StorageDescriptor::builder()
            .columns(vec![
                FieldSchema::new("id", "bigint"),
                FieldSchema::new("data", "string"),
            ])
            .location(location)
            .input_format("org.apache.hadoop.mapred.FileInputFormat")
            .output_format("org.apache.hadoop.mapred.FileOutputFormat")
            .serde_info(SerDeInfo::new(
                "hmrs-iceberg-serde",
                "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
            ))
            .build())
        .parameter("EXTERNAL", "TRUE")
        .parameter("table_type", "ICEBERG")
        .parameter("metadata_location", metadata_location)
        .table_type("EXTERNAL_TABLE")
        .build()
}

fn simple_table(db_name: &str, table_name: &str) -> Table {
    let location = format!("file:/tmp/hive_metastore_rs/{db_name}/{table_name}");
    Table::builder(db_name, table_name)
        .owner("hmrs-behavior")
        .create_time(now())
        .last_access_time(0)
        .retention(1234)
        .sd(StorageDescriptor::builder()
            .columns(vec![
                FieldSchema::new("id", "bigint"),
                FieldSchema::new("data", "string"),
            ])
            .location(location)
            .input_format("org.apache.hadoop.mapred.TextInputFormat")
            .output_format("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat")
            .num_buckets(4)
            .serde_info(SerDeInfo::new(
                "hmrs-serde",
                "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
            ))
            .bucket_columns(vec!["id".to_owned()])
            .sort_columns(vec![Order::new("id", 1)])
            .parameter("hmrs.sd", "true")
            .build())
        .partition_keys(vec![FieldSchema::new("dt", "string")])
        .parameter("hmrs.table", "true")
        .parameter("EXTERNAL", "TRUE")
        .table_type("EXTERNAL_TABLE")
        .build()
}

fn assert_no_such_object(error: &Error) {
    assert!(
        matches!(
            error.server_error(),
            Some(ServerError::NoSuchObjectException { .. })
        ),
        "expected NoSuchObjectException, got {error}"
    );
}

fn assert_already_exists(error: &Error) {
    assert!(
        matches!(
            error.server_error(),
            Some(ServerError::AlreadyExistsException { .. })
        ),
        "expected AlreadyExistsException, got {error}"
    );
}

async fn read_parameter(client: &Client, db: &str, table: &str, key: &str) -> String {
    client
        .get_table(db, table)
        .await
        .expect("get table")
        .parameters
        .get(key)
        .cloned()
        .unwrap_or_default()
}

#[tokio::test]
async fn database_crud_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("database_crud") {
        return;
    }

    let database = TestDatabase::create(&config, "db")
        .await
        .expect("create database");
    let client = database.client().clone();
    let name = database.name().to_owned();

    assert!(
        client
            .get_all_databases()
            .await
            .expect("list databases")
            .contains(&name),
        "created database must be listed"
    );

    let read = client.get_database(&name).await.expect("get database");
    assert_eq!(read.name, name);
    assert_eq!(
        read.description.as_deref(),
        Some("created by hive_metastore L3 behavior tests")
    );
    assert_eq!(
        read.parameters.get("hmrs.behavior"),
        Some(&"true".to_owned())
    );

    let mut mutated = read;
    mutated
        .parameters
        .insert("hmrs.mutated".to_owned(), "yes".to_owned());
    client
        .alter_database(&name, &mutated)
        .await
        .expect("alter database");
    let altered = client
        .get_database(&name)
        .await
        .expect("get altered database");
    assert_eq!(
        altered.parameters.get("hmrs.mutated"),
        Some(&"yes".to_owned())
    );

    let duplicate = Database::builder(name.clone())
        .description("duplicate")
        .location_uri(format!("file:/tmp/hive_metastore_rs/{name}"))
        .build();
    assert_already_exists(
        &client
            .create_database(&duplicate)
            .await
            .expect_err("duplicate database"),
    );

    database.cleanup().await.expect("drop database");
    assert_no_such_object(
        &client
            .get_database(&name)
            .await
            .expect_err("dropped database must be gone"),
    );
}

/// Hive 3.1.3 and 4.0.0 choose a database location when field 3 is omitted.
/// An explicit URI is preserved across create, read, and alter.
#[tokio::test]
async fn database_location_uri_is_optional_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.supports_catalogs() {
        return;
    }
    if !config.require_capability("database_crud") {
        return;
    }

    let client = config.client();

    let default_name = unique_name("db_location_default");
    let default_database = Database::builder(default_name.clone())
        .description("location omitted")
        .parameter("hmrs.location", "omitted")
        .build();
    assert_eq!(default_database.location_uri, None);
    client
        .create_database(&default_database)
        .await
        .expect("create database without a location");
    let read = client
        .get_database(&default_name)
        .await
        .expect("read database without a location");
    let selected_location = read
        .location_uri
        .clone()
        .expect("HMS must select a location when field 3 is omitted");
    assert!(!selected_location.is_empty());

    let mut mutated = read;
    mutated
        .parameters
        .insert("hmrs.mutated".to_owned(), "yes".to_owned());
    client
        .alter_database(&default_name, &mutated)
        .await
        .expect("alter database without a location");
    let altered = client
        .get_database(&default_name)
        .await
        .expect("read altered database without a location");
    assert_eq!(
        altered.location_uri.as_deref(),
        Some(selected_location.as_str())
    );
    assert_eq!(
        altered.parameters.get("hmrs.mutated"),
        Some(&"yes".to_owned())
    );
    client
        .drop_database(&default_name, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop database without a location");

    let explicit_name = unique_name("db_location_explicit");
    let explicit_location = format!("file:/tmp/hive_metastore_rs/{explicit_name}");
    let explicit_database = Database::builder(explicit_name.clone())
        .description("location explicit")
        .location_uri(explicit_location.clone())
        .build();
    client
        .create_database(&explicit_database)
        .await
        .expect("create database with an explicit location");
    let read = client
        .get_database(&explicit_name)
        .await
        .expect("read database with an explicit location");
    assert_eq!(
        read.location_uri.as_deref(),
        Some(explicit_location.as_str())
    );

    let mut mutated = read;
    mutated
        .parameters
        .insert("hmrs.mutated".to_owned(), "yes".to_owned());
    client
        .alter_database(&explicit_name, &mutated)
        .await
        .expect("alter database with an explicit location");
    let altered = client
        .get_database(&explicit_name)
        .await
        .expect("read altered database with an explicit location");
    assert_eq!(
        altered.location_uri.as_deref(),
        Some(explicit_location.as_str())
    );
    assert_eq!(
        altered.parameters.get("hmrs.mutated"),
        Some(&"yes".to_owned())
    );
    client
        .drop_database(&explicit_name, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop database with an explicit location");
}

async fn table_crud_workflow(config: Config) {
    let database = TestDatabase::create(&config, "table")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    let table_name = "events";
    let table = simple_table(&db, table_name);

    client.create_table(&table).await.expect("create table");
    assert!(
        client
            .get_all_tables(&db)
            .await
            .expect("list tables")
            .contains(&table_name.to_owned()),
        "created table must be listed"
    );

    let read = client.get_table(&db, table_name).await.expect("get table");
    assert_eq!(read.table_name, table_name);
    assert_eq!(read.db_name, db);
    assert_eq!(read.owner, "hmrs-behavior");
    assert_eq!(read.retention, 1234);
    assert_eq!(read.table_type, "EXTERNAL_TABLE");
    assert_eq!(read.sd.columns.len(), 2);
    assert_eq!(read.sd.serde_info.name.as_deref(), Some("hmrs-serde"));
    assert_eq!(read.parameters.get("hmrs.table"), Some(&"true".to_owned()));

    if config.require_capability("get_table_objects_by_name") {
        let tables = client
            .get_table_objects_by_name(&db, &[table_name.to_owned()])
            .await
            .expect("get tables by name");
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].table_name, table_name);
    }

    let mut mutated = read;
    mutated
        .parameters
        .insert("hmrs.mutated".to_owned(), "yes".to_owned());
    client
        .alter_table(&db, table_name, &mutated)
        .await
        .expect("alter table");
    assert_eq!(
        read_parameter(&client, &db, table_name, "hmrs.mutated").await,
        "yes"
    );

    assert_already_exists(
        &client
            .create_table(&table)
            .await
            .expect_err("duplicate table"),
    );

    client
        .drop_table(&db, table_name, false)
        .await
        .expect("drop table");
    assert_no_such_object(
        &client
            .get_table(&db, table_name)
            .await
            .expect_err("dropped table must be gone"),
    );
    assert_no_such_object(
        &client
            .drop_table(&db, table_name, false)
            .await
            .expect_err("dropping a missing table must map NoSuchObjectException"),
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn table_crud_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("table_crud") || !config.require_capability("get_table_req") {
        return;
    }
    table_crud_workflow(config).await;
}

/// Runs the full CRUD workflow from a spawned task on an ordinary multi-thread
/// Tokio runtime. This is the execution context that exposed the debug-build
/// stack footprint; it deliberately uses the default worker stack.
#[test]
fn table_crud_on_default_worker_stack() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("table_crud") || !config.require_capability("get_table_req") {
        return;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("default Tokio runtime");
    runtime.block_on(async move {
        tokio::spawn(async move {
            eprintln!(
                "running full table CRUD on default worker {:?}",
                std::thread::current().name()
            );
            table_crud_workflow(config).await;
        })
        .await
        .expect("full table CRUD task must not abort");
    });
}

#[tokio::test]
async fn table_rename_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("table_crud") {
        return;
    }

    let database = TestDatabase::create(&config, "rename")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    let old_name = "before";
    let new_name = "after";
    let mut table = simple_table(&db, old_name);
    client.create_table(&table).await.expect("create table");

    table.table_name = new_name.to_owned();
    client
        .alter_table(&db, old_name, &table)
        .await
        .expect("rename table");

    let renamed = client
        .get_table(&db, new_name)
        .await
        .expect("new name resolves");
    assert_eq!(renamed.table_name, new_name);
    assert_no_such_object(
        &client
            .get_table(&db, old_name)
            .await
            .expect_err("old name must no longer resolve"),
    );
    let table_names = client.get_all_tables(&db).await.expect("list tables");
    assert!(table_names.contains(&new_name.to_owned()));
    assert!(!table_names.contains(&old_name.to_owned()));

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn iceberg_table_rename_preserves_metadata_location() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.hive_major < 3 {
        return;
    }
    if !config.require_capability("table_crud") {
        return;
    }

    let source = TestDatabase::create(&config, "iceberg_src")
        .await
        .expect("create source database");
    let destination = TestDatabase::create(&config, "iceberg_dst")
        .await
        .expect("create destination database");
    let client = source.client().clone();
    let source_db = source.name().to_owned();
    let destination_db = destination.name().to_owned();
    let source_table = "events";
    let destination_table = "renamed_events";
    let metadata_location = format!(
        "file:/tmp/hive_metastore_rs/{source_db}/{source_table}/metadata/00000.metadata.json"
    );

    client
        .create_table(&iceberg_table(&source_db, source_table, &metadata_location))
        .await
        .expect("create Iceberg-shaped table");

    let mut fetched = client
        .get_table(&source_db, source_table)
        .await
        .expect("fetch table through get_table_req");
    assert_eq!(fetched.table_type, "EXTERNAL_TABLE");
    assert_eq!(
        fetched.parameters.get("table_type"),
        Some(&"ICEBERG".to_owned())
    );
    assert_eq!(
        fetched.parameters.get("metadata_location"),
        Some(&metadata_location)
    );

    // Iceberg's rename_table fetches the table, changes only the embedded
    // database and table identity, and calls alter_table with the old
    // identity arguments.
    fetched.db_name = destination_db.clone();
    fetched.table_name = destination_table.to_owned();
    client
        .alter_table(&source_db, source_table, &fetched)
        .await
        .expect("rename table into another database");

    assert_no_such_object(
        &client
            .get_table(&source_db, source_table)
            .await
            .expect_err("the old identity must be gone after a rename"),
    );
    let renamed = client
        .get_table(&destination_db, destination_table)
        .await
        .expect("fetch the renamed table");
    assert_eq!(renamed.db_name, destination_db);
    assert_eq!(renamed.table_name, destination_table);
    assert_eq!(renamed.table_type, "EXTERNAL_TABLE");
    assert_eq!(renamed.parameters.get("EXTERNAL"), Some(&"TRUE".to_owned()));
    assert_eq!(
        renamed.parameters.get("table_type"),
        Some(&"ICEBERG".to_owned())
    );
    assert_eq!(
        renamed.parameters.get("metadata_location"),
        Some(&metadata_location),
        "an Iceberg rename must keep the original metadata_location"
    );

    let source_tables = client
        .get_all_tables(&source_db)
        .await
        .expect("list source tables");
    assert!(!source_tables.contains(&source_table.to_owned()));
    let destination_tables = client
        .get_all_tables(&destination_db)
        .await
        .expect("list destination tables");
    assert!(destination_tables.contains(&destination_table.to_owned()));

    destination
        .cleanup()
        .await
        .expect("drop destination database");
    source.cleanup().await.expect("drop source database");
}

#[tokio::test]
async fn conditional_alter_matches_hive_capability() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("table_crud") {
        return;
    }

    let database = TestDatabase::create(&config, "cond")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    let table_name = "events";
    let mut table = simple_table(&db, table_name);
    table
        .parameters
        .insert("condition_key".to_owned(), "old".to_owned());
    client.create_table(&table).await.expect("create table");

    let mut read = client.get_table(&db, table_name).await.expect("get table");
    read.parameters
        .insert("condition_key".to_owned(), "new".to_owned());
    let request = AlterTableRequest::builder(&db, table_name, read)
        .expected_parameter("condition_key", "old")
        .build();

    if config.hive_major < 4 {
        let error = client
            .alter_table_req(&request)
            .await
            .expect_err("Hive 3 must reject alter_table_req");
        assert!(
            error.is_unsupported(),
            "a conditional alter must not downgrade to alter_table: {error}"
        );
    } else {
        if !config.require_capability("conditional_alter") {
            return;
        }
        client
            .alter_table_req(&request)
            .await
            .expect("conditional alter with matching value");
        assert_eq!(
            read_parameter(&client, &db, table_name, "condition_key").await,
            "new"
        );

        let mut conflicting = client.get_table(&db, table_name).await.expect("get table");
        conflicting
            .parameters
            .insert("condition_key".to_owned(), "third".to_owned());
        let conflict = AlterTableRequest::builder(&db, table_name, conflicting)
            .expected_parameter("condition_key", "wrong")
            .build();
        let error = client
            .alter_table_req(&conflict)
            .await
            .expect_err("mismatched condition must fail");
        assert!(
            error.is_server(),
            "expected a server error for a mismatched condition, got {error}"
        );
        assert_eq!(
            read_parameter(&client, &db, table_name, "condition_key").await,
            "new",
            "a rejected conditional alter must not change the table"
        );
    }

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn java_writes_rust_mutates_java_verifies() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.has_capability("java_cross_client") {
        return;
    }

    let db = unique_name("java_db");
    let table = unique_name("java_table");
    if let Err(error) = java::write(&config, &db, &table).await {
        panic!("Java failed to write the fixture: {error}");
    }

    let client = config.client();
    let database = client.get_database(&db).await.expect("Rust reads database");
    assert_eq!(
        database.description.as_deref(),
        Some("java database description")
    );
    assert_eq!(database.owner_name.as_deref(), Some("java-owner"));
    assert_eq!(
        database.parameters.get("java.db.param"),
        Some(&"db-value".to_owned())
    );

    let mut database = database;
    database
        .parameters
        .insert("rust.db.param".to_owned(), "mutated".to_owned());
    client
        .alter_database(&db, &database)
        .await
        .expect("Rust alters database");

    let mut table = client
        .get_table(&db, &table)
        .await
        .expect("Rust reads table");
    assert_eq!(table.owner, "java-owner");
    assert_eq!(table.retention, 1234);
    assert_eq!(table.table_type, "EXTERNAL_TABLE");
    assert_eq!(table.sd.columns.len(), 3);
    assert_eq!(table.sd.columns[0].comment.as_deref(), Some("id comment"));
    assert_eq!(table.sd.columns[2].comment, None);
    assert_eq!(table.sd.serde_info.name.as_deref(), Some("java-serde"));
    assert_eq!(table.rewrite_enabled, Some(false));
    assert_eq!(
        table.parameters.get("java.table.param"),
        Some(&"table-value".to_owned())
    );
    table
        .parameters
        .insert("rust.table.param".to_owned(), "mutated".to_owned());
    let table_name = table.table_name.clone();
    client
        .alter_table(&db, &table_name, &table)
        .await
        .expect("Rust alters table");

    if let Err(error) = java::verify(&config, &db, &table_name).await {
        panic!("Java verification after the Rust mutation failed: {error}");
    }

    client
        .drop_database(&db, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop Java fixture database");
}
