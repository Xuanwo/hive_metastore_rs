//! Table and partition column-statistics behavior against a real Hive
//! Metastore.

use std::time::{SystemTime, UNIX_EPOCH};

use hive_metastore::DropDatabaseOptions;
use hive_metastore::Error;
use hive_metastore::error::{ServerError, Unsupported};
use hive_metastore::model::{
    Catalog, ColumnStatistics, ColumnStatisticsData, ColumnStatisticsDesc, ColumnStatisticsObj,
    FieldSchema, LongColumnStatsData, PartitionsStatsRequest, SerDeInfo, SetPartitionsStatsRequest,
    StorageDescriptor, Table, TableStatsRequest,
};

use crate::harness::{Config, TestDatabase, java};

/// Hive 3.1.3 on Derby can fail a cascade database drop while another
/// partition test is mutating the same metastore. Statistics scenarios are
/// independent; serialize them within this test binary.
static STATISTICS_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn now() -> i32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_secs() as i32
}

fn stats_table(db_name: &str, table_name: &str, partitioned: bool) -> Table {
    let location = format!("file:/tmp/hive_metastore_rs/{db_name}/{table_name}");
    let mut builder = Table::builder(db_name, table_name)
        .owner("hmrs-statistics")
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
            .num_buckets(0)
            .serde_info(SerDeInfo::new(
                "hmrs-stats-serde",
                "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
            ))
            .build())
        // Basic table statistics are ordinary parameters, not ColumnStatistics.
        .parameter("numRows", "1234")
        .parameter("totalSize", "5678")
        .parameter("EXTERNAL", "TRUE")
        .table_type("EXTERNAL_TABLE");
    if partitioned {
        builder = builder.partition_keys(vec![FieldSchema::new("dt", "string")]);
    }
    builder.build()
}

fn table_stats(db: &str, table: &str, num_nulls: i64, num_dvs: i64) -> ColumnStatistics {
    let mut data = LongColumnStatsData::new(num_nulls, num_dvs);
    data.low_value = Some(10);
    data.high_value = Some(90);
    ColumnStatistics::builder(ColumnStatisticsDesc::table(db, table))
        .stat(ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(data),
        ))
        .build()
}

fn partition_stats(
    db: &str,
    table: &str,
    partition: &str,
    num_nulls: i64,
    num_dvs: i64,
) -> ColumnStatistics {
    let mut data = LongColumnStatsData::new(num_nulls, num_dvs);
    data.low_value = Some(1);
    data.high_value = Some(9);
    ColumnStatistics::builder(ColumnStatisticsDesc::partition(db, table, partition))
        .stat(ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(data),
        ))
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

fn assert_missing_stats(result: Result<hive_metastore::model::TableStatsResult, Error>) {
    match result {
        Ok(result) => assert!(result.table_stats.is_empty(), "unexpected stats"),
        Err(error)
            if matches!(
                error.server_error(),
                Some(ServerError::NoSuchObjectException { .. })
            ) => {}
        Err(error) => panic!("unexpected error for missing stats: {error}"),
    }
}

fn assert_missing_partition_stats(
    result: Result<hive_metastore::model::PartitionsStatsResult, Error>,
) {
    match result {
        Ok(result) => {
            assert!(
                result.part_stats.values().all(Vec::is_empty),
                "unexpected partition stats"
            );
        }
        Err(error)
            if matches!(
                error.server_error(),
                Some(ServerError::NoSuchObjectException { .. })
            ) => {}
        Err(error) => panic!("unexpected error for missing partition stats: {error}"),
    }
}

fn long_branch(stats: &ColumnStatistics) -> &LongColumnStatsData {
    let branch = &stats.stats_obj[0].stats_data;
    branch.long_stats.as_ref().expect("long statistics branch")
}

async fn create_partition(config: &Config, db: &str, table: &str) -> Option<String> {
    // The default-catalog scope runs the statistics target without Java, so
    // partition scenarios skip instead of failing the declared scope. Full
    // Hive 3/4 jobs provide the fixture and exercise them.
    if !config.has_capability("java_cross_client") {
        return None;
    }
    let output = java::run(config, "create_partition", db, table)
        .await
        .unwrap_or_else(|error| panic!("Java failed to create partition: {error}"));
    let partition = output
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("PARTITION_OK "))
        .unwrap_or_else(|| panic!("unexpected Java partition output: {output}"));
    Some(partition.to_owned())
}

#[tokio::test]
async fn table_column_statistics_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.hive_major < 3 {
        return;
    }
    let _guard = STATISTICS_TEST_LOCK.lock().await;
    let database = TestDatabase::create(&config, "stats")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    let table = stats_table(&db, "events", false);
    client.create_table(&table).await.expect("create table");

    let stats = table_stats(&db, "events", 3, 2);
    assert!(
        client
            .update_table_column_statistics(&stats)
            .await
            .expect("legacy table stats update"),
        "Hive must report a completed update"
    );

    let read = client
        .get_table_column_statistics(&db, "events", "id")
        .await
        .expect("legacy table stats read");
    assert!(read.stats_desc.is_tbl_level);
    assert_eq!(read.stats_desc.db_name, db);
    assert_eq!(read.stats_desc.table_name, "events");
    assert_eq!(read.stats_desc.part_name, None);
    assert_eq!(long_branch(&read), long_branch(&stats));

    let request = TableStatsRequest::new(&db, "events", vec!["id".to_owned()]);
    let result = client
        .get_table_statistics(&request)
        .await
        .expect("table stats batch read");
    assert_eq!(result.table_stats.len(), 1);
    assert_eq!(result.table_stats[0].col_name, "id");
    assert_eq!(
        result.table_stats[0]
            .stats_data
            .long_stats
            .as_ref()
            .unwrap(),
        long_branch(&stats)
    );

    // Basic statistics remain table parameters; they are not replaced by the
    // typed column statistics record.
    let table_after = client.get_table(&db, "events").await.expect("get table");
    assert_eq!(
        table_after.parameters.get("numRows"),
        Some(&"1234".to_owned())
    );
    assert_eq!(
        table_after.parameters.get("totalSize"),
        Some(&"5678".to_owned())
    );
    assert!(
        table_after.parameters.contains_key("COLUMN_STATS_ACCURATE"),
        "Hive updates its COLUMN_STATS_ACCURATE bookkeeping parameter separately"
    );

    assert!(
        client
            .delete_table_column_statistics(&db, "events", "id", None)
            .await
            .expect("delete table stats"),
        "Hive must report a completed delete"
    );
    assert_no_such_object(
        &client
            .get_table_column_statistics(&db, "events", "id")
            .await
            .expect_err("deleted stats must be gone"),
    );
    assert_missing_stats(
        client
            .get_table_statistics(&TableStatsRequest::new(
                &db,
                "events",
                vec!["id".to_owned()],
            ))
            .await,
    );
    assert_no_such_object(
        &client
            .delete_table_column_statistics(&db, "events", "id", None)
            .await
            .expect_err("deleting missing stats must fail"),
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn hive4_table_column_statistics_engine_isolation() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.hive_major < 4 {
        return;
    }
    let _guard = STATISTICS_TEST_LOCK.lock().await;
    let database = TestDatabase::create(&config, "stats4")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    client
        .create_table(&stats_table(&db, "events", false))
        .await
        .expect("create table");

    for (engine, num_nulls, num_dvs) in [("hive", 3, 2), ("spark", 7, 5)] {
        // Only the request-level builder selects the engine. The inner
        // ColumnStatistics deliberately omits it, so a client that forwards
        // only the outer field would overwrite the hive row.
        let stats = table_stats(&db, "events", num_nulls, num_dvs);
        let request = SetPartitionsStatsRequest::new(stats).engine(engine);
        assert!(
            client
                .update_table_column_statistics_req(&request)
                .await
                .expect("transactional table stats update"),
            "Hive must report a completed update"
        );
    }

    for (engine, num_nulls, num_dvs) in [("hive", 3, 2), ("spark", 7, 5)] {
        let request = TableStatsRequest::new(&db, "events", vec!["id".to_owned()]).engine(engine);
        let result = client
            .get_table_statistics(&request)
            .await
            .expect("read engine-specific stats");
        assert_eq!(result.table_stats.len(), 1);
        let stats = result.table_stats[0]
            .stats_data
            .long_stats
            .as_ref()
            .expect("long statistics branch");
        assert_eq!(stats.num_nulls, num_nulls);
        assert_eq!(stats.num_dvs, num_dvs);
    }

    // The legacy read is the Hive 4 "hive" engine view.
    let legacy = client
        .get_table_column_statistics(&db, "events", "id")
        .await
        .expect("legacy read");
    assert_eq!(long_branch(&legacy).num_nulls, 3);

    // With two engine rows, Hive's unscoped delete cannot uniquely identify
    // one row. It must fail rather than delete either row.
    match client
        .delete_table_column_statistics(&db, "events", "id", None)
        .await
    {
        Ok(deleted) => assert!(!deleted, "ambiguous delete must not report success"),
        Err(error) if error.is_server() => {}
        Err(error) => panic!("unexpected ambiguous delete error: {error}"),
    }
    assert_eq!(
        long_branch(
            &client
                .get_table_column_statistics(&db, "events", "id")
                .await
                .expect("hive stats must survive an ambiguous delete")
        )
        .num_nulls,
        3
    );
    let spark = client
        .get_table_statistics(
            &TableStatsRequest::new(&db, "events", vec!["id".to_owned()]).engine("spark"),
        )
        .await
        .expect("spark stats must survive an ambiguous delete");
    assert_eq!(
        spark.table_stats[0]
            .stats_data
            .long_stats
            .as_ref()
            .expect("long statistics branch")
            .num_nulls,
        7
    );

    assert!(
        client
            .delete_table_column_statistics(&db, "events", "id", Some("spark"))
            .await
            .expect("delete spark stats"),
        "Hive must report a completed delete"
    );
    let spark = client
        .get_table_statistics(
            &TableStatsRequest::new(&db, "events", vec!["id".to_owned()]).engine("spark"),
        )
        .await
        .expect("read deleted engine stats");
    assert!(spark.table_stats.is_empty(), "spark stats must be gone");
    assert_eq!(
        long_branch(
            &client
                .get_table_column_statistics(&db, "events", "id")
                .await
                .expect("hive stats must remain")
        )
        .num_nulls,
        3
    );

    // With one remaining row, an omitted engine is unambiguous and deletes
    // that row.
    assert!(
        client
            .delete_table_column_statistics(&db, "events", "id", None)
            .await
            .expect("delete the sole hive stats row"),
        "Hive must report a completed delete"
    );
    assert_no_such_object(
        &client
            .get_table_column_statistics(&db, "events", "id")
            .await
            .expect_err("all table stats must be gone"),
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn transactional_stats_update_is_unsupported_on_hive3() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.hive_major >= 4 {
        return;
    }
    if config.hive_major < 3 {
        return;
    }
    let _guard = STATISTICS_TEST_LOCK.lock().await;
    let database = TestDatabase::create(&config, "stats3")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    client
        .create_table(&stats_table(&db, "events", false))
        .await
        .expect("create table");

    let request = SetPartitionsStatsRequest::new(table_stats(&db, "events", 1, 1))
        .write_id(7)
        .valid_write_id_list("1:1:");
    let error = client
        .update_table_column_statistics_req(&request)
        .await
        .expect_err("Hive 3 has no transactional stats update RPC");
    let Some(Unsupported { .. }) = error.unsupported() else {
        panic!("expected Unsupported, got {error}");
    };
    assert_no_such_object(
        &client
            .get_table_column_statistics(&db, "events", "id")
            .await
            .expect_err("a rejected update must not write stats"),
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn hive3_rejects_engine_and_snapshot_scoped_statistics() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.hive_major >= 4 {
        return;
    }
    if config.hive_major < 3 {
        return;
    }
    let _guard = STATISTICS_TEST_LOCK.lock().await;
    let database = TestDatabase::create(&config, "stats3scope")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    client
        .create_table(&stats_table(&db, "events", true))
        .await
        .expect("create partitioned table");
    let Some(partition) = create_partition(&config, &db, "events").await else {
        database.cleanup().await.expect("drop database");
        return;
    };

    let stats = partition_stats(&db, "events", &partition, 4, 3);
    client
        .update_partition_column_statistics(&stats)
        .await
        .expect("legacy partition update");

    let engine_read = client
        .get_table_statistics(
            &TableStatsRequest::new(&db, "events", vec!["id".to_owned()]).engine("spark"),
        )
        .await
        .expect_err("Hive 3 must reject an engine-scoped table read");
    assert!(engine_read.is_unsupported(), "got {engine_read}");

    let snapshot_read = client
        .get_partitions_statistics(
            &PartitionsStatsRequest::new(
                &db,
                "events",
                vec!["id".to_owned()],
                vec![partition.clone()],
            )
            .valid_write_id_list("1:1:"),
        )
        .await
        .expect_err("Hive 3 must reject a snapshot-scoped partition read");
    assert!(snapshot_read.is_unsupported(), "got {snapshot_read}");

    let engine_update = client
        .update_partition_column_statistics(&{
            let mut stats = partition_stats(&db, "events", &partition, 5, 4);
            stats.engine = Some("spark".to_owned());
            stats
        })
        .await
        .expect_err("Hive 3 must reject an engine-scoped legacy update");
    assert!(engine_update.is_unsupported(), "got {engine_update}");

    let scoped_delete = client
        .delete_partition_column_statistics(&db, "events", &partition, "id", Some("spark"))
        .await
        .expect_err("Hive 3 must reject an engine-scoped delete");
    assert!(scoped_delete.is_unsupported(), "got {scoped_delete}");
    assert_eq!(
        long_branch(
            &client
                .get_partition_column_statistics(&db, "events", &partition, "id")
                .await
                .expect("the rejected delete must preserve stats")
        )
        .num_nulls,
        4
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn partition_column_statistics_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.hive_major < 3 {
        return;
    }
    let _guard = STATISTICS_TEST_LOCK.lock().await;
    let database = TestDatabase::create(&config, "pstats")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    client
        .create_table(&stats_table(&db, "events", true))
        .await
        .expect("create partitioned table");
    let Some(partition) = create_partition(&config, &db, "events").await else {
        database.cleanup().await.expect("drop database");
        return;
    };

    let stats = partition_stats(&db, "events", &partition, 4, 3);
    assert!(
        client
            .update_partition_column_statistics(&stats)
            .await
            .expect("legacy partition stats update"),
        "Hive must report a completed update"
    );

    let read = client
        .get_partition_column_statistics(&db, "events", &partition, "id")
        .await
        .expect("legacy partition stats read");
    assert!(!read.stats_desc.is_tbl_level);
    assert_eq!(read.stats_desc.db_name, db);
    assert_eq!(read.stats_desc.table_name, "events");
    assert_eq!(
        read.stats_desc.part_name.as_deref(),
        Some(partition.as_str())
    );
    assert_eq!(long_branch(&read), long_branch(&stats));

    let result = client
        .get_partitions_statistics(&PartitionsStatsRequest::new(
            &db,
            "events",
            vec!["id".to_owned()],
            vec![partition.clone()],
        ))
        .await
        .expect("partition stats batch read");
    let objects = result
        .part_stats
        .get(&partition)
        .expect("stats for the created partition");
    assert_eq!(objects.len(), 1);
    assert_eq!(
        objects[0].stats_data.long_stats.as_ref().unwrap(),
        long_branch(&stats)
    );

    assert!(
        client
            .delete_partition_column_statistics(&db, "events", &partition, "id", None)
            .await
            .expect("delete partition stats"),
        "Hive must report a completed delete"
    );
    assert_no_such_object(
        &client
            .get_partition_column_statistics(&db, "events", &partition, "id")
            .await
            .expect_err("deleted partition stats must be gone"),
    );
    assert_missing_partition_stats(
        client
            .get_partitions_statistics(&PartitionsStatsRequest::new(
                &db,
                "events",
                vec!["id".to_owned()],
                vec![partition.clone()],
            ))
            .await,
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn hive4_partition_column_statistics_engine_isolation() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.hive_major < 4 {
        return;
    }
    let _guard = STATISTICS_TEST_LOCK.lock().await;
    let database = TestDatabase::create(&config, "pstats4")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    client
        .create_table(&stats_table(&db, "events", true))
        .await
        .expect("create partitioned table");
    let Some(partition) = create_partition(&config, &db, "events").await else {
        database.cleanup().await.expect("drop database");
        return;
    };

    for (engine, num_nulls, num_dvs) in [("hive", 4, 3), ("spark", 8, 6)] {
        let mut stats = partition_stats(&db, "events", &partition, num_nulls, num_dvs);
        stats.engine = Some(engine.to_owned());
        assert!(
            client
                .update_partition_column_statistics_req(&SetPartitionsStatsRequest::new(stats))
                .await
                .expect("transactional partition stats update"),
            "Hive must report a completed update"
        );
    }

    for (engine, num_nulls, num_dvs) in [("hive", 4, 3), ("spark", 8, 6)] {
        let request = PartitionsStatsRequest::new(
            &db,
            "events",
            vec!["id".to_owned()],
            vec![partition.clone()],
        )
        .engine(engine);
        let result = client
            .get_partitions_statistics(&request)
            .await
            .expect("read engine-specific partition stats");
        let stats = result
            .part_stats
            .get(&partition)
            .expect("stats for the created partition")[0]
            .stats_data
            .long_stats
            .as_ref()
            .expect("long statistics branch");
        assert_eq!(stats.num_nulls, num_nulls);
        assert_eq!(stats.num_dvs, num_dvs);
    }

    assert!(
        client
            .delete_partition_column_statistics(&db, "events", &partition, "id", Some("spark"),)
            .await
            .expect("delete spark partition stats"),
        "Hive must report a completed delete"
    );
    let spark = client
        .get_partitions_statistics(
            &PartitionsStatsRequest::new(
                &db,
                "events",
                vec!["id".to_owned()],
                vec![partition.clone()],
            )
            .engine("spark"),
        )
        .await
        .expect("read deleted partition engine stats");
    assert!(
        spark
            .part_stats
            .get(&partition)
            .is_none_or(|stats| stats.is_empty()),
        "spark partition stats must be gone"
    );
    assert_eq!(
        long_branch(
            &client
                .get_partition_column_statistics(&db, "events", &partition, "id")
                .await
                .expect("hive partition stats must remain")
        )
        .num_nulls,
        4
    );

    assert!(
        client
            .delete_partition_column_statistics(&db, "events", &partition, "id", Some("hive"),)
            .await
            .expect("delete hive partition stats"),
        "Hive must report a completed delete"
    );
    assert_no_such_object(
        &client
            .get_partition_column_statistics(&db, "events", &partition, "id")
            .await
            .expect_err("all partition stats must be gone"),
    );

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn hive2_3_rejects_explicit_catalog_statistics_without_touching_default() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.has_capability("catalog_unsupported") {
        return;
    }
    let _guard = STATISTICS_TEST_LOCK.lock().await;
    let database = TestDatabase::create(&config, "statscat23")
        .await
        .expect("create database");
    let client = database.client().clone();
    let db = database.name().to_owned();
    client
        .create_table(&stats_table(&db, "events", false))
        .await
        .expect("create table");
    let stats = table_stats(&db, "events", 3, 2);
    client
        .update_table_column_statistics(&stats)
        .await
        .expect("default-catalog stats update");

    let mut explicit_update = table_stats(&db, "events", 9, 9);
    explicit_update.stats_desc.cat_name = Some("other_catalog".to_owned());
    let error = client
        .update_table_column_statistics(&explicit_update)
        .await
        .expect_err("Hive 2.3 must not write an explicit catalog");
    assert!(error.is_unsupported(), "got {error}");

    let error = client
        .catalog("other_catalog")
        .expect("catalog handle")
        .get_table_column_statistics(&db, "events", "id")
        .await
        .expect_err("Hive 2.3 must not read an explicit catalog");
    assert!(error.is_unsupported(), "got {error}");

    let error = client
        .get_table_statistics(
            &TableStatsRequest::new(&db, "events", vec!["id".to_owned()]).cat_name("other_catalog"),
        )
        .await
        .expect_err("Hive 2.3 must not read a catalog-scoped request");
    assert!(error.is_unsupported(), "got {error}");

    let error = client
        .catalog("other_catalog")
        .expect("catalog handle")
        .delete_table_column_statistics(&db, "events", "id", None)
        .await
        .expect_err("Hive 2.3 must not delete in an explicit catalog");
    assert!(error.is_unsupported(), "got {error}");

    let read = client
        .get_table_column_statistics(&db, "events", "id")
        .await
        .expect("default stats must survive rejected catalog calls");
    assert_eq!(long_branch(&read).num_nulls, 3);

    database.cleanup().await.expect("drop database");
}

#[tokio::test]
async fn statistics_are_isolated_between_catalogs() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.has_capability("catalog_crud") {
        return;
    }
    let _guard = STATISTICS_TEST_LOCK.lock().await;
    let client = config.client();
    let catalog_a = crate::harness::unique_name("statscat_a");
    let catalog_b = crate::harness::unique_name("statscat_b");
    let db = crate::harness::unique_name("shared_stats_db");

    for (catalog, marker) in [(&catalog_a, "A"), (&catalog_b, "B")] {
        client
            .create_catalog(
                &Catalog::builder(catalog.clone())
                    .description(format!("statistics catalog {marker}"))
                    .location_uri(format!("file:/tmp/hive_metastore_rs/{catalog}"))
                    .build(),
            )
            .await
            .expect("create catalog");
        client
            .catalog(catalog)
            .expect("catalog handle")
            .create_database(
                &hive_metastore::model::Database::builder(db.clone())
                    .description(format!("statistics database {marker}"))
                    .location_uri(format!("file:/tmp/hive_metastore_rs/{catalog}/{db}"))
                    .parameter("stats.catalog.marker", marker)
                    .build(),
            )
            .await
            .expect("create database in catalog");
        client
            .catalog(catalog)
            .expect("catalog handle")
            .create_table(&stats_table(&db, "events", false))
            .await
            .expect("create table in catalog");
    }

    for (catalog, num_nulls, num_dvs) in [(&catalog_a, 3, 2), (&catalog_b, 7, 5)] {
        let mut stats = table_stats(&db, "events", num_nulls, num_dvs);
        stats.stats_desc.cat_name = Some(catalog.clone());
        client
            .update_table_column_statistics(&stats)
            .await
            .expect("catalog-scoped statistics update");
    }

    for (catalog, num_nulls, num_dvs) in [(&catalog_a, 3, 2), (&catalog_b, 7, 5)] {
        let read = client
            .get_table_statistics(
                &TableStatsRequest::new(&db, "events", vec!["id".to_owned()])
                    .cat_name(catalog.clone()),
            )
            .await
            .expect("catalog-scoped statistics read");
        let stats = read.table_stats[0]
            .stats_data
            .long_stats
            .as_ref()
            .expect("long statistics branch");
        assert_eq!(stats.num_nulls, num_nulls);
        assert_eq!(stats.num_dvs, num_dvs);
        let legacy = client
            .catalog(catalog)
            .expect("catalog handle")
            .get_table_column_statistics(&db, "events", "id")
            .await
            .expect("legacy catalog-scoped read");
        assert_eq!(long_branch(&legacy).num_nulls, num_nulls);
    }

    // A scoped handle adds its catalog to an update that omits one, and the
    // other catalog must not see the result.
    let filled = table_stats(&db, "events", 11, 4);
    assert!(filled.stats_desc.cat_name.is_none());
    client
        .catalog(&catalog_a)
        .expect("catalog handle")
        .update_table_column_statistics(&filled)
        .await
        .expect("scoped update fills an omitted catalog");
    assert_eq!(
        long_branch(
            &client
                .catalog(&catalog_a)
                .expect("catalog handle")
                .get_table_column_statistics(&db, "events", "id")
                .await
                .expect("read the filled statistics")
        )
        .num_nulls,
        11
    );
    assert_eq!(
        long_branch(
            &client
                .catalog(&catalog_b)
                .expect("catalog handle")
                .get_table_column_statistics(&db, "events", "id")
                .await
                .expect("catalog B statistics must not change")
        )
        .num_nulls,
        7
    );

    assert!(
        client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .delete_table_column_statistics(&db, "events", "id", None)
            .await
            .expect("catalog-scoped delete"),
        "Hive must report a completed delete"
    );
    assert_no_such_object(
        &client
            .catalog(&catalog_a)
            .expect("catalog handle")
            .get_table_column_statistics(&db, "events", "id")
            .await
            .expect_err("catalog A stats must be gone"),
    );
    assert_eq!(
        long_branch(
            &client
                .catalog(&catalog_b)
                .expect("catalog handle")
                .get_table_column_statistics(&db, "events", "id")
                .await
                .expect("catalog B stats must remain")
        )
        .num_nulls,
        7
    );

    for catalog in [&catalog_a, &catalog_b] {
        client
            .catalog(catalog)
            .expect("catalog handle")
            .drop_table(&db, "events", false)
            .await
            .expect("drop table in catalog");
        client
            .catalog(catalog)
            .expect("catalog handle")
            .drop_database(&db, DropDatabaseOptions::new().cascade(true))
            .await
            .expect("drop database in catalog");
        client.drop_catalog(catalog).await.expect("drop catalog");
    }
}
