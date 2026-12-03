use std::hint::black_box;

use divan::Bencher;
use hive_metastore::WireLimits;
use hive_metastore::internals;
use hive_metastore::model::{FieldSchema, Partition, SerDeInfo, StorageDescriptor, Table};
use tokio::runtime::{Builder, Runtime};

fn main() {
    divan::main();
}

fn runtime() -> Runtime {
    Builder::new_current_thread()
        .build()
        .expect("build the benchmark runtime")
}

fn limits() -> WireLimits {
    WireLimits::default()
        .with_max_message_bytes(256 * 1024 * 1024)
        .with_max_field_bytes(64 * 1024 * 1024)
        .with_max_container_len(2_000_000)
        .with_max_allocated_bytes(256 * 1024 * 1024)
}

fn storage_descriptor(columns: usize, parameters: usize) -> StorageDescriptor {
    let columns: Vec<FieldSchema> = (0..columns)
        .map(|index| FieldSchema::new(format!("column_{index:04}"), "string"))
        .collect();
    let mut parameters = (0..parameters)
        .map(|index| (format!("sd.parameter.{index:04}"), "value".to_owned()))
        .collect::<std::collections::BTreeMap<_, _>>();
    parameters.insert("columns".to_owned(), columns.len().to_string());
    StorageDescriptor::builder()
        .columns(columns)
        .location("hdfs:///warehouse/analytics/events")
        .input_format("org.apache.hadoop.mapred.TextInputFormat")
        .output_format("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat")
        .num_buckets(64)
        .serde_info(SerDeInfo::new(
            "events",
            "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
        ))
        .bucket_columns(vec!["dt".to_owned(), "region".to_owned()])
        .parameters(parameters)
        .build()
}

fn partitions(count: usize) -> Vec<Partition> {
    (0..count)
        .map(|index| {
            Partition::builder(
                "analytics",
                "events",
                vec![format!("2026-{:02}-{:02}", index % 12 + 1, index % 28 + 1)],
            )
            .create_time(1_700_000_000 + index as i32)
            .last_access_time(1_700_100_000)
            .sd(storage_descriptor(8, 2))
            .parameter("partition.index", index.to_string())
            .parameter("partition.owner", "data-platform")
            .cat_name("hive")
            .write_id(index as i64)
            .is_stats_compliant(true)
            .build()
        })
        .collect()
}

fn wide_column_table(columns: usize) -> Table {
    Table::builder("analytics", "wide_events")
        .owner("data-platform")
        .create_time(1_700_000_000)
        .sd(storage_descriptor(columns, 0))
        .partition_keys(vec![
            FieldSchema::new("dt", "string"),
            FieldSchema::new("region", "string"),
        ])
        .table_type("EXTERNAL_TABLE")
        .cat_name("hive")
        .build()
}

fn parameter_map_table(parameters: usize) -> Table {
    let mut table = Table::builder("analytics", "parameter_heavy")
        .sd(storage_descriptor(2, 0))
        .build();
    table.parameters = (0..parameters)
        .map(|index| {
            (
                format!("table.parameter.{index:06}"),
                format!("value-{index:06}"),
            )
        })
        .collect();
    table
}

#[divan::bench]
fn encode_get_partitions_1k(bencher: Bencher) {
    let limits = limits();
    let reply = internals::prepare_get_partitions_reply(partitions(1_000));
    bencher.bench(|| {
        internals::encode_get_partitions_reply(black_box(&reply), limits)
            .expect("encode 1k partitions")
    });
}

#[divan::bench]
fn encode_get_partitions_10k(bencher: Bencher) {
    let limits = limits();
    let reply = internals::prepare_get_partitions_reply(partitions(10_000));
    bencher.bench(|| {
        internals::encode_get_partitions_reply(black_box(&reply), limits)
            .expect("encode 10k partitions")
    });
}

fn decode_partitions(bencher: Bencher, count: usize) {
    let limits = limits();
    let runtime = runtime();
    let reply = internals::prepare_get_partitions_reply(partitions(count));
    let payload = internals::encode_get_partitions_reply(&reply, limits).expect("encode reply");
    bencher.bench(|| {
        runtime
            .block_on(internals::decode_get_partitions_reply(
                black_box(&payload),
                limits,
            ))
            .expect("decode reply")
    });
}

#[divan::bench]
fn decode_get_partitions_1k(bencher: Bencher) {
    decode_partitions(bencher, 1_000);
}

#[divan::bench]
fn decode_get_partitions_10k(bencher: Bencher) {
    decode_partitions(bencher, 10_000);
}

#[divan::bench]
fn encode_wide_table(bencher: Bencher) {
    let limits = limits();
    let reply = internals::prepare_get_table_reply(wide_column_table(512));
    bencher.bench(|| {
        internals::encode_get_table_reply(black_box(&reply), limits).expect("encode wide table")
    });
}

fn decode_wide_table(bencher: Bencher, columns: usize) {
    let limits = limits();
    let runtime = runtime();
    let reply = internals::prepare_get_table_reply(wide_column_table(columns));
    let payload = internals::encode_get_table_reply(&reply, limits).expect("encode wide table");
    bencher.bench(|| {
        runtime
            .block_on(internals::decode_get_table_reply(
                black_box(&payload),
                limits,
            ))
            .expect("decode wide table")
    });
}

#[divan::bench]
fn decode_wide_table_512_columns(bencher: Bencher) {
    decode_wide_table(bencher, 512);
}

#[divan::bench]
fn encode_parameter_map_20k(bencher: Bencher) {
    let limits = limits();
    let reply = internals::prepare_get_table_reply(parameter_map_table(20_000));
    bencher.bench(|| {
        internals::encode_get_table_reply(black_box(&reply), limits).expect("encode parameter map")
    });
}

#[divan::bench]
fn decode_parameter_map_20k(bencher: Bencher) {
    let limits = limits();
    let runtime = runtime();
    let reply = internals::prepare_get_table_reply(parameter_map_table(20_000));
    let payload = internals::encode_get_table_reply(&reply, limits).expect("encode parameter map");
    bencher.bench(|| {
        runtime
            .block_on(internals::decode_get_table_reply(
                black_box(&payload),
                limits,
            ))
            .expect("decode parameter map")
    });
}
