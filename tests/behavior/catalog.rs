//! Catalog CRUD and non-default catalog routing behavior.

use hive_metastore::DropDatabaseOptions;
use hive_metastore::Error;
use hive_metastore::error::ServerError;
use hive_metastore::model::{
    AlterTableRequest, Catalog, Database, FieldSchema, SerDeInfo, StorageDescriptor, Table,
};

use crate::harness::{Config, TestDatabase, unique_name};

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

fn assert_unsupported(error: &Error) {
    assert!(
        error.is_unsupported(),
        "expected an unsupported error, got {error}"
    );
}

fn catalog_table(db_name: &str, table_name: &str, marker: &str) -> Table {
    let location = format!("file:/tmp/hive_metastore_rs/{db_name}/{table_name}");
    Table::builder(db_name, table_name)
        .owner("hmrs-behavior")
        .create_time(1_700_000_000)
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
            .num_buckets(1)
            .serde_info(SerDeInfo::new(
                "catalog-serde",
                "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
            ))
            .build())
        .parameter("catalog.marker", marker)
        .table_type("EXTERNAL_TABLE")
        .build()
}

fn catalog_database(catalog: &str, name: &str, marker: &str) -> Database {
    Database::builder(name)
        .description(format!("database {marker}"))
        .location_uri(format!("file:/tmp/hive_metastore_rs/{catalog}/{name}"))
        .parameter("catalog.marker", marker)
        .build()
}

#[test]
fn catalog_crud_and_multi_catalog_isolation() {
    // The debug-build async state machine for the full two-catalog workflow is
    // larger than the default test-thread stack. Run it on a named thread with
    // an explicit stack, like the table CRUD worker-stack regression test.
    std::thread::Builder::new()
        .name("catalog-crud".to_owned())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("catalog behavior runtime");
            runtime.block_on(catalog_crud_workflow());
        })
        .expect("spawn catalog behavior thread")
        .join()
        .expect("catalog behavior thread must not panic");
}

async fn catalog_crud_workflow() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.has_capability("catalog_crud") {
        return;
    }
    assert!(
        config.supports_catalogs(),
        "catalog_crud must only be declared for Hive 3.1.3 and later"
    );

    let client = config.client();
    let catalog_a = unique_name("catalog_a");
    let catalog_b = unique_name("catalog_b");
    let database_name = unique_name("shared_db");
    let table_name = unique_name("shared_table");
    let only_a_database = unique_name("only_a_db");
    let only_b_database = unique_name("only_b_db");
    let only_a_table = unique_name("only_a_table");
    let only_b_table = unique_name("only_b_table");

    let catalog_a_value = Catalog::builder(catalog_a.clone())
        .description("catalog A")
        .location_uri(format!("file:/tmp/hive_metastore_rs/{catalog_a}"))
        .build();
    let catalog_b_value = Catalog::builder(catalog_b.clone())
        .description("catalog B")
        .location_uri(format!("file:/tmp/hive_metastore_rs/{catalog_b}"))
        .build();
    client
        .create_catalog(&catalog_a_value)
        .await
        .expect("create catalog A");
    client
        .create_catalog(&catalog_b_value)
        .await
        .expect("create catalog B");

    let listed = client.get_catalogs().await.expect("list catalogs");
    assert!(listed.contains(&catalog_a));
    assert!(listed.contains(&catalog_b));

    let mut read_a = client.get_catalog(&catalog_a).await.expect("get catalog A");
    assert_eq!(read_a.name, catalog_a);
    assert_eq!(read_a.description.as_deref(), Some("catalog A"));
    read_a.description = Some("catalog A altered".to_owned());
    client
        .alter_catalog(&catalog_a, &read_a)
        .await
        .expect("alter catalog A");
    assert_eq!(
        client
            .get_catalog(&catalog_a)
            .await
            .expect("read altered catalog A")
            .description
            .as_deref(),
        Some("catalog A altered")
    );
    assert_eq!(
        client
            .get_catalog(&catalog_b)
            .await
            .expect("read catalog B")
            .description
            .as_deref(),
        Some("catalog B"),
        "altering catalog A must not change catalog B"
    );

    assert_already_exists(
        &client
            .create_catalog(&catalog_a_value)
            .await
            .expect_err("duplicate catalog"),
    );

    let database_a = catalog_database(&catalog_a, &database_name, "A");
    let database_b = catalog_database(&catalog_b, &database_name, "B");
    client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .create_database(&database_a)
        .await
        .expect("create database in catalog A");
    client
        .catalog(&catalog_b)
        .expect("catalog handle")
        .create_database(&database_b)
        .await
        .expect("create database in catalog B");
    client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .create_database(&catalog_database(&catalog_a, &only_a_database, "only-a"))
        .await
        .expect("create only-A database");
    client
        .catalog(&catalog_b)
        .expect("catalog handle")
        .create_database(&catalog_database(&catalog_b, &only_b_database, "only-b"))
        .await
        .expect("create only-B database");

    for (catalog, marker, own, other) in [
        (&catalog_a, "A", &only_a_database, &only_b_database),
        (&catalog_b, "B", &only_b_database, &only_a_database),
    ] {
        let databases = client
            .catalog(catalog)
            .expect("catalog handle")
            .get_all_databases()
            .await
            .expect("list databases in catalog");
        assert!(
            databases.contains(&database_name),
            "catalog {catalog} must list {database_name}"
        );
        assert!(
            databases.contains(own),
            "catalog {catalog} must list its own database {own}"
        );
        assert!(
            !databases.contains(other),
            "catalog {catalog} must not list {other} from another catalog"
        );
        let read = client
            .catalog(catalog)
            .expect("catalog handle")
            .get_database(&database_name)
            .await
            .expect("get database in catalog");
        assert_eq!(read.catalog_name.as_deref(), Some(catalog.as_str()));
        assert_eq!(
            read.parameters.get("catalog.marker"),
            Some(&marker.to_owned())
        );

        let pattern = format!("{own}*");
        let matched = client
            .catalog(catalog)
            .expect("catalog handle")
            .get_databases(&pattern)
            .await
            .expect("match database pattern in catalog");
        assert_eq!(
            matched,
            vec![own.clone()],
            "non-default pattern {pattern:?} must match only {own} in {catalog}"
        );
    }

    assert_no_such_object(
        &client
            .get_database(&database_name)
            .await
            .expect_err("catalog database must not leak into the default catalog"),
    );
    let default_databases = client
        .get_all_databases()
        .await
        .expect("list default databases");
    assert!(
        !default_databases.contains(&database_name)
            && !default_databases.contains(&only_a_database)
            && !default_databases.contains(&only_b_database),
        "catalog databases must not be listed in the default catalog"
    );

    let mut altered_a = client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .get_database(&database_name)
        .await
        .expect("read database A");
    altered_a
        .parameters
        .insert("altered".to_owned(), "A".to_owned());
    // The database object was read from catalog A, so the default
    // convenience method must route back to A rather than the default catalog.
    client
        .alter_database(&database_name, &altered_a)
        .await
        .expect("alter database A through its embedded catalog");
    assert_eq!(
        client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .get_database(&database_name)
            .await
            .expect("read altered database A")
            .parameters
            .get("altered"),
        Some(&"A".to_owned())
    );
    assert_eq!(
        client
            .catalog(&catalog_b)
            .expect("catalog handle")
            .get_database(&database_name)
            .await
            .expect("read database B")
            .parameters
            .get("altered"),
        None,
        "altering database A must not change database B"
    );

    let table_a = catalog_table(&database_name, &table_name, "A");
    let table_b = catalog_table(&database_name, &table_name, "B");
    client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .create_table(&table_a)
        .await
        .expect("create table in catalog A");
    client
        .catalog(&catalog_b)
        .expect("catalog handle")
        .create_table(&table_b)
        .await
        .expect("create table in catalog B");
    client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .create_table(&catalog_table(&database_name, &only_a_table, "A-only"))
        .await
        .expect("create only-A table");
    client
        .catalog(&catalog_b)
        .expect("catalog handle")
        .create_table(&catalog_table(&database_name, &only_b_table, "B-only"))
        .await
        .expect("create only-B table");

    for (catalog, marker, own, other) in [
        (&catalog_a, "A", &only_a_table, &only_b_table),
        (&catalog_b, "B", &only_b_table, &only_a_table),
    ] {
        let tables = client
            .catalog(catalog)
            .expect("catalog handle")
            .get_all_tables(&database_name)
            .await
            .expect("list tables");
        assert!(
            tables.contains(&table_name),
            "catalog {catalog} must list {table_name}"
        );
        assert!(
            tables.contains(own),
            "catalog {catalog} must list its own table {own}"
        );
        assert!(
            !tables.contains(other),
            "catalog {catalog} must not list {other} from another catalog"
        );
        let read = client
            .catalog(catalog)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect("get table in catalog");
        assert_eq!(read.cat_name.as_deref(), Some(catalog.as_str()));
        assert_eq!(
            read.parameters.get("catalog.marker"),
            Some(&marker.to_owned())
        );
        let by_name = client
            .catalog(catalog)
            .expect("catalog handle")
            .get_table_objects_by_name(&database_name, std::slice::from_ref(&table_name))
            .await
            .expect("get tables by name in catalog");
        assert_eq!(by_name.len(), 1);
        assert_eq!(
            by_name[0].parameters.get("catalog.marker"),
            Some(&marker.to_owned())
        );
    }

    let mut altered_table = client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .get_table(&database_name, &table_name)
        .await
        .expect("read table A");
    altered_table
        .parameters
        .insert("altered".to_owned(), "A".to_owned());
    // Same for a table read from catalog A: Table.cat_name routes the legacy
    // alter RPC without the caller repeating the catalog argument.
    client
        .alter_table(&database_name, &table_name, &altered_table)
        .await
        .expect("alter table A through its embedded catalog");
    assert_eq!(
        client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect("read altered table A")
            .parameters
            .get("altered"),
        Some(&"A".to_owned())
    );
    assert_eq!(
        client
            .catalog(&catalog_b)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect("read table B")
            .parameters
            .get("altered"),
        None,
        "altering table A must not change table B"
    );

    if config.hive_major >= 4 {
        // A conditional alter built from a read-back table has no explicit
        // request catalog, but Table.cat_name still identifies catalog A.
        let mut condition = client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect("read table A before conditional alter");
        condition
            .parameters
            .insert("catalog.condition".to_owned(), "old".to_owned());
        client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .alter_table(&database_name, &table_name, &condition)
            .await
            .expect("set conditional parameter in catalog A");

        let mut condition = client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect("read conditional table A");
        condition
            .parameters
            .insert("catalog.condition".to_owned(), "new".to_owned());
        let request = AlterTableRequest::builder(&database_name, &table_name, condition)
            .expected_parameter("catalog.condition", "old")
            .build();
        assert!(request.cat_name.is_none());
        client
            .alter_table_req(&request)
            .await
            .expect("conditional alter routes through Table.cat_name");
        assert_eq!(
            client
                .catalog(&catalog_a)
                .expect("catalog handle")
                .get_table(&database_name, &table_name)
                .await
                .expect("read conditionally altered table A")
                .parameters
                .get("catalog.condition"),
            Some(&"new".to_owned())
        );
    }

    client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .drop_table(&database_name, &table_name, false)
        .await
        .expect("drop table A");
    assert_no_such_object(
        &client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect_err("dropped table A must be gone"),
    );
    assert_eq!(
        client
            .catalog(&catalog_b)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect("table B survives table A drop")
            .parameters
            .get("catalog.marker"),
        Some(&"B".to_owned())
    );

    client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .drop_database(&database_name, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop database A");
    assert_no_such_object(
        &client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .get_database(&database_name)
            .await
            .expect_err("dropped database A must be gone"),
    );
    assert_eq!(
        client
            .catalog(&catalog_b)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect("table B survives database A drop")
            .parameters
            .get("catalog.marker"),
        Some(&"B".to_owned())
    );

    client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .drop_database(&only_a_database, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop only-A database");
    client
        .drop_catalog(&catalog_a)
        .await
        .expect("drop catalog A");
    assert_no_such_object(
        &client
            .get_catalog(&catalog_a)
            .await
            .expect_err("dropped catalog A must be gone"),
    );
    assert_eq!(
        client
            .catalog(&catalog_b)
            .expect("catalog handle")
            .get_table(&database_name, &table_name)
            .await
            .expect("catalog B survives catalog A drop")
            .parameters
            .get("catalog.marker"),
        Some(&"B".to_owned())
    );

    client
        .catalog(&catalog_b)
        .expect("catalog handle")
        .drop_table(&database_name, &table_name, false)
        .await
        .expect("drop table B");
    client
        .catalog(&catalog_b)
        .expect("catalog handle")
        .drop_database(&database_name, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop database B");
    client
        .catalog(&catalog_b)
        .expect("catalog handle")
        .drop_database(&only_b_database, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop only-B database");
    client
        .drop_catalog(&catalog_b)
        .await
        .expect("drop catalog B");
}

#[tokio::test]
async fn non_default_catalog_is_unsupported_on_hive_2_3() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.has_capability("catalog_unsupported") {
        return;
    }
    assert!(
        !config.supports_catalogs(),
        "catalog_unsupported must only be declared before Hive 3.1.3"
    );

    let client = config.client();
    let other_catalog = unique_name("other_catalog");

    assert_unsupported(
        &client
            .get_catalogs()
            .await
            .expect_err("Hive 2.3 has no catalog listing"),
    );
    assert_unsupported(
        &client
            .get_catalog(&other_catalog)
            .await
            .expect_err("Hive 2.3 has no catalog lookup"),
    );
    let catalog = Catalog::builder(other_catalog.clone())
        .location_uri(format!("file:/tmp/hive_metastore_rs/{other_catalog}"))
        .build();
    assert_unsupported(
        &client
            .create_catalog(&catalog)
            .await
            .expect_err("Hive 2.3 cannot create catalogs"),
    );
    assert_unsupported(
        &client
            .alter_catalog(&other_catalog, &catalog)
            .await
            .expect_err("Hive 2.3 cannot alter catalogs"),
    );
    assert_unsupported(
        &client
            .drop_catalog(&other_catalog)
            .await
            .expect_err("Hive 2.3 cannot drop catalogs"),
    );

    let database = TestDatabase::create(&config, "catalog23")
        .await
        .expect("create default database");
    let client = database.client().clone();
    let db_name = database.name().to_owned();
    let table_name = unique_name("table");
    let table = catalog_table(&db_name, &table_name, "default");
    client
        .create_table(&table)
        .await
        .expect("create default table");

    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .get_all_databases()
            .await
            .expect_err("Hive 2.3 cannot list another catalog"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .get_databases("*")
            .await
            .expect_err("Hive 2.3 cannot list another catalog"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .get_database(&db_name)
            .await
            .expect_err("Hive 2.3 cannot read another catalog"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .create_database(&Database::builder("must_not_exist").build())
            .await
            .expect_err("Hive 2.3 cannot create in another catalog"),
    );
    assert_no_such_object(
        &client
            .get_database("must_not_exist")
            .await
            .expect_err("an unsupported catalog route must not create a default database"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .alter_database(&db_name, &Database::builder(db_name.clone()).build())
            .await
            .expect_err("Hive 2.3 cannot alter in another catalog"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .drop_database(&db_name, DropDatabaseOptions::new().cascade(true))
            .await
            .expect_err("Hive 2.3 cannot drop in another catalog"),
    );

    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .get_all_tables(&db_name)
            .await
            .expect_err("Hive 2.3 cannot list tables in another catalog"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .get_table(&db_name, &table_name)
            .await
            .expect_err("Hive 2.3 cannot read a table in another catalog"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .get_table_objects_by_name(&db_name, std::slice::from_ref(&table_name))
            .await
            .expect_err("Hive 2.3 cannot read tables in another catalog"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .create_table(&catalog_table(&db_name, "must_not_exist_table", "other"))
            .await
            .expect_err("Hive 2.3 cannot create a table in another catalog"),
    );
    assert_no_such_object(
        &client
            .get_table(&db_name, "must_not_exist_table")
            .await
            .expect_err("an unsupported catalog route must not create a default table"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .alter_table(&db_name, &table_name, &table)
            .await
            .expect_err("Hive 2.3 cannot alter a table in another catalog"),
    );
    assert_unsupported(
        &client
            .catalog(&other_catalog)
            .expect("catalog handle")
            .drop_table(&db_name, &table_name, false)
            .await
            .expect_err("Hive 2.3 cannot drop a table in another catalog"),
    );

    // An explicit catalog embedded in a read-back object must not be silently
    // ignored by the default-catalog convenience methods either.
    let mut explicit_database = Database::builder("must_not_exist_object").build();
    explicit_database.catalog_name = Some(other_catalog.clone());
    assert_unsupported(
        &client
            .create_database(&explicit_database)
            .await
            .expect_err("embedded database catalog must be enforced"),
    );
    let mut explicit_table = catalog_table(&db_name, "must_not_exist_object_table", "other");
    explicit_table.cat_name = Some(other_catalog.clone());
    assert_unsupported(
        &client
            .create_table(&explicit_table)
            .await
            .expect_err("embedded table catalog must be enforced"),
    );

    assert_eq!(
        client
            .get_database(&db_name)
            .await
            .expect("default database still readable")
            .name,
        db_name
    );
    assert_eq!(
        client
            .get_table(&db_name, &table_name)
            .await
            .expect("default table still readable")
            .table_name,
        table_name
    );

    database.cleanup().await.expect("drop default database");
}
