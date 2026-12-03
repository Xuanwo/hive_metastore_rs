use crate::model::{
    BooleanColumnStatsData, ColumnStatistics, ColumnStatisticsData, ColumnStatisticsDesc,
    ColumnStatisticsObj, Date, DateColumnStatsData, Decimal, DecimalColumnStatsData,
    DoubleColumnStatsData, LongColumnStatsData, PartitionsStatsRequest, PartitionsStatsResult,
    SetPartitionsStatsRequest, StringColumnStatsData, TableStatsRequest, TableStatsResult,
    Timestamp, TimestampColumnStatsData,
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

async fn decode<T: ThriftValue>(bytes: &[u8]) -> T {
    let config = config();
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    Box::pin(T::decode(&mut reader))
        .await
        .expect("decode model")
}

fn stats(branch: ColumnStatisticsData) -> ColumnStatistics {
    ColumnStatistics::builder(ColumnStatisticsDesc::table("analytics", "events"))
        .stat(ColumnStatisticsObj::new("id", "bigint", branch))
        .engine("spark")
        .is_stats_compliant(true)
        .build()
}

#[tokio::test]
async fn every_known_statistics_branch_roundtrips() {
    let branches = [
        ColumnStatisticsData::boolean(BooleanColumnStatsData::new(2, 3, 4)),
        ColumnStatisticsData::long(LongColumnStatsData {
            low_value: Some(-10),
            high_value: Some(20),
            ..LongColumnStatsData::new(5, 7)
        }),
        ColumnStatisticsData::double(DoubleColumnStatsData {
            low_value: Some(1.5),
            high_value: Some(9.5),
            ..DoubleColumnStatsData::new(2, 4)
        }),
        ColumnStatisticsData::string(StringColumnStatsData::new(32, 12.5, 1, 6)),
        ColumnStatisticsData::binary(crate::model::BinaryColumnStatsData::new(64, 24.5, 0)),
        ColumnStatisticsData::decimal(DecimalColumnStatsData {
            low_value: Some(Decimal::new(2, vec![0x01, 0x02])),
            high_value: Some(Decimal::new(2, vec![0x03, 0x04])),
            ..DecimalColumnStatsData::new(0, 2)
        }),
        ColumnStatisticsData::date(DateColumnStatsData {
            low_value: Some(Date::new(19_000)),
            high_value: Some(Date::new(19_100)),
            ..DateColumnStatsData::new(0, 2)
        }),
        ColumnStatisticsData::timestamp(TimestampColumnStatsData {
            low_value: Some(Timestamp::new(1_700_000_000)),
            high_value: Some(Timestamp::new(1_700_000_100)),
            ..TimestampColumnStatsData::new(0, 2)
        }),
    ];

    for branch in branches {
        let value = stats(branch);
        let decoded: ColumnStatistics = decode(&encode(&value)).await;
        assert_eq!(decoded, value);
    }
}

#[tokio::test]
async fn unknown_union_branch_survives_a_known_branch_read() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::Struct, 99).unwrap();
    body.field_begin(WireType::I32, 1).unwrap();
    body.write_i32(7).unwrap();
    body.field_stop().unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let branch: ColumnStatisticsData = decode(&bytes).await;
    assert!(branch.boolean_stats.is_none());
    assert_eq!(branch.unknown_fields().len(), 1);
    assert_eq!(
        branch.unknown_fields().get(99).unwrap().ty(),
        WireType::Struct
    );
    assert_eq!(encode(&branch), bytes);

    let mut value = stats(branch);
    value.stats_obj.push(ColumnStatisticsObj::new(
        "data",
        "string",
        ColumnStatisticsData::string(StringColumnStatsData::new(1, 1.0, 0, 1)),
    ));
    let decoded: ColumnStatistics = decode(&encode(&value)).await;
    assert_eq!(decoded, value);
}

#[tokio::test]
async fn known_union_branch_replaces_an_unknown_branch() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("future").unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let mut branch: ColumnStatisticsData = decode(&bytes).await;
    assert_eq!(branch.unknown_fields().len(), 1);
    branch.boolean_stats = Some(BooleanColumnStatsData::new(1, 2, 3));

    let decoded: ColumnStatisticsData = decode(&encode(&branch)).await;
    assert_eq!(
        decoded.boolean_stats.as_ref().unwrap(),
        &BooleanColumnStatsData::new(1, 2, 3)
    );
    assert!(decoded.unknown_fields().is_empty());
}

#[tokio::test]
async fn hive4_engine_and_compliance_presence_survive_roundtrip() {
    let unset = ColumnStatistics::builder(ColumnStatisticsDesc::table("analytics", "events"))
        .stat(ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(LongColumnStatsData::new(0, 1)),
        ))
        .build();
    let explicit = ColumnStatistics::builder(ColumnStatisticsDesc::table("analytics", "events"))
        .stat(ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(LongColumnStatsData::new(0, 1)),
        ))
        .engine("hive")
        .is_stats_compliant(false)
        .build();

    assert_ne!(encode(&unset), encode(&explicit));
    let decoded_unset: ColumnStatistics = decode(&encode(&unset)).await;
    let decoded_explicit: ColumnStatistics = decode(&encode(&explicit)).await;
    assert_eq!(decoded_unset.engine, None);
    assert_eq!(decoded_unset.is_stats_compliant, None);
    assert_eq!(decoded_explicit.engine.as_deref(), Some("hive"));
    assert_eq!(decoded_explicit.is_stats_compliant, Some(false));
}

#[tokio::test]
async fn table_and_partition_requests_keep_hive4_preconditions() {
    let table = TableStatsRequest::new("analytics", "events", ["id"])
        .cat_name("hive")
        .valid_write_id_list("1:1:")
        .engine("spark")
        .id(42);
    let decoded: TableStatsRequest = decode(&encode(&table)).await;
    assert_eq!(decoded, table);

    let partitions = PartitionsStatsRequest::new("analytics", "events", ["id"], ["dt=2026-12-02"])
        .cat_name("hive")
        .valid_write_id_list("1:1:")
        .engine("spark");
    let decoded: PartitionsStatsRequest = decode(&encode(&partitions)).await;
    assert_eq!(decoded, partitions);

    let update = SetPartitionsStatsRequest::new(stats(ColumnStatisticsData::long(
        LongColumnStatsData::new(0, 1),
    )))
    .write_id(7)
    .valid_write_id_list("1:1:")
    .engine("spark");
    let decoded: SetPartitionsStatsRequest = decode(&encode(&update)).await;
    assert_eq!(decoded, update);

    let result = TableStatsResult::new([ColumnStatisticsObj::new(
        "id",
        "bigint",
        ColumnStatisticsData::long(LongColumnStatsData::new(0, 1)),
    )]);
    let decoded: TableStatsResult = decode(&encode(&result)).await;
    assert_eq!(decoded, result);

    let result = PartitionsStatsResult::new([(
        "dt=2026-12-02",
        vec![ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(LongColumnStatsData::new(0, 1)),
        )],
    )]);
    let decoded: PartitionsStatsResult = decode(&encode(&result)).await;
    assert_eq!(decoded, result);
}

#[test]
fn statistics_model_builders_accept_iterators() {
    let first = ColumnStatisticsObj::new(
        "id",
        "bigint",
        ColumnStatisticsData::long(LongColumnStatsData::new(0, 1)),
    );
    let second = ColumnStatisticsObj::new(
        "data",
        "string",
        ColumnStatisticsData::string(StringColumnStatsData::new(1, 1.0, 0, 1)),
    );

    let statistics = ColumnStatistics::builder(ColumnStatisticsDesc::table("analytics", "events"))
        .stats([first.clone(), second.clone()])
        .build();
    assert_eq!(statistics.stats_obj, [first.clone(), second.clone()]);

    let table_result = TableStatsResult::new([first.clone(), second.clone()]);
    assert_eq!(table_result.table_stats, [first.clone(), second.clone()]);

    let update = SetPartitionsStatsRequest::from_stats([statistics.clone()]);
    assert_eq!(update.col_stats, [statistics]);

    let partitions = PartitionsStatsResult::new([
        ("dt=2026-12-02".to_owned(), Vec::new()),
        ("dt=2026-12-02".to_owned(), vec![first]),
        ("dt=2026-12-03".to_owned(), Vec::new()),
    ]);
    assert_eq!(partitions.part_stats.len(), 2);
    assert_eq!(partitions.part_stats["dt=2026-12-02"].len(), 1);
}

#[tokio::test]
async fn binary_statistics_payloads_roundtrip_as_vec_bytes() {
    let boolean = BooleanColumnStatsData {
        bit_vectors: Some(vec![0x00, 0x01, 0xfe, 0xff]),
        ..BooleanColumnStatsData::new(2, 3, 4)
    };
    let decoded: BooleanColumnStatsData = decode(&encode(&boolean)).await;
    assert_eq!(decoded.bit_vectors.as_deref(), Some(&[0, 1, 254, 255][..]));

    let long = LongColumnStatsData {
        bit_vectors: Some(vec![0x10]),
        histogram: Some(vec![0x20, 0x21]),
        ..LongColumnStatsData::new(0, 1)
    };
    let decoded: LongColumnStatsData = decode(&encode(&long)).await;
    assert_eq!(decoded.bit_vectors, Some(vec![0x10]));
    assert_eq!(decoded.histogram, Some(vec![0x20, 0x21]));

    let decimal = Decimal::new(3, vec![0x7f, 0x80]);
    assert_eq!(decimal.unscaled, vec![0x7f, 0x80]);
    let decoded: Decimal = decode(&encode(&decimal)).await;
    assert_eq!(decoded.unscaled, vec![0x7f, 0x80]);
}

#[tokio::test]
async fn decimal_encodes_fields_in_ascending_id_order() {
    let decimal = Decimal {
        unscaled: vec![0x7f],
        scale: 3,
        unknown_fields: Default::default(),
    };
    let bytes = encode(&decimal);
    // Field 1 (string) begins with type 11 and id 1, field 3 (i16) with type 6.
    let first = bytes
        .windows(3)
        .position(|window| window == [11, 0, 1])
        .expect("field 1");
    let second = bytes
        .windows(3)
        .position(|window| window == [6, 0, 3])
        .expect("field 3");
    assert!(
        first < second,
        "field ids must be written in ascending order"
    );
}
