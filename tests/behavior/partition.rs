//! Partition behavior against a real Hive Metastore.

use std::time::{SystemTime, UNIX_EPOCH};

use hive_metastore::DropDatabaseOptions;
use hive_metastore::Error;
use hive_metastore::error::ServerError;
use hive_metastore::model::{
    Catalog, Database, FieldSchema, Partition, SerDeInfo, StorageDescriptor, Table,
};

use crate::harness::{Config, TestDatabase, unique_name};

/// Hive 3.1.3 with embedded Derby can lose a row under concurrent partition
/// DDL. Partition scenarios in this process run one at a time; the test
/// binaries still exercise their own independent databases.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    SERIAL.lock().await
}

fn now() -> i32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_secs() as i32
}

fn partitioned_table(db_name: &str, table_name: &str) -> Table {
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
            .parameter("hmrs.sd", "true")
            .build())
        .partition_keys(vec![
            FieldSchema::new("dt", "string"),
            FieldSchema::new("region", "string"),
        ])
        .parameter("hmrs.table", "true")
        .parameter("EXTERNAL", "TRUE")
        .table_type("EXTERNAL_TABLE")
        .build()
}

fn partition_for(table: &Table, values: &[&str]) -> Partition {
    let mut sd = table.sd.clone();
    let base = sd.location.as_deref().expect("table location");
    sd.location = Some(format!("{base}/dt={}/region={}", values[0], values[1]));
    Partition::builder(
        table.db_name.clone(),
        table.table_name.clone(),
        values
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>(),
    )
    .create_time(now())
    .last_access_time(0)
    .sd(sd)
    .parameter("hmrs.partition", "true")
    .build()
}

fn partition_name(values: &[&str]) -> String {
    format!("dt={}/region={}", values[0], values[1])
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

async fn create_partitioned_table(config: &Config, prefix: &str) -> (TestDatabase, String) {
    let database = TestDatabase::create(config, prefix)
        .await
        .expect("create database");
    let client = database.client().clone();
    let table_name = "events";
    client
        .create_table(&partitioned_table(database.name(), table_name))
        .await
        .expect("create partitioned table");
    (database, table_name.to_owned())
}

fn parameter<'a>(partition: &'a Partition, key: &str) -> Option<&'a String> {
    partition.parameters.get(key)
}

#[tokio::test]
async fn partition_single_crud_and_field_fidelity() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("partition_crud") || !config.require_capability("table_crud") {
        return;
    }
    let _serial = serial().await;

    let (database, table_name) = create_partitioned_table(&config, "part").await;
    let client = database.client().clone();
    let db = database.name().to_owned();
    let table = client
        .get_table(&db, &table_name)
        .await
        .expect("read partitioned table");
    let values = ["2026-12-02", "us"];
    let name = partition_name(&values);

    let added = client
        .add_partition(&partition_for(&table, &values))
        .await
        .expect("add partition");
    assert_eq!(added.values, values);
    assert_eq!(added.db_name, db);
    assert_eq!(added.table_name, table_name);
    assert_eq!(
        parameter(&added, "hmrs.partition"),
        Some(&"true".to_owned())
    );
    assert_eq!(added.sd.columns.len(), 2);
    assert_eq!(added.sd.serde_info.name.as_deref(), Some("hmrs-serde"));
    assert!(
        added
            .sd
            .location
            .as_deref()
            .is_some_and(|location| location.ends_with(&name))
    );

    let read = client
        .get_partition(&db, &table_name, &values.map(str::to_owned))
        .await
        .expect("get partition");
    assert_eq!(read.values, values);
    assert_eq!(parameter(&read, "hmrs.partition"), Some(&"true".to_owned()));

    assert!(
        client
            .get_partitions(&db, &table_name, -1)
            .await
            .expect("list partitions")
            .iter()
            .any(|partition| partition.values == values),
        "added partition must be listed"
    );
    assert!(
        client
            .get_partition_names(&db, &table_name, -1)
            .await
            .expect("list partition names")
            .contains(&name),
        "added partition name must be listed"
    );
    let by_name = client
        .get_partitions_by_names(&db, &table_name, std::slice::from_ref(&name))
        .await
        .expect("get partitions by name");
    assert_eq!(by_name.len(), 1);
    assert_eq!(by_name[0].values, values);

    let filtered = client
        .get_partitions_by_filter(&db, &table_name, &format!("dt = '{}'", values[0]), -1)
        .await
        .expect("get partitions by filter");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].values, values);

    let mut mutated = read.clone();
    mutated
        .parameters
        .insert("hmrs.mutated".to_owned(), "yes".to_owned());
    mutated
        .sd
        .serde_info
        .parameters
        .insert("hmrs.serde.mutated".to_owned(), "yes".to_owned());
    mutated.sd.num_buckets = 7;
    mutated.sd.columns.push(FieldSchema::new("extra", "string"));
    client
        .alter_partition(&db, &table_name, &mutated)
        .await
        .expect("alter partition");

    let altered = client
        .get_partition(&db, &table_name, &values.map(str::to_owned))
        .await
        .expect("get altered partition");
    assert_eq!(
        parameter(&altered, "hmrs.partition"),
        Some(&"true".to_owned())
    );
    assert_eq!(parameter(&altered, "hmrs.mutated"), Some(&"yes".to_owned()));
    assert_eq!(
        altered.sd.serde_info.parameters.get("hmrs.serde.mutated"),
        Some(&"yes".to_owned())
    );
    assert_eq!(altered.sd.num_buckets, 7);
    assert_eq!(altered.sd.columns.len(), 3);
    assert_eq!(altered.sd.columns[2].name, "extra");
    assert_eq!(altered.sd.location, mutated.sd.location);
    assert_eq!(altered.sd.bucket_columns, vec!["id".to_owned()]);

    assert_already_exists(
        &client
            .add_partition(&partition_for(&table, &values))
            .await
            .expect_err("duplicate partition"),
    );

    assert!(
        client
            .drop_partition(&db, &table_name, &values.map(str::to_owned), false)
            .await
            .expect("drop partition"),
        "dropping an existing partition must report true"
    );
    assert_no_such_object(
        &client
            .get_partition(&db, &table_name, &values.map(str::to_owned))
            .await
            .expect_err("dropped partition must be gone"),
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn partition_batch_add_lookup_and_alter() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("partition_crud") || !config.require_capability("table_crud") {
        return;
    }
    let _serial = serial().await;

    let (database, table_name) = create_partitioned_table(&config, "partbatch").await;
    let client = database.client().clone();
    let db = database.name().to_owned();
    let table = client
        .get_table(&db, &table_name)
        .await
        .expect("read partitioned table");
    let first = ["2026-12-02", "us"];
    let second = ["2026-12-02", "eu"];
    let third = ["2026-12-03", "us"];

    let added = client
        .add_partitions(&[
            partition_for(&table, &first),
            partition_for(&table, &second),
            partition_for(&table, &third),
        ])
        .await
        .expect("add partitions");
    assert_eq!(added, 3);

    let all_names = vec![
        partition_name(&first),
        partition_name(&second),
        partition_name(&third),
    ];
    let mut listed_names = client
        .get_partition_names(&db, &table_name, -1)
        .await
        .expect("list partition names");
    listed_names.sort();
    let mut expected_names = all_names.clone();
    expected_names.sort();
    assert_eq!(listed_names, expected_names);

    let requested = vec![partition_name(&first), partition_name(&third)];
    let read = client
        .get_partitions_by_names(&db, &table_name, &requested)
        .await
        .expect("get partitions by name");
    assert_eq!(read.len(), 2);
    let mut read_values = read
        .iter()
        .map(|partition| partition.values.clone())
        .collect::<Vec<_>>();
    read_values.sort();
    assert_eq!(
        read_values,
        vec![
            first.map(str::to_owned).to_vec(),
            third.map(str::to_owned).to_vec(),
        ]
    );

    let filtered = client
        .get_partitions_by_filter(&db, &table_name, "region = 'us'", -1)
        .await
        .expect("get partitions by filter");
    assert_eq!(filtered.len(), 2);
    let mut filtered_values = filtered
        .iter()
        .map(|partition| partition.values.clone())
        .collect::<Vec<_>>();
    filtered_values.sort();
    assert_eq!(
        filtered_values,
        vec![
            first.map(str::to_owned).to_vec(),
            third.map(str::to_owned).to_vec(),
        ]
    );

    let mut mutated = client
        .get_partitions(&db, &table_name, -1)
        .await
        .expect("list partitions");
    assert_eq!(mutated.len(), 3);
    for partition in &mut mutated {
        partition
            .parameters
            .insert("hmrs.batch".to_owned(), "yes".to_owned());
    }
    client
        .alter_partitions(&db, &table_name, &mutated)
        .await
        .expect("alter partitions");

    let altered = client
        .get_partitions(&db, &table_name, -1)
        .await
        .expect("list altered partitions");
    assert_eq!(altered.len(), 3);
    for partition in &altered {
        assert_eq!(parameter(partition, "hmrs.batch"), Some(&"yes".to_owned()));
    }

    for values in [first, second, third] {
        assert!(
            client
                .drop_partition(&db, &table_name, &values.map(str::to_owned), false)
                .await
                .expect("drop partition"),
            "dropping an existing partition must report true"
        );
    }
    assert!(
        client
            .get_partitions(&db, &table_name, -1)
            .await
            .expect("list empty table")
            .is_empty()
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn partition_default_catalog_helpers_match_legacy_calls() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("partition_crud") || !config.require_capability("table_crud") {
        return;
    }
    let _serial = serial().await;

    let (database, table_name) = create_partitioned_table(&config, "partcat").await;
    let client = database.client().clone();
    let db = database.name().to_owned();
    let table = client
        .get_table(&db, &table_name)
        .await
        .expect("read partitioned table");
    let values = ["2026-12-02", "us"];

    client
        .add_partition(&partition_for(&table, &values))
        .await
        .expect("add partition in the omitted default catalog");
    assert_eq!(
        client
            .get_partition(&db, &table_name, &values.map(str::to_owned))
            .await
            .expect("get partition in the omitted default catalog")
            .values,
        values
    );

    let missing_catalog = unique_name("missing_catalog");
    match client
        .catalog(&missing_catalog)
        .expect("catalog handle")
        .get_partition_names(&db, &table_name, -1)
        .await
    {
        Ok(names) => assert!(
            !names.contains(&partition_name(&values)),
            "a non-default catalog must not list the default catalog's partitions: {names:?}"
        ),
        Err(error) => assert!(
            error.is_unsupported() || error.is_server(),
            "expected Unsupported or a server error, got {error}"
        ),
    }

    client
        .drop_table(&db, &table_name, false)
        .await
        .expect("drop table");
    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn partition_non_default_catalog_never_reads_the_default_catalog() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("partition_crud") || !config.require_capability("table_crud") {
        return;
    }
    let _serial = serial().await;

    let (database, table_name) = create_partitioned_table(&config, "partroute").await;
    let client = database.client().clone();
    let db = database.name().to_owned();
    let table = client
        .get_table(&db, &table_name)
        .await
        .expect("read partitioned table");
    let values = ["2026-12-02", "us"];
    client
        .add_partition(&partition_for(&table, &values))
        .await
        .expect("add partition");
    let catalog = unique_name("missing_catalog");

    // A catalog handle must either reach the catalog-qualified request form
    // (and fail because the catalog does not exist) or report Unsupported on a
    // server without that method. Either way it must not return the partition
    // from the default catalog.
    let error = client
        .catalog(&catalog)
        .expect("catalog handle")
        .get_partition(&db, &table_name, &values.map(str::to_owned))
        .await
        .expect_err("a missing catalog must not resolve to the default catalog");
    assert!(
        error.is_unsupported() || error.is_server(),
        "expected Unsupported or a server error, got {error}"
    );

    let error = client
        .catalog(&catalog)
        .expect("catalog handle")
        .add_partition(&partition_for(&table, &["2026-12-03", "us"]))
        .await
        .expect_err("a missing catalog must not resolve to the default catalog");
    assert!(
        error.is_unsupported() || error.is_server(),
        "expected Unsupported or a server error, got {error}"
    );

    client
        .drop_table(&db, &table_name, false)
        .await
        .expect("drop table");
    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn partition_explicit_hive_catalog_keeps_its_identity() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("partition_crud") || !config.require_capability("table_crud") {
        return;
    }
    let _serial = serial().await;

    let (database, table_name) = create_partitioned_table(&config, "parthive").await;
    let client = database.client().clone();
    let db = database.name().to_owned();
    let table = client
        .get_table(&db, &table_name)
        .await
        .expect("read partitioned table");
    let values = ["2026-12-02", "us"];
    let name = partition_name(&values);
    client
        .add_partition(&partition_for(&table, &values))
        .await
        .expect("add partition");

    let read = client
        .catalog("hive")
        .expect("catalog handle")
        .get_partition(&db, &table_name, &values.map(str::to_owned))
        .await;
    if config
        .capabilities
        .iter()
        .any(|capability| capability == "catalog_crud")
    {
        assert_eq!(read.expect("explicit hive lookup").values, values);
        assert!(
            client
                .catalog("hive")
                .expect("catalog handle")
                .get_partition_names(&db, &table_name, -1)
                .await
                .expect("explicit hive name listing")
                .contains(&name)
        );
    } else {
        assert!(
            read.expect_err("Hive 2.3 has no catalog support")
                .is_unsupported(),
            "explicit hive is not the omitted default and must fail on Hive 2.3"
        );
    }

    client
        .drop_table(&db, &table_name, false)
        .await
        .expect("drop table");
    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn partition_cross_catalog_isolation() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("partition_crud") || !config.require_capability("table_crud") {
        return;
    }
    // Catalog CRUD is a Hive 3.1.3+ capability supplied by the shared catalog
    // work. Hive 2.3 skips this scenario; its non-default-catalog rejection is
    // covered by the routing tests above.
    if !config
        .capabilities
        .iter()
        .any(|capability| capability == "catalog_crud")
    {
        return;
    }
    let _serial = serial().await;

    let client = config.client();
    let catalog_name = unique_name("partcat");
    let catalog = Catalog::builder(catalog_name.clone())
        .description("partition isolation")
        .location_uri(format!("file:/tmp/hive_metastore_rs/{catalog_name}"))
        .build();
    client
        .create_catalog(&catalog)
        .await
        .expect("create catalog");

    let db_name = unique_name("shared_db");
    let table_name = "events";
    let default_db = Database::builder(db_name.clone())
        .description("default catalog database")
        .location_uri(format!("file:/tmp/hive_metastore_rs/{db_name}"))
        .build();
    client
        .create_database(&default_db)
        .await
        .expect("create default-catalog database");
    let catalog_db = Database::builder(db_name.clone())
        .description("catalog database")
        .location_uri(format!(
            "file:/tmp/hive_metastore_rs/{catalog_name}/{db_name}"
        ))
        .build();
    client
        .catalog(&catalog_name)
        .expect("catalog handle")
        .create_database(&catalog_db)
        .await
        .expect("create catalog database");

    let default_table = partitioned_table(&db_name, table_name);
    let catalog_table = partitioned_table(&db_name, table_name);
    client
        .create_table(&default_table)
        .await
        .expect("create default-catalog table");
    client
        .catalog(&catalog_name)
        .expect("catalog handle")
        .create_table(&catalog_table)
        .await
        .expect("create catalog table");

    let values = ["2026-12-02", "us"];
    client
        .catalog(&catalog_name)
        .expect("catalog handle")
        .add_partition(&partition_for(&catalog_table, &values))
        .await
        .expect("add partition in the catalog");

    assert!(
        client
            .get_partitions(&db_name, table_name, -1)
            .await
            .expect("list default-catalog partitions")
            .is_empty(),
        "a catalog partition must not appear in the default catalog"
    );
    assert_eq!(
        client
            .catalog(&catalog_name)
            .expect("catalog handle")
            .get_partition(&db_name, table_name, &values.map(str::to_owned))
            .await
            .expect("get catalog partition")
            .values,
        values
    );
    assert_eq!(
        client
            .catalog(&catalog_name)
            .expect("catalog handle")
            .get_partitions(&db_name, table_name, -1)
            .await
            .expect("list catalog partitions")
            .len(),
        1
    );
    let name = partition_name(&values);
    assert!(
        client
            .catalog(&catalog_name)
            .expect("catalog handle")
            .get_partition_names(&db_name, table_name, -1)
            .await
            .expect("list catalog partition names")
            .contains(&name)
    );
    assert_eq!(
        client
            .catalog(&catalog_name)
            .expect("catalog handle")
            .get_partitions_by_names(&db_name, table_name, std::slice::from_ref(&name))
            .await
            .expect("get catalog partitions by name")
            .len(),
        1
    );
    assert_eq!(
        client
            .catalog(&catalog_name)
            .expect("catalog handle")
            .get_partitions_by_filter(&db_name, table_name, &format!("dt = '{}'", values[0]), -1)
            .await
            .expect("filter catalog partitions")
            .len(),
        1
    );

    let mut read = client
        .catalog(&catalog_name)
        .expect("catalog handle")
        .get_partition(&db_name, table_name, &values.map(str::to_owned))
        .await
        .expect("get catalog partition for alter");
    read.parameters
        .insert("hmrs.catalog".to_owned(), "yes".to_owned());
    client
        .catalog(&catalog_name)
        .expect("catalog handle")
        .alter_partition(&db_name, table_name, &read)
        .await
        .expect("alter catalog partition");
    assert_eq!(
        parameter(
            &client
                .catalog(&catalog_name)
                .expect("catalog handle")
                .get_partition(&db_name, table_name, &values.map(str::to_owned))
                .await
                .expect("get altered catalog partition"),
            "hmrs.catalog"
        ),
        Some(&"yes".to_owned())
    );

    assert!(
        client
            .catalog(&catalog_name)
            .expect("catalog handle")
            .drop_partition(&db_name, table_name, &values.map(str::to_owned), false)
            .await
            .expect("drop catalog partition")
    );
    client
        .catalog(&catalog_name)
        .expect("catalog handle")
        .drop_table(&db_name, table_name, false)
        .await
        .expect("drop catalog table");
    client
        .drop_table(&db_name, table_name, false)
        .await
        .expect("drop default-catalog table");
    client
        .catalog(&catalog_name)
        .expect("catalog handle")
        .drop_database(&db_name, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop catalog database");
    client
        .drop_database(&db_name, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop default-catalog database");
    client
        .drop_catalog(&catalog_name)
        .await
        .expect("drop catalog");
}
