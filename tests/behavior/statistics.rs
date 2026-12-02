//! Table and partition column-statistics behavior against a real Hive
//! Metastore.

use std::time::{SystemTime, UNIX_EPOCH};

use hive_metastore::Error;
use hive_metastore::error::{ServerError, Unsupported};
use hive_metastore::model::{
    ColumnStatistics, ColumnStatisticsData, ColumnStatisticsDesc, ColumnStatisticsObj, FieldSchema,
    LongColumnStatsData, PartitionsStatsRequest, SerDeInfo, SetPartitionsStatsRequest,
    StorageDescriptor, Table, TableStatsRequest,
};

use crate::harness::{Config, TestDatabase, java};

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

fn engine_stats(
    db: &str,
    table: &str,
    engine: &str,
    num_nulls: i64,
    num_dvs: i64,
) -> ColumnStatistics {
    let mut stats = table_stats(db, table, num_nulls, num_dvs);
    stats.engine = Some(engine.to_owned());
    stats
}

fn assert_no_such_object(error: &Error) {
    assert!(
        matches!(
            error,
            Error::Server(ServerError::NoSuchObjectException { .. })
        ),
        "expected NoSuchObjectException, got {error}"
    );
}

fn assert_missing_stats(result: Result<hive_metastore::model::TableStatsResult, Error>) {
    match result {
        Ok(result) => assert!(result.table_stats.is_empty(), "unexpected stats"),
        Err(Error::Server(ServerError::NoSuchObjectException { .. })) => {}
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
        Err(Error::Server(ServerError::NoSuchObjectException { .. })) => {}
        Err(error) => panic!("unexpected error for missing partition stats: {error}"),
    }
}

fn long_branch(stats: &ColumnStatistics) -> &LongColumnStatsData {
    let branch = &stats.stats_obj[0].stats_data;
    branch.long_stats.as_ref().expect("long statistics branch")
}

async fn create_partition(config: &Config, db: &str, table: &str) -> Option<String> {
    if !config.require_capability("java_cross_client") {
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
        client
            .delete_table_column_statistics(&db, "events", "id", Some("hive"))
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
        let stats = engine_stats(&db, "events", engine, num_nulls, num_dvs);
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

    assert!(
        client
            .delete_table_column_statistics(&db, "events", "id", Some("hive"))
            .await
            .expect("delete hive stats"),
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
    let Error::Unsupported(Unsupported { .. }) = &error else {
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
async fn partition_column_statistics_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.hive_major < 3 {
        return;
    }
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
            .delete_partition_column_statistics(&db, "events", &partition, "id", Some("hive"))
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
