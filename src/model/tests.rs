use std::collections::HashMap;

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

/// Returns the top-level field ids of one encoded Thrift struct.
///
/// Field ids inside a nested struct or container do not appear here, so a test
/// can assert that an optional field is omitted without colliding with a nested
/// field that happens to use the same id.
async fn encoded_field_ids(bytes: &[u8]) -> Vec<i16> {
    let config = config();
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    reader.enter_struct().expect("encoded struct");
    let mut ids = Vec::new();
    while let Some(field) = reader.read_field_begin().await.expect("field header") {
        ids.push(field.id);
        reader.skip_value(field.ty).await.expect("skip field value");
    }
    reader.leave_struct();
    ids
}

fn storage_descriptor() -> StorageDescriptor {
    StorageDescriptor::builder()
        .columns([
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
        .bucket_columns(["id"])
        .sort_columns([Order::new("id", 1)])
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
        .partition_keys([FieldSchema::new("dt", "string")])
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
    Partition::builder("analytics", "events", ["2026-12-02"])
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
async fn database_location_presence_distinguishes_absent_and_empty() {
    let absent = Database::builder("analytics").build();
    assert_eq!(absent.location_uri, None);
    let absent_bytes = encode(&absent);
    assert!(
        !absent_bytes
            .windows(4)
            .any(|window| window == [0x0b, 0, 3, 0]),
        "an absent location URI must not emit field 3"
    );
    let decoded: Database = decode(&absent_bytes).await;
    assert_eq!(decoded.location_uri, None);

    let empty = Database::builder("analytics").location_uri("").build();
    assert_eq!(empty.location_uri.as_deref(), Some(""));
    let empty_bytes = encode(&empty);
    assert!(
        empty_bytes
            .windows(4)
            .any(|window| window == [0x0b, 0, 3, 0]),
        "an explicit empty location URI must emit field 3"
    );
    let decoded: Database = decode(&empty_bytes).await;
    assert_eq!(decoded.location_uri.as_deref(), Some(""));

    let present = Database::builder("analytics")
        .location_uri("file:/tmp/analytics")
        .build();
    let decoded: Database = decode(&encode(&present)).await;
    assert_eq!(decoded.location_uri.as_deref(), Some("file:/tmp/analytics"));
}

#[tokio::test]
async fn storage_descriptor_location_presence_distinguishes_absent_and_empty() {
    let absent = StorageDescriptor::builder().build();
    assert_eq!(absent.location, None);
    let absent_bytes = encode(&absent);
    assert_eq!(
        encoded_field_ids(&absent_bytes).await,
        vec![1, 3, 4, 5, 6, 7, 8, 9, 10],
        "an absent location must not emit field 2"
    );
    let decoded: StorageDescriptor = decode(&absent_bytes).await;
    assert_eq!(decoded.location, None);

    let empty = StorageDescriptor::builder().location("").build();
    assert_eq!(empty.location.as_deref(), Some(""));
    let empty_bytes = encode(&empty);
    assert_eq!(
        encoded_field_ids(&empty_bytes).await,
        vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        "an explicit empty location must emit field 2"
    );
    let decoded: StorageDescriptor = decode(&empty_bytes).await;
    assert_eq!(decoded.location.as_deref(), Some(""));

    let present = StorageDescriptor::builder()
        .location("file:/tmp/analytics/events")
        .build();
    let decoded: StorageDescriptor = decode(&encode(&present)).await;
    assert_eq!(
        decoded.location.as_deref(),
        Some("file:/tmp/analytics/events")
    );
}

#[tokio::test]
async fn serde_info_name_presence_distinguishes_absent_and_empty() {
    let unnamed =
        SerDeInfo::with_serialization_lib("org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe");
    assert_eq!(unnamed.name, None);
    let unnamed_bytes = encode(&unnamed);
    assert_eq!(
        encoded_field_ids(&unnamed_bytes).await,
        vec![2, 3],
        "an unnamed serializer must not emit field 1"
    );
    let decoded: SerDeInfo = decode(&unnamed_bytes).await;
    assert_eq!(decoded.name, None);
    assert_eq!(
        decoded.serialization_lib,
        "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe"
    );
    assert_eq!(
        encoded_field_ids(&encode(&SerDeInfo::default())).await,
        vec![2, 3],
        "the default serializer metadata must not emit field 1"
    );

    let empty = SerDeInfo::new("", "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe");
    assert_eq!(empty.name.as_deref(), Some(""));
    let empty_bytes = encode(&empty);
    assert_eq!(
        encoded_field_ids(&empty_bytes).await,
        vec![1, 2, 3],
        "an explicit empty name must emit field 1"
    );
    let decoded: SerDeInfo = decode(&empty_bytes).await;
    assert_eq!(decoded.name.as_deref(), Some(""));

    let named = SerDeInfo::new(
        "table",
        "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
    );
    let decoded: SerDeInfo = decode(&encode(&named)).await;
    assert_eq!(decoded.name.as_deref(), Some("table"));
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
async fn table_location_and_serde_name_omission_survive_parameter_mutation() {
    let mut table = Table::builder("analytics", "events")
        .sd(StorageDescriptor::builder()
            .columns(vec![FieldSchema::new("id", "bigint")])
            .clear_location()
            .input_format("org.apache.hadoop.mapred.TextInputFormat")
            .output_format("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat")
            .serde_info(SerDeInfo::with_serialization_lib(
                "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
            ))
            .parameter("server.sd.parameter", "kept")
            .build())
        .parameter("server.table.parameter", "kept")
        .build();
    let future_descriptor_value = encode_value(&7_i32);
    table
        .sd
        .unknown_fields
        .insert(99, WireType::I32, future_descriptor_value.clone())
        .expect("retain unknown descriptor field");
    table
        .sd
        .serde_info
        .parameters
        .insert("server.serde.parameter".to_owned(), "kept".to_owned());

    let mut decoded: Table = decode(&encode(&table)).await;
    assert_eq!(decoded.sd.location, None);
    assert_eq!(decoded.sd.serde_info.name, None);

    // Mutate fields an application owns and leave the server-set location and
    // serializer metadata untouched.
    decoded
        .parameters
        .insert("rust.mutated".to_owned(), "true".to_owned());
    decoded
        .sd
        .serde_info
        .parameters
        .insert("rust.serde.mutated".to_owned(), "true".to_owned());

    let roundtrip: Table = decode(&encode(&decoded)).await;
    assert_eq!(roundtrip.sd.location, None);
    assert_eq!(roundtrip.sd.serde_info.name, None);
    assert_eq!(
        encoded_field_ids(&encode(&roundtrip.sd)).await,
        vec![1, 3, 4, 5, 6, 7, 8, 9, 10, 99],
        "an edit must not synthesize storage field 2"
    );
    assert_eq!(
        encoded_field_ids(&encode(&roundtrip.sd.serde_info)).await,
        vec![2, 3],
        "an edit must not synthesize SerDeInfo field 1"
    );
    assert_eq!(
        roundtrip.parameters.get("server.table.parameter"),
        Some(&"kept".to_owned())
    );
    assert_eq!(
        roundtrip.sd.parameters.get("server.sd.parameter"),
        Some(&"kept".to_owned())
    );
    assert_eq!(
        roundtrip
            .sd
            .serde_info
            .parameters
            .get("server.serde.parameter"),
        Some(&"kept".to_owned())
    );
    assert_eq!(
        roundtrip.sd.serde_info.parameters.get("rust.serde.mutated"),
        Some(&"true".to_owned())
    );
    assert_eq!(
        roundtrip.sd.unknown_fields().get(99).unwrap().bytes(),
        future_descriptor_value.as_slice()
    );

    // An explicit empty value is not the same as an absent field and must stay
    // explicit across the same cycle.
    let explicit_empty = Table::builder("analytics", "events")
        .sd(StorageDescriptor::builder().location("").build())
        .build();
    let mut roundtrip: Table = decode(&encode(&explicit_empty)).await;
    roundtrip
        .parameters
        .insert("rust.mutated".to_owned(), "true".to_owned());
    let roundtrip: Table = decode(&encode(&roundtrip)).await;
    assert_eq!(roundtrip.sd.location.as_deref(), Some(""));
    assert!(
        encoded_field_ids(&encode(&roundtrip.sd)).await.contains(&2),
        "an explicit empty location must stay on the wire"
    );

    // An explicit empty serializer name is also distinct from an absent one.
    let explicit_empty_name = Table::builder("analytics", "events")
        .sd(StorageDescriptor::builder()
            .serde_info(SerDeInfo::new(
                "",
                "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
            ))
            .build())
        .build();
    let mut roundtrip: Table = decode(&encode(&explicit_empty_name)).await;
    roundtrip
        .parameters
        .insert("rust.mutated".to_owned(), "true".to_owned());
    let roundtrip: Table = decode(&encode(&roundtrip)).await;
    assert_eq!(roundtrip.sd.serde_info.name.as_deref(), Some(""));
    assert!(
        encoded_field_ids(&encode(&roundtrip.sd.serde_info))
            .await
            .contains(&1),
        "an explicit empty serializer name must stay on the wire"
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
async fn map_builders_accept_iterators_and_keep_the_last_duplicate() {
    let mut parameters = HashMap::new();
    parameters.insert("a".to_owned(), "one".to_owned());
    parameters.insert("b".to_owned(), "three".to_owned());

    let database = Database::builder("analytics")
        .parameters(parameters)
        .build();
    assert_eq!(database.parameters["a"], "one");
    assert_eq!(database.parameters["b"], "three");

    let database = Database::builder("analytics")
        .parameters([("a", "one"), ("a", "two"), ("b", "three")])
        .location_uri("file:/tmp/analytics")
        .build();
    assert_eq!(database.parameters["a"], "two");

    let roundtrip: Database = decode(&encode(&database)).await;
    assert_eq!(roundtrip.parameters["a"], "two");
    assert_eq!(roundtrip.parameters["b"], "three");
}

#[test]
fn every_parameter_builder_accepts_a_literal_array() {
    let entries = [("owner", "first"), ("owner", "last")];

    let database = Database::builder("analytics").parameters(entries).build();
    let table = Table::builder("analytics", "events")
        .parameters(entries)
        .build();
    let storage = StorageDescriptor::builder().parameters(entries).build();
    let partition = Partition::builder("analytics", "events", ["us"])
        .parameters(entries)
        .build();

    for parameters in [
        database.parameters,
        table.parameters,
        storage.parameters,
        partition.parameters,
    ] {
        assert_eq!(parameters["owner"], "last");
        assert_eq!(parameters.len(), 1);
    }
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
    let partition = Partition::builder("analytics", "events", ["2026-12-02".to_owned()]).build();
    let decoded: Partition = decode(&encode(&partition)).await;
    assert_eq!(decoded.cat_name, None);
    assert_eq!(decoded.write_id, None);
    assert_eq!(decoded.is_stats_compliant, None);
    assert_eq!(decoded.privileges, None);

    let explicit = Partition::builder("analytics", "events", ["2026-12-02".to_owned()])
        .cat_name("")
        .is_stats_compliant(false)
        .build();
    let decoded: Partition = decode(&encode(&explicit)).await;
    assert_eq!(decoded.cat_name.as_deref(), Some(""));
    assert_eq!(decoded.is_stats_compliant, Some(false));
}

#[test]
fn alter_request_distinguishes_empty_processor_capabilities_from_cleared() {
    let empty = AlterTableRequest::builder("analytics", "events", table())
        .processor_capabilities(std::iter::empty::<&str>())
        .build();
    assert_eq!(empty.processor_capabilities, Some(Vec::new()));

    let populated = AlterTableRequest::builder("analytics", "events", table())
        .processor_capabilities(["vectorized"])
        .build();
    assert_eq!(
        populated.processor_capabilities,
        Some(vec!["vectorized".to_owned()])
    );

    let cleared = AlterTableRequest::builder("analytics", "events", table())
        .processor_capabilities(["vectorized"])
        .clear_processor_capabilities()
        .build();
    assert_eq!(cleared.processor_capabilities, None);
}

#[test]
fn partition_string_lists_accept_iterators() {
    let partition = Partition::builder("analytics", "events", ["2026-12-02", "us"])
        .values(["2026-12-03", "eu"])
        .build();
    assert_eq!(partition.values, ["2026-12-03", "eu"]);
    assert_eq!(partition.name(["dt", "region"]), "dt=2026-12-03/region=eu");

    let storage = StorageDescriptor::builder()
        .bucket_columns(["dt", "region"])
        .build();
    assert_eq!(storage.bucket_columns, ["dt", "region"]);
}

#[test]
fn iterable_inputs_accept_typed_empty_and_borrowed_collections() {
    let database = Database::builder("analytics")
        .parameter("stale", "value")
        .parameters(std::iter::empty::<(&str, &str)>())
        .build();
    assert!(database.parameters.is_empty());

    let columns = vec![FieldSchema::new("id", "bigint")];
    let storage = StorageDescriptor::builder()
        .columns(columns.iter().cloned())
        .sort_columns(Vec::<Order>::new())
        .bucket_columns(std::iter::empty::<&str>())
        .build();
    assert_eq!(storage.columns, columns);
    assert!(storage.sort_columns.is_empty());
    assert!(storage.bucket_columns.is_empty());
}

#[test]
fn partition_name_uses_the_table_key_order() {
    let partition = Partition::builder(
        "analytics",
        "events",
        ["2026-12-02".to_owned(), "us".to_owned()],
    )
    .build();
    assert_eq!(
        partition.name(["dt".to_owned(), "region".to_owned()]),
        "dt=2026-12-02/region=us"
    );
}

#[cfg(feature = "serde")]
mod serde_representation {
    use std::fmt;

    use serde::Serialize;
    use serde::de::DeserializeOwned;

    use super::*;
    use crate::lock::{DataOperationType, LockComponent, LockLevel, LockRequest, LockType};
    use crate::model::{
        ColumnStatistics, ColumnStatisticsData, ColumnStatisticsDesc, ColumnStatisticsObj,
        LongColumnStatsData,
    };
    use crate::{Endpoint, Ugi};

    fn assert_json_round_trip<T>(value: &T)
    where
        T: Serialize + DeserializeOwned + PartialEq + fmt::Debug,
    {
        let json = serde_json::to_string(value).expect("serialize model to JSON");
        assert!(
            !json.contains("unknown_fields"),
            "the serde representation must not expose retained wire bytes: {json}"
        );
        let decoded: T = serde_json::from_str(&json).expect("deserialize model from JSON");
        assert_eq!(&decoded, value);
    }

    fn column_statistics() -> ColumnStatistics {
        let mut long = LongColumnStatsData::new(0, 9);
        long.low_value = Some(1);
        long.high_value = Some(10);
        long.bit_vectors = Some(vec![1, 2, 3]);

        ColumnStatistics::builder(
            ColumnStatisticsDesc::table("analytics", "events")
                .last_analyzed(1_700_000_100)
                .cat_name("hive"),
        )
        .stat(ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(long),
        ))
        .is_stats_compliant(true)
        .engine("hive")
        .build()
    }

    fn lock_request() -> LockRequest {
        LockRequest::builder(
            [
                LockComponent::builder(LockType::EXCL_WRITE, LockLevel::PARTITION, "analytics")
                    .table_name("events")
                    .partition_name("dt=2026-12-02")
                    .operation_type(DataOperationType::INSERT)
                    .is_transactional(true)
                    .is_dynamic_partition_write(true)
                    .build(),
            ],
            "alice",
            "host.example",
        )
        .transaction_id(42)
        .agent_info("serde-round-trip")
        .zero_wait_read_enabled(true)
        .exclusive_ctas(false)
        .lockless_reads_enabled(true)
        .build()
    }

    #[test]
    fn key_models_round_trip_through_json() {
        assert_json_round_trip(
            &Database::builder("analytics")
                .description("analytics data")
                .location_uri("file:/tmp/analytics")
                .parameter("owner", "data-platform")
                .owner_name("alice")
                .owner_type(PrincipalType::USER)
                .catalog_name("hive")
                .create_time(0)
                .database_type(DatabaseType::NATIVE)
                .build(),
        );
        assert_json_round_trip(&Database::builder("analytics").build());
        assert_json_round_trip(&Database::builder("analytics").location_uri("").build());
        assert_json_round_trip(&StorageDescriptor::builder().build());
        assert_json_round_trip(&StorageDescriptor::builder().location("").build());
        assert_json_round_trip(&SerDeInfo::with_serialization_lib(
            "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
        ));
        assert_json_round_trip(&SerDeInfo::new(
            "",
            "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
        ));
        assert_json_round_trip(&table());
        assert_json_round_trip(&partition());
        assert_json_round_trip(&column_statistics());
        assert_json_round_trip(&lock_request());
    }

    #[tokio::test]
    async fn unknown_wire_fields_are_not_part_of_the_serde_representation() {
        let mut database = Database::builder("analytics").build();
        database
            .unknown_fields
            .insert(
                99,
                WireType::String,
                encode_value(&"future database field".to_owned()),
            )
            .expect("retain an unknown field");

        let json = serde_json::to_string(&database).expect("serialize database");
        assert!(!json.contains("unknown_fields"));
        let decoded: Database = serde_json::from_str(&json).expect("deserialize database");
        assert!(decoded.unknown_fields().is_empty());

        // The Thrift path still preserves the field; only the application
        // representation drops it.
        let thrift = encode(&database);
        let thrift_decoded: Database = decode(&thrift).await;
        assert_eq!(
            thrift_decoded.unknown_fields().get(99).unwrap().bytes(),
            database.unknown_fields().get(99).unwrap().bytes()
        );
    }

    #[test]
    fn required_thrift_fields_default_through_serde() {
        // `LockRequest` fields 1, 3, and 4 are Thrift-required. Serde accepts
        // an empty document and fills them from `Default`, unlike the Thrift
        // decoder, which rejects a missing required field.
        let request: LockRequest =
            serde_json::from_str("{}").expect("serde defaults required fields");
        assert_eq!(request, LockRequest::default());
    }

    #[test]
    fn missing_fields_use_the_model_defaults() {
        // Serde defaults every absent field, including Thrift-required ones.
        // The Thrift decoder rejects a document missing a required field.
        let database: Database =
            serde_json::from_str(r#"{"name": "analytics"}"#).expect("partial database");
        assert_eq!(database.name, "analytics");
        assert_eq!(database.location_uri, None);
        assert!(database.parameters.is_empty());
        assert_eq!(database.description, None);
    }

    #[test]
    fn database_location_presence_round_trips_through_json() {
        let absent: Database =
            serde_json::from_str(r#"{"name": "analytics"}"#).expect("absent location");
        assert_eq!(absent.location_uri, None);

        let empty: Database = serde_json::from_str(r#"{"name": "analytics", "location_uri": ""}"#)
            .expect("explicit empty location");
        assert_eq!(empty.location_uri.as_deref(), Some(""));

        let present: Database =
            serde_json::from_str(r#"{"name": "analytics", "location_uri": "file:/tmp/analytics"}"#)
                .expect("explicit location");
        assert_eq!(present.location_uri.as_deref(), Some("file:/tmp/analytics"));
    }

    #[test]
    fn storage_location_and_serde_name_presence_round_trip_through_json() {
        let absent: StorageDescriptor =
            serde_json::from_str("{}").expect("absent storage location");
        assert_eq!(absent.location, None);

        let empty: StorageDescriptor =
            serde_json::from_str(r#"{"location": ""}"#).expect("explicit empty location");
        assert_eq!(empty.location.as_deref(), Some(""));

        let present: StorageDescriptor =
            serde_json::from_str(r#"{"location": "file:/tmp/analytics/events"}"#)
                .expect("explicit location");
        assert_eq!(
            present.location.as_deref(),
            Some("file:/tmp/analytics/events")
        );

        let unnamed: SerDeInfo = serde_json::from_str(
            r#"{"serialization_lib": "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe"}"#,
        )
        .expect("unnamed serializer");
        assert_eq!(unnamed.name, None);

        let empty_name: SerDeInfo = serde_json::from_str(
            r#"{"name": "", "serialization_lib": "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe"}"#,
        )
        .expect("explicit empty serializer name");
        assert_eq!(empty_name.name.as_deref(), Some(""));

        let named: SerDeInfo = serde_json::from_str(
            r#"{"name": "table", "serialization_lib": "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe"}"#,
        )
        .expect("named serializer");
        assert_eq!(named.name.as_deref(), Some("table"));
    }

    #[test]
    fn endpoint_and_ugi_round_trip_through_a_named_struct_format() {
        let config = ron::ser::PrettyConfig::default().struct_names(true);

        let endpoint = Endpoint::new("[::1]", 19083).expect("valid endpoint");
        let encoded =
            ron::ser::to_string_pretty(&endpoint, config.clone()).expect("serialize endpoint");
        assert!(encoded.contains("Endpoint"), "{encoded}");
        let decoded: Endpoint = ron::from_str(&encoded).expect("deserialize endpoint");
        assert_eq!(decoded, endpoint);

        let ugi = Ugi::new("alice", ["b", "a", "a"]);
        let encoded = ron::ser::to_string_pretty(&ugi, config).expect("serialize ugi");
        assert!(encoded.contains("Ugi"), "{encoded}");
        let decoded: Ugi = ron::from_str(&encoded).expect("deserialize ugi");
        assert_eq!(decoded, ugi);
    }

    #[test]
    fn endpoint_and_ugi_deserialization_preserve_their_invariants() {
        let endpoint = Endpoint::new("[::1]", 19083).expect("valid endpoint");
        let json = serde_json::to_string(&endpoint).expect("serialize endpoint");
        assert_eq!(json, r#"{"host":"::1","port":19083}"#);
        let decoded: Endpoint = serde_json::from_str(&json).expect("deserialize endpoint");
        assert_eq!(decoded, endpoint);
        assert!(
            serde_json::from_str::<Endpoint>(r#"{"host":"metastore","port":0}"#).is_err(),
            "deserialization must keep the non-zero port rule"
        );
        assert!(
            serde_json::from_str::<Endpoint>(r#"{"host":"metastore"}"#).is_err(),
            "Endpoint requires both host and port"
        );

        let ugi = Ugi::new("alice", ["b", "a", "a"]);
        let json = serde_json::to_string(&ugi).expect("serialize ugi");
        assert_eq!(json, r#"{"user":"alice","groups":["a","b"]}"#);
        let decoded: Ugi = serde_json::from_str(r#"{"user":"alice","groups":["b","a","a"]}"#)
            .expect("deserialize ugi");
        assert_eq!(decoded, ugi);
        assert_eq!(decoded.groups(), ["a".to_owned(), "b".to_owned()]);
        assert_eq!(
            serde_json::from_str::<Ugi>(r#"{"user":"alice"}"#).expect("user is enough"),
            Ugi::new("alice", std::iter::empty::<String>())
        );
        assert!(
            serde_json::from_str::<Ugi>(r#"{"groups":["a"]}"#).is_err(),
            "Ugi requires user"
        );
    }
}
