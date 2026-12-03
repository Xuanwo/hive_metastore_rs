//! Default-catalog routing when the server's default is not named `hive`.

use hive_metastore::DropDatabaseOptions;
use hive_metastore::Error;
use hive_metastore::error::ServerError;
use hive_metastore::model::{
    Catalog, Database, FieldSchema, Partition, SerDeInfo, StorageDescriptor, Table,
};

use crate::harness::{Config, unique_name};

fn assert_no_such_object(error: &Error) {
    assert!(
        matches!(
            error.server_error(),
            Some(ServerError::NoSuchObjectException { .. })
        ),
        "expected NoSuchObjectException, got {error}"
    );
}

fn table(db_name: &str, table_name: &str, marker: &str) -> Table {
    let location = format!("file:/tmp/hive_metastore_rs/{marker}/{db_name}/{table_name}");
    Table::builder(db_name, table_name)
        .owner("hmrs-behavior")
        .create_time(1_700_000_000)
        .last_access_time(0)
        .retention(1234)
        .sd(StorageDescriptor::builder()
            .columns(vec![FieldSchema::new("id", "bigint")])
            .location(location)
            .input_format("org.apache.hadoop.mapred.TextInputFormat")
            .output_format("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat")
            .num_buckets(1)
            .serde_info(SerDeInfo::new(
                "default-catalog-serde",
                "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
            ))
            .build())
        .parameter("catalog.marker", marker)
        .table_type("EXTERNAL_TABLE")
        .build()
}

fn partitioned_table(db_name: &str, table_name: &str, marker: &str) -> Table {
    let mut table = table(db_name, table_name, marker);
    table.partition_keys = vec![FieldSchema::new("region", "string")];
    table
}

fn partition(table: &Table, region: &str) -> Partition {
    let mut sd = table.sd.clone();
    let base = sd.location.as_deref().expect("table location");
    sd.location = Some(format!("{base}/region={region}"));
    Partition::builder(
        table.db_name.clone(),
        table.table_name.clone(),
        vec![region.to_owned()],
    )
    .create_time(1_700_000_000)
    .last_access_time(0)
    .sd(sd)
    .parameter("catalog.marker", region)
    .build()
}

fn database(name: &str, location: &str) -> Database {
    Database::builder(name)
        .description("default catalog routing behavior")
        .location_uri(location)
        .build()
}

#[test]
fn omitted_and_explicit_hive_route_to_different_catalogs() {
    // The debug-build async state machine is larger than the default test
    // thread stack; run it on a named thread with an explicit stack.
    std::thread::Builder::new()
        .name("default-catalog".to_owned())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("default catalog behavior runtime");
            runtime.block_on(default_catalog_workflow());
        })
        .expect("spawn default catalog behavior thread")
        .join()
        .expect("default catalog behavior thread must not panic");
}

async fn default_catalog_workflow() {
    let Some(config) = Config::from_env() else {
        return;
    };
    let Some(default_catalog) = config.default_catalog.clone() else {
        if config.require && config.scope == "default_catalog" {
            panic!(
                "HMS_TEST_REQUIRE is set but HMS_TEST_DEFAULT_CATALOG is missing; \
                 the default_catalog job cannot silently skip"
            );
        }
        eprintln!(
            "skipping non-hive default catalog test: HMS_TEST_DEFAULT_CATALOG is not set \
             (scope {})",
            config.scope
        );
        return;
    };
    assert!(
        config.supports_catalogs(),
        "HMS_TEST_DEFAULT_CATALOG requires Hive 3.1.3 or later"
    );
    assert_ne!(default_catalog, "hive");

    let client = config.client();
    match client.get_catalog(&default_catalog).await {
        Ok(_) => {}
        Err(error) => {
            assert_no_such_object(&error);
            client
                .create_catalog(
                    &Catalog::builder(default_catalog.clone())
                        .location_uri(format!(
                            "file:/tmp/hive_metastore_rs/{default_catalog}-catalog"
                        ))
                        .build(),
                )
                .await
                .expect("create configured default catalog");
        }
    }

    let default_db = unique_name("default_db");
    let hive_db = unique_name("hive_db");
    client
        .create_database(&database(
            &default_db,
            &format!("file:/tmp/hive_metastore_rs/{default_db}"),
        ))
        .await
        .expect("create database through omitted catalog");
    client
        .catalog("hive")
        .expect("catalog handle")
        .create_database(&database(
            &hive_db,
            &format!("file:/tmp/hive_metastore_rs/{hive_db}"),
        ))
        .await
        .expect("create database through explicit hive catalog");

    assert_eq!(
        client
            .get_database(&default_db)
            .await
            .expect("omitted lookup uses configured default")
            .catalog_name
            .as_deref(),
        Some(default_catalog.as_str())
    );
    assert_no_such_object(
        &client
            .get_database(&hive_db)
            .await
            .expect_err("omitted lookup must not fall through to hive"),
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_database(&hive_db)
            .await
            .expect("explicit hive lookup")
            .catalog_name
            .as_deref(),
        Some("hive")
    );
    assert_no_such_object(
        &client
            .catalog("hive")
            .expect("catalog handle")
            .get_database(&default_db)
            .await
            .expect_err("configured-default database must not leak into hive"),
    );

    let mut default_db_value = client
        .get_database(&default_db)
        .await
        .expect("read default-catalog database");
    default_db_value
        .parameters
        .insert("rmw".to_owned(), "default".to_owned());
    client
        .alter_database(&default_db, &default_db_value)
        .await
        .expect("alter database through omitted catalog");
    assert_eq!(
        client
            .get_database(&default_db)
            .await
            .expect("read altered default-catalog database")
            .parameters
            .get("rmw"),
        Some(&"default".to_owned())
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_database(&hive_db)
            .await
            .expect("read hive database")
            .parameters
            .get("rmw"),
        None
    );

    let mut hive_db_value = client
        .catalog("hive")
        .expect("catalog handle")
        .get_database(&hive_db)
        .await
        .expect("read hive database");
    hive_db_value
        .parameters
        .insert("rmw".to_owned(), "hive".to_owned());
    // The object carries catalog_name = "hive", so the convenience method must
    // route back to hive rather than the configured default.
    client
        .alter_database(&hive_db, &hive_db_value)
        .await
        .expect("alter database through its embedded hive catalog");
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_database(&hive_db)
            .await
            .expect("read altered hive database")
            .parameters
            .get("rmw"),
        Some(&"hive".to_owned())
    );
    assert_eq!(
        client
            .get_database(&default_db)
            .await
            .expect("read default-catalog database")
            .parameters
            .get("rmw"),
        Some(&"default".to_owned())
    );

    let default_table = unique_name("default_table");
    let hive_table = unique_name("hive_table");
    client
        .create_table(&table(&default_db, &default_table, "default"))
        .await
        .expect("create table through omitted catalog");
    client
        .catalog("hive")
        .expect("catalog handle")
        .create_table(&table(&hive_db, &hive_table, "hive"))
        .await
        .expect("create table through explicit hive catalog");

    assert_eq!(
        client
            .get_table(&default_db, &default_table)
            .await
            .expect("omitted table lookup uses configured default")
            .cat_name
            .as_deref(),
        Some(default_catalog.as_str())
    );
    assert_no_such_object(
        &client
            .get_table(&hive_db, &hive_table)
            .await
            .expect_err("omitted table lookup must not fall through to hive"),
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_table(&hive_db, &hive_table)
            .await
            .expect("explicit hive table lookup")
            .cat_name
            .as_deref(),
        Some("hive")
    );

    // The scoped handle addresses the configured default catalog by name, so
    // it must find the same table the omitted form found.
    assert_eq!(
        client
            .catalog(&default_catalog)
            .expect("catalog handle")
            .get_table(&default_db, &default_table)
            .await
            .expect("named configured default catalog")
            .parameters
            .get("catalog.marker"),
        Some(&"default".to_owned())
    );

    let mut default_table_value = client
        .get_table(&default_db, &default_table)
        .await
        .expect("read default-catalog table");
    default_table_value
        .parameters
        .insert("rmw".to_owned(), "default".to_owned());
    client
        .alter_table(&default_db, &default_table, &default_table_value)
        .await
        .expect("alter table through omitted catalog");
    assert_eq!(
        client
            .get_table(&default_db, &default_table)
            .await
            .expect("read altered default-catalog table")
            .parameters
            .get("rmw"),
        Some(&"default".to_owned())
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_table(&hive_db, &hive_table)
            .await
            .expect("read hive table")
            .parameters
            .get("rmw"),
        None
    );

    let mut hive_table_value = client
        .catalog("hive")
        .expect("catalog handle")
        .get_table(&hive_db, &hive_table)
        .await
        .expect("read hive table");
    hive_table_value
        .parameters
        .insert("rmw".to_owned(), "hive".to_owned());
    client
        .alter_table(&hive_db, &hive_table, &hive_table_value)
        .await
        .expect("alter table through its embedded hive catalog");
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_table(&hive_db, &hive_table)
            .await
            .expect("read altered hive table")
            .parameters
            .get("rmw"),
        Some(&"hive".to_owned())
    );

    let default_databases = client
        .get_all_databases()
        .await
        .expect("list databases through omitted catalog");
    assert!(default_databases.contains(&default_db));
    assert!(!default_databases.contains(&hive_db));
    let hive_databases = client
        .catalog("hive")
        .expect("catalog handle")
        .get_all_databases()
        .await
        .expect("list databases in explicit hive catalog");
    assert!(hive_databases.contains(&hive_db));
    assert!(!hive_databases.contains(&default_db));
    assert_eq!(
        client
            .catalog(&default_catalog)
            .expect("catalog handle")
            .get_databases(&format!("{default_db}*"))
            .await
            .expect("match non-default catalog pattern"),
        vec![default_db.clone()]
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_databases(&format!("{hive_db}*"))
            .await
            .expect("match hive catalog pattern"),
        vec![hive_db.clone()]
    );

    let default_part = unique_name("default_part");
    let hive_part = unique_name("hive_part");
    let default_part_table = partitioned_table(&default_db, &default_part, "default");
    let hive_part_table = partitioned_table(&hive_db, &hive_part, "hive");
    client
        .create_table(&default_part_table)
        .await
        .expect("create partitioned table through omitted catalog");
    client
        .catalog("hive")
        .expect("catalog handle")
        .create_table(&hive_part_table)
        .await
        .expect("create partitioned table in hive catalog");

    let default_regions = ["us", "eu", "apac"];
    let hive_regions = ["us", "eu", "apac"];
    let default_partitions = default_regions
        .iter()
        .map(|region| partition(&default_part_table, region))
        .collect::<Vec<_>>();
    let hive_partitions = hive_regions
        .iter()
        .map(|region| partition(&hive_part_table, region))
        .collect::<Vec<_>>();
    assert_eq!(
        client
            .add_partitions(&default_partitions)
            .await
            .expect("add partitions through omitted catalog"),
        3
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .add_partitions(&hive_partitions)
            .await
            .expect("add partitions in hive catalog"),
        3
    );

    let default_us = vec!["us".to_owned()];
    let hive_us = vec!["us".to_owned()];
    assert_eq!(
        client
            .get_partition(&default_db, &default_part, &default_us)
            .await
            .expect("omitted partition lookup uses configured default")
            .parameters
            .get("catalog.marker"),
        Some(&"us".to_owned())
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_partition(&hive_db, &hive_part, &hive_us)
            .await
            .expect("explicit hive partition lookup")
            .parameters
            .get("catalog.marker"),
        Some(&"us".to_owned())
    );
    assert_no_such_object(
        &client
            .get_partition(&hive_db, &hive_part, &hive_us)
            .await
            .expect_err("omitted partition lookup must not fall through to hive"),
    );
    assert_no_such_object(
        &client
            .catalog("hive")
            .expect("catalog handle")
            .get_partition(&default_db, &default_part, &default_us)
            .await
            .expect_err("configured-default partition must not leak into hive"),
    );

    let default_names = client
        .get_partition_names(&default_db, &default_part, -1)
        .await
        .expect("list partition names through omitted catalog");
    assert_eq!(default_names.len(), 3);
    assert!(default_names.contains(&"region=us".to_owned()));
    let hive_names = client
        .catalog("hive")
        .expect("catalog handle")
        .get_partition_names(&hive_db, &hive_part, -1)
        .await
        .expect("list partition names in hive catalog");
    assert_eq!(hive_names.len(), 3);
    assert!(hive_names.contains(&"region=us".to_owned()));

    let default_filtered = client
        .get_partitions_by_filter(&default_db, &default_part, "region = 'us'", -1)
        .await
        .expect("filter default-catalog partitions");
    assert_eq!(default_filtered.len(), 1);
    assert_eq!(default_filtered[0].values, vec!["us".to_owned()]);
    let hive_filtered = client
        .catalog("hive")
        .expect("catalog handle")
        .get_partitions_by_filter(&hive_db, &hive_part, "region = 'us'", -1)
        .await
        .expect("filter hive partitions");
    assert_eq!(hive_filtered.len(), 1);
    assert_eq!(hive_filtered[0].values, vec!["us".to_owned()]);

    let requested = vec!["region=us".to_owned(), "region=eu".to_owned()];
    assert_eq!(
        client
            .get_partitions_by_names(&default_db, &default_part, &requested)
            .await
            .expect("read default-catalog partition subset")
            .len(),
        2
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_partitions_by_names(&hive_db, &hive_part, &requested)
            .await
            .expect("read hive partition subset")
            .len(),
        2
    );

    let mut default_partition = client
        .get_partition(&default_db, &default_part, &default_us)
        .await
        .expect("read default-catalog partition");
    default_partition
        .parameters
        .insert("rmw".to_owned(), "default".to_owned());
    client
        .alter_partition(&default_db, &default_part, &default_partition)
        .await
        .expect("alter partition through omitted catalog");
    assert_eq!(
        client
            .get_partition(&default_db, &default_part, &default_us)
            .await
            .expect("read altered default-catalog partition")
            .parameters
            .get("rmw"),
        Some(&"default".to_owned())
    );
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_partition(&hive_db, &hive_part, &hive_us)
            .await
            .expect("read hive partition")
            .parameters
            .get("rmw"),
        None
    );

    let mut hive_partition = client
        .catalog("hive")
        .expect("catalog handle")
        .get_partition(&hive_db, &hive_part, &hive_us)
        .await
        .expect("read hive partition");
    hive_partition
        .parameters
        .insert("rmw".to_owned(), "hive".to_owned());
    // The object carries cat_name = "hive", so the convenience method must
    // route back to hive rather than the configured default.
    client
        .alter_partition(&hive_db, &hive_part, &hive_partition)
        .await
        .expect("alter partition through its embedded hive catalog");
    assert_eq!(
        client
            .catalog("hive")
            .expect("catalog handle")
            .get_partition(&hive_db, &hive_part, &hive_us)
            .await
            .expect("read altered hive partition")
            .parameters
            .get("rmw"),
        Some(&"hive".to_owned())
    );
    assert_eq!(
        client
            .get_partition(&default_db, &default_part, &default_us)
            .await
            .expect("read default-catalog partition after hive alter")
            .parameters
            .get("rmw"),
        Some(&"default".to_owned())
    );

    for region in default_regions {
        client
            .drop_partition(&default_db, &default_part, &[region.to_owned()], false)
            .await
            .expect("drop default-catalog partition");
    }
    for region in hive_regions {
        client
            .catalog("hive")
            .expect("catalog handle")
            .drop_partition(&hive_db, &hive_part, &[region.to_owned()], false)
            .await
            .expect("drop hive partition");
    }
    client
        .drop_table(&default_db, &default_part, false)
        .await
        .expect("drop default-catalog partitioned table");
    client
        .catalog("hive")
        .expect("catalog handle")
        .drop_table(&hive_db, &hive_part, false)
        .await
        .expect("drop hive partitioned table");

    client
        .drop_table(&default_db, &default_table, false)
        .await
        .expect("drop default-catalog table");
    client
        .catalog("hive")
        .expect("catalog handle")
        .drop_table(&hive_db, &hive_table, false)
        .await
        .expect("drop hive table");
    client
        .drop_database(&default_db, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop default-catalog database");
    client
        .catalog("hive")
        .expect("catalog handle")
        .drop_database(&hive_db, DropDatabaseOptions::new().cascade(true))
        .await
        .expect("drop hive database");
}
