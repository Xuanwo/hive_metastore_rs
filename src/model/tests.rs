use std::collections::BTreeMap;

use crate::model::{
    AlterTableRequest, Catalog, DEFAULT_CATALOG_NAME, Database, DatabaseType, FieldSchema, Order,
    Partition, PrincipalType, SerDeInfo, StorageDescriptor, Table,
};
use crate::wire::{
    AllocationBudget, TBinaryEncoder, ThriftValue, WireConfig, WireReader, WireType,
};

fn config() -> WireConfig {
    WireConfig::default()
}

fn encode<T: ThriftValue>(value: &T) -> Vec<u8> {
    let mut encoder = TBinaryEncoder::new(config());
    value.encode(&mut encoder).expect("encode model");
    encoder.into_bytes()
}

fn encode_value<T: ThriftValue>(value: &T) -> Vec<u8> {
    encode(value)
}

async fn decode<T: ThriftValue>(bytes: &[u8]) -> T {
    let config = config();
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    Box::pin(T::decode(&mut reader))
        .await
        .expect("decode model")
}

fn storage_descriptor() -> StorageDescriptor {
    StorageDescriptor::builder()
        .columns(vec![
            FieldSchema::new("id", "bigint"),
            FieldSchema::new("data", "string"),
        ])
        .location("file:/tmp/table")
        .input_format("org.apache.hadoop.mapred.TextInputFormat")
        .output_format("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat")
        .num_buckets(4)
        .serde_info(SerDeInfo::new(
            "table",
            "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
        ))
        .bucket_columns(vec!["id".to_owned()])
        .sort_columns(vec![Order::new("id", 1)])
        .parameter("sd.param", "sd-value")
        .build()
}

fn table() -> Table {
    Table::builder("analytics", "events")
        .owner("data-platform")
        .create_time(1_700_000_000)
        .last_access_time(0)
        .retention(1234)
        .sd(storage_descriptor())
        .partition_keys(vec![FieldSchema::new("dt", "string")])
        .parameter("table.param", "table-value")
        .table_type("EXTERNAL_TABLE")
        .temporary(false)
        .rewrite_enabled(false)
        .cat_name("hive")
        .owner_type(PrincipalType::USER)
        .write_id(-1)
        .id(42)
        .transaction_id(7)
        .build()
}

fn partition() -> Partition {
    Partition::builder("analytics", "events", vec!["2026-12-02".to_owned()])
        .create_time(1_700_000_100)
        .last_access_time(0)
        .sd(storage_descriptor())
        .parameter("partition.param", "partition-value")
        .cat_name("hive")
        .write_id(-1)
        .is_stats_compliant(false)
        .build()
}

#[tokio::test]
async fn database_keeps_optional_presence() {
    let database = Database::builder("analytics")
        .description("analytics data")
        .location_uri("file:/tmp/analytics")
        .parameter("owner", "data-platform")
        .owner_name("alice")
        .owner_type(PrincipalType::USER)
        .catalog_name("hive")
        .create_time(0)
        .database_type(DatabaseType::NATIVE)
        .build();

    let decoded: Database = decode(&encode(&database)).await;
    assert_eq!(decoded, database);
    assert_eq!(decoded.create_time, Some(0));
    assert_eq!(decoded.owner_type, Some(PrincipalType::USER));
}

#[tokio::test]
async fn database_unknown_field_survives_parameter_mutation() {
    let mut database = Database::builder("analytics")
        .location_uri("file:/tmp/analytics")
        .build();
    let future_value = encode_value(&"future database field".to_owned());
    database
        .unknown_fields
        .insert(99, WireType::String, future_value.clone())
        .expect("retain unknown field");

    let mut decoded: Database = decode(&encode(&database)).await;
    assert_eq!(
        decoded.unknown_fields().get(99).unwrap().ty(),
        WireType::String
    );
    decoded
        .parameters
        .insert("rust.mutated".to_owned(), "true".to_owned());

    let roundtrip: Database = decode(&encode(&decoded)).await;
    assert_eq!(roundtrip.parameters.get("rust.mutated").unwrap(), "true");
    assert_eq!(
        roundtrip.unknown_fields().get(99).unwrap().bytes(),
        future_value.as_slice()
    );
}

#[tokio::test]
async fn table_keeps_nested_unknown_fields_and_optional_bool() {
    let mut table = table();
    let mut descriptor = table.sd.clone();
    let future_descriptor_value = encode_value(&42_i32);
    descriptor
        .unknown_fields
        .insert(99, WireType::I32, future_descriptor_value.clone())
        .expect("retain unknown descriptor field");
    table.sd = descriptor;

    let future_table_value = encode_value(&vec!["future".to_owned()]);
    table
        .unknown_fields
        .insert(23, WireType::List, future_table_value.clone())
        .expect("retain unknown table field");

    let mut decoded: Table = decode(&encode(&table)).await;
    assert_eq!(decoded.temporary, Some(false));
    assert_eq!(decoded.owner_type, Some(PrincipalType::USER));
    assert_eq!(decoded.write_id, Some(-1));
    assert_eq!(
        decoded.sd.unknown_fields().get(99).unwrap().bytes(),
        future_descriptor_value.as_slice()
    );
    assert_eq!(
        decoded.unknown_fields().get(23).unwrap().bytes(),
        future_table_value.as_slice()
    );

    decoded
        .parameters
        .insert("rust.mutated".to_owned(), "true".to_owned());
    let roundtrip: Table = decode(&encode(&decoded)).await;
    assert_eq!(roundtrip.parameters.get("rust.mutated").unwrap(), "true");
    assert_eq!(roundtrip.temporary, Some(false));
    assert_eq!(
        roundtrip.sd.unknown_fields().get(99).unwrap().bytes(),
        future_descriptor_value.as_slice()
    );
    assert_eq!(
        roundtrip.unknown_fields().get(23).unwrap().bytes(),
        future_table_value.as_slice()
    );
}

#[tokio::test]
async fn table_optional_bool_presence_is_not_collapsed() {
    let unset = Table::builder("analytics", "events").build();
    let explicit_false = Table::builder("analytics", "events")
        .temporary(false)
        .build();

    let unset_bytes = encode(&unset);
    let explicit_bytes = encode(&explicit_false);
    assert_ne!(unset_bytes, explicit_bytes);

    let decoded_unset: Table = decode(&unset_bytes).await;
    let decoded_explicit: Table = decode(&explicit_bytes).await;
    assert_eq!(decoded_unset.temporary, None);
    assert_eq!(decoded_explicit.temporary, Some(false));
}

#[tokio::test]
async fn table_cat_name_does_not_reinterpret_hive2_field_16() {
    let mut table = table();
    table.cat_name = Some("catalog".to_owned());
    let hive3_cat_name = encode_value(&"hive".to_owned());
    table
        .unknown_fields
        .insert(16, WireType::String, hive3_cat_name.clone())
        .expect("retain Hive 2.3 catName");

    let decoded: Table = decode(&encode(&table)).await;
    assert_eq!(decoded.cat_name.as_deref(), Some("catalog"));
    assert_eq!(
        decoded.unknown_fields().get(16).unwrap().bytes(),
        hive3_cat_name.as_slice()
    );

    let roundtrip: Table = decode(&encode(&decoded)).await;
    assert_eq!(roundtrip.cat_name.as_deref(), Some("catalog"));
    assert!(roundtrip.unknown_fields().get(16).is_some());
}

#[tokio::test]
async fn alter_request_keeps_expected_parameter() {
    let request = AlterTableRequest::builder("analytics", "events", table())
        .expected_parameter("table.param", "old-value")
        .build();
    let decoded: AlterTableRequest = decode(&encode(&request)).await;
    assert_eq!(
        decoded.expected_parameter_key.as_deref(),
        Some("table.param")
    );
    assert_eq!(
        decoded.expected_parameter_value.as_deref(),
        Some("old-value")
    );
    assert!(decoded.has_expected_parameter());
    assert_eq!(decoded.table.table_name, "events");
}

#[tokio::test]
async fn map_duplicate_keys_keep_last_value_and_std_collection_api_works() {
    let map: BTreeMap<String, String> = [
        ("a".to_owned(), "one".to_owned()),
        ("a".to_owned(), "two".to_owned()),
        ("b".to_owned(), "three".to_owned()),
    ]
    .into_iter()
    .collect();
    assert_eq!(map.get("a").unwrap(), "two");
    assert_eq!(map.len(), 2);
    assert_eq!(
        map.keys().map(String::as_str).collect::<Vec<_>>(),
        ["a", "b"]
    );

    let database = Database::builder("analytics")
        .parameters(map)
        .location_uri("file:/tmp/analytics")
        .build();
    let mut database: Database = decode(&encode(&database)).await;
    database
        .parameters
        .entry("a".to_owned())
        .and_modify(|value| value.push_str("-mutated"));
    database
        .parameters
        .get_mut("b")
        .expect("existing parameter")
        .push_str("-mutated");
    database.parameters.extend([
        ("c".to_owned(), "four".to_owned()),
        ("d".to_owned(), "five".to_owned()),
    ]);

    let roundtrip: Database = decode(&encode(&database)).await;
    assert_eq!(
        roundtrip.parameters.get("a").map(String::as_str),
        Some("two-mutated")
    );
    assert_eq!(
        roundtrip.parameters.get("b").map(String::as_str),
        Some("three-mutated")
    );
    assert_eq!(
        roundtrip.parameters.get("c").map(String::as_str),
        Some("four")
    );
    assert_eq!(
        roundtrip.parameters.get("d").map(String::as_str),
        Some("five")
    );
    assert_eq!(
        roundtrip
            .parameters
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["a", "b", "c", "d"]
    );

    database.parameters.clear();
    assert!(database.parameters.is_empty());
}

#[tokio::test]
async fn field_schema_comment_presence_survives_table_mutation() {
    let mut table = table();
    table.sd.columns = vec![
        FieldSchema::new("id", "bigint"),
        FieldSchema {
            comment: Some("kept".to_owned()),
            ..FieldSchema::new("data", "string")
        },
    ];
    table
        .parameters
        .insert("before".to_owned(), "value".to_owned());

    let mut decoded: Table = decode(&encode(&table)).await;
    assert_eq!(decoded.sd.columns[0].comment, None);
    assert_eq!(decoded.sd.columns[1].comment.as_deref(), Some("kept"));

    decoded
        .parameters
        .insert("after".to_owned(), "value".to_owned());
    let roundtrip: Table = decode(&encode(&decoded)).await;
    assert_eq!(roundtrip.sd.columns[0].comment, None);
    assert_eq!(roundtrip.sd.columns[1].comment.as_deref(), Some("kept"));
}

#[tokio::test]
async fn table_view_text_presence_survives_table_mutation() {
    let mut table = table();
    assert_eq!(table.view_original_text, None);
    assert_eq!(table.view_expanded_text, None);

    table.view_original_text = Some(String::new());
    let mut decoded: Table = decode(&encode(&table)).await;
    assert_eq!(decoded.view_original_text.as_deref(), Some(""));
    assert_eq!(decoded.view_expanded_text, None);

    decoded
        .parameters
        .insert("after".to_owned(), "value".to_owned());
    let roundtrip: Table = decode(&encode(&decoded)).await;
    assert_eq!(roundtrip.view_original_text.as_deref(), Some(""));
    assert_eq!(roundtrip.view_expanded_text, None);
}

#[tokio::test]
async fn database_description_presence_survives_parameter_mutation() {
    let mut database = Database::builder("analytics")
        .location_uri("file:/tmp/analytics")
        .build();
    assert_eq!(database.description, None);

    let mut decoded: Database = decode(&encode(&database)).await;
    assert_eq!(decoded.description, None);
    decoded
        .parameters
        .insert("after".to_owned(), "value".to_owned());
    let roundtrip: Database = decode(&encode(&decoded)).await;
    assert_eq!(roundtrip.description, None);

    database.description = Some(String::new());
    let explicit: Database = decode(&encode(&database)).await;
    assert_eq!(explicit.description.as_deref(), Some(""));
}

#[tokio::test]
async fn catalog_keeps_optional_fields_and_unknown_bytes() {
    let mut catalog = Catalog::builder("analytics")
        .description("analytics catalog")
        .location_uri("file:/tmp/analytics-catalog")
        .create_time(1_700_000_000)
        .build();
    let future_value = encode_value(&"future catalog field".to_owned());
    catalog
        .unknown_fields
        .insert(99, WireType::String, future_value.clone())
        .expect("retain unknown catalog field");

    let decoded: Catalog = decode(&encode(&catalog)).await;
    assert_eq!(decoded, catalog);
    assert_eq!(decoded.create_time, Some(1_700_000_000));
    assert_eq!(
        decoded.unknown_fields().get(99).unwrap().bytes(),
        future_value.as_slice()
    );
    assert_eq!(DEFAULT_CATALOG_NAME, "hive");
}

#[tokio::test]
async fn partition_keeps_optional_presence_and_nested_unknown_fields() {
    let mut partition = partition();
    let future_statistics = encode_value(&vec!["future statistics".to_owned()]);
    partition
        .unknown_fields
        .insert(12, WireType::List, future_statistics.clone())
        .expect("retain future colStats field");
    let future_descriptor_value = encode_value(&42_i32);
    partition
        .sd
        .unknown_fields
        .insert(99, WireType::I32, future_descriptor_value.clone())
        .expect("retain unknown descriptor field");

    let mut decoded: Partition = decode(&encode(&partition)).await;
    assert_eq!(decoded.cat_name.as_deref(), Some("hive"));
    assert_eq!(decoded.write_id, Some(-1));
    assert_eq!(decoded.is_stats_compliant, Some(false));
    assert_eq!(
        decoded.unknown_fields().get(12).unwrap().bytes(),
        future_statistics.as_slice()
    );
    assert_eq!(
        decoded.sd.unknown_fields().get(99).unwrap().bytes(),
        future_descriptor_value.as_slice()
    );

    decoded
        .parameters
        .insert("rust.mutated".to_owned(), "true".to_owned());
    let roundtrip: Partition = decode(&encode(&decoded)).await;
    assert_eq!(roundtrip.parameters.get("rust.mutated").unwrap(), "true");
    assert_eq!(roundtrip.cat_name.as_deref(), Some("hive"));
    assert_eq!(roundtrip.write_id, Some(-1));
    assert_eq!(roundtrip.is_stats_compliant, Some(false));
    assert_eq!(
        roundtrip.unknown_fields().get(12).unwrap().bytes(),
        future_statistics.as_slice()
    );
    assert_eq!(
        roundtrip.sd.unknown_fields().get(99).unwrap().bytes(),
        future_descriptor_value.as_slice()
    );
}

#[tokio::test]
async fn partition_optional_fields_stay_absent() {
    let partition =
        Partition::builder("analytics", "events", vec!["2026-12-02".to_owned()]).build();
    let decoded: Partition = decode(&encode(&partition)).await;
    assert_eq!(decoded.cat_name, None);
    assert_eq!(decoded.write_id, None);
    assert_eq!(decoded.is_stats_compliant, None);
    assert_eq!(decoded.privileges, None);

    let explicit = Partition::builder("analytics", "events", vec!["2026-12-02".to_owned()])
        .cat_name("")
        .is_stats_compliant(false)
        .build();
    let decoded: Partition = decode(&encode(&explicit)).await;
    assert_eq!(decoded.cat_name.as_deref(), Some(""));
    assert_eq!(decoded.is_stats_compliant, Some(false));
}

#[test]
fn partition_name_uses_the_table_key_order() {
    let partition = Partition::builder(
        "analytics",
        "events",
        vec!["2026-12-02".to_owned(), "us".to_owned()],
    )
    .build();
    assert_eq!(
        partition.name(&["dt".to_owned(), "region".to_owned()]),
        "dt=2026-12-02/region=us"
    );
}
