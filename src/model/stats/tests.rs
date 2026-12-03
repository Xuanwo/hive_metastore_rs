use crate::model::{
    BooleanColumnStatsData, ColumnStatistics, ColumnStatisticsData, ColumnStatisticsDataRef,
    ColumnStatisticsDesc, ColumnStatisticsObj, Date, DateColumnStatsData, Decimal,
    DecimalColumnStatsData, DoubleColumnStatsData, LongColumnStatsData, PartitionsStatsRequest,
    PartitionsStatsResult, SetPartitionsStatsRequest, StringColumnStatsData, TableStatsRequest,
    TableStatsResult, Timestamp, TimestampColumnStatsData,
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

fn known_branch_count(value: &ColumnStatisticsData) -> usize {
    [
        value.as_boolean().is_some(),
        value.as_long().is_some(),
        value.as_double().is_some(),
        value.as_string().is_some(),
        value.as_binary().is_some(),
        value.as_decimal().is_some(),
        value.as_date().is_some(),
        value.as_timestamp().is_some(),
    ]
    .into_iter()
    .filter(|set| *set)
    .count()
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
    assert!(branch.as_boolean().is_none());
    assert_eq!(branch.view(), ColumnStatisticsDataRef::Unknown);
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
    assert_eq!(branch.view(), ColumnStatisticsDataRef::Unknown);
    assert_eq!(branch.unknown_fields().len(), 1);
    branch.set_boolean(BooleanColumnStatsData::new(1, 2, 3));

    let decoded: ColumnStatisticsData = decode(&encode(&branch)).await;
    assert_eq!(
        decoded.as_boolean().unwrap(),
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

#[test]
fn read_accessors_report_only_the_set_branch() {
    let boolean_value = BooleanColumnStatsData::new(2, 3, 4);
    let boolean = ColumnStatisticsData::boolean(boolean_value.clone());
    assert_eq!(boolean.as_boolean(), Some(&boolean_value));
    assert_eq!(
        boolean.view(),
        ColumnStatisticsDataRef::Boolean(&boolean_value)
    );
    assert_eq!(known_branch_count(&boolean), 1, "exactly one branch is set");

    let long_value = LongColumnStatsData::new(5, 7);
    let long = ColumnStatisticsData::long(long_value.clone());
    assert_eq!(long.as_long(), Some(&long_value));
    assert_eq!(long.view(), ColumnStatisticsDataRef::Long(&long_value));
    assert_eq!(known_branch_count(&long), 1);

    let double_value = DoubleColumnStatsData::new(2, 4);
    let double = ColumnStatisticsData::double(double_value.clone());
    assert_eq!(double.as_double(), Some(&double_value));
    assert_eq!(
        double.view(),
        ColumnStatisticsDataRef::Double(&double_value)
    );
    assert_eq!(known_branch_count(&double), 1);

    let string_value = StringColumnStatsData::new(32, 12.5, 1, 6);
    let string = ColumnStatisticsData::string(string_value.clone());
    assert_eq!(string.as_string(), Some(&string_value));
    assert_eq!(
        string.view(),
        ColumnStatisticsDataRef::String(&string_value)
    );
    assert_eq!(known_branch_count(&string), 1);

    let binary_value = crate::model::BinaryColumnStatsData::new(64, 24.5, 0);
    let binary = ColumnStatisticsData::binary(binary_value.clone());
    assert_eq!(binary.as_binary(), Some(&binary_value));
    assert_eq!(
        binary.view(),
        ColumnStatisticsDataRef::Binary(&binary_value)
    );
    assert_eq!(known_branch_count(&binary), 1);

    let decimal_value = DecimalColumnStatsData::new(0, 2);
    let decimal = ColumnStatisticsData::decimal(decimal_value.clone());
    assert_eq!(decimal.as_decimal(), Some(&decimal_value));
    assert_eq!(
        decimal.view(),
        ColumnStatisticsDataRef::Decimal(&decimal_value)
    );
    assert_eq!(known_branch_count(&decimal), 1);

    let date_value = DateColumnStatsData::new(0, 2);
    let date = ColumnStatisticsData::date(date_value.clone());
    assert_eq!(date.as_date(), Some(&date_value));
    assert_eq!(date.view(), ColumnStatisticsDataRef::Date(&date_value));
    assert_eq!(known_branch_count(&date), 1);

    let timestamp_value = TimestampColumnStatsData::new(0, 2);
    let timestamp = ColumnStatisticsData::timestamp(timestamp_value.clone());
    assert_eq!(timestamp.as_timestamp(), Some(&timestamp_value));
    assert_eq!(
        timestamp.view(),
        ColumnStatisticsDataRef::Timestamp(&timestamp_value)
    );
    assert_eq!(known_branch_count(&timestamp), 1);
}

#[tokio::test]
async fn write_accessors_replace_the_current_branch_and_unknown_retention() {
    let mut value = ColumnStatisticsData::long(LongColumnStatsData::new(5, 7));
    value.set_string(StringColumnStatsData::new(1, 1.0, 0, 1));
    assert!(matches!(value.view(), ColumnStatisticsDataRef::String(_)));
    assert_eq!(known_branch_count(&value), 1);
    let decoded: ColumnStatisticsData = decode(&encode(&value)).await;
    assert_eq!(decoded, value);

    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("future").unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let mut branch: ColumnStatisticsData = decode(&bytes).await;
    assert_eq!(branch.view(), ColumnStatisticsDataRef::Unknown);
    assert_eq!(branch.unknown_fields().len(), 1);
    branch.set_date(DateColumnStatsData::new(0, 2));
    assert_eq!(
        branch.view(),
        ColumnStatisticsDataRef::Date(&DateColumnStatsData::new(0, 2))
    );
    assert!(branch.unknown_fields().is_empty());
    assert_eq!(known_branch_count(&branch), 1);
    let decoded: ColumnStatisticsData = decode(&encode(&branch)).await;
    assert_eq!(decoded, branch);
}

#[cfg(test)]
#[cfg(feature = "serde")]
mod serde_representation {
    use super::*;

    #[test]
    fn every_known_branch_round_trips_as_a_single_key_map() {
        let branches = [
            ColumnStatisticsData::boolean(BooleanColumnStatsData::new(2, 3, 4)),
            ColumnStatisticsData::long(LongColumnStatsData::new(5, 7)),
            ColumnStatisticsData::double(DoubleColumnStatsData::new(2, 4)),
            ColumnStatisticsData::string(StringColumnStatsData::new(32, 12.5, 1, 6)),
            ColumnStatisticsData::binary(crate::model::BinaryColumnStatsData::new(64, 24.5, 0)),
            ColumnStatisticsData::decimal(DecimalColumnStatsData::new(0, 2)),
            ColumnStatisticsData::date(DateColumnStatsData::new(0, 2)),
            ColumnStatisticsData::timestamp(TimestampColumnStatsData::new(0, 2)),
        ];
        for value in branches {
            let json = serde_json::to_value(&value).expect("serialize union to JSON");
            let object = json
                .as_object()
                .expect("a single-branch union serializes as a map");
            assert_eq!(object.len(), 1, "exactly one branch key: {json}");
            let decoded: ColumnStatisticsData =
                serde_json::from_value(json).expect("deserialize union from JSON");
            assert_eq!(decoded, value);
        }
    }

    #[tokio::test]
    async fn unknown_branch_round_trips_through_the_serde_unknown_key() {
        let mut body = TBinaryEncoder::new(config());
        body.field_begin(WireType::Struct, 99).unwrap();
        body.field_begin(WireType::I32, 1).unwrap();
        body.write_i32(7).unwrap();
        body.field_stop().unwrap();
        body.field_stop().unwrap();
        let bytes = body.into_bytes();

        let branch: ColumnStatisticsData = decode(&bytes).await;
        assert_eq!(branch.view(), ColumnStatisticsDataRef::Unknown);

        let json = serde_json::to_value(&branch).expect("serialize union to JSON");
        let object = json
            .as_object()
            .expect("a single-branch union serializes as a map");
        assert_eq!(object.len(), 1, "exactly one branch key: {json}");
        let unknown = object
            .get("unknown")
            .expect("the retained branch is presented under `unknown`");
        assert_eq!(unknown["id"], 99);
        assert_eq!(unknown["type"], "struct");
        // The captured payload is the struct body: the nested field header
        // (type 8, id 1), the i32 value, and the field stop byte.
        assert_eq!(
            unknown["value"],
            serde_json::json!([8, 0, 1, 0, 0, 0, 7, 0])
        );

        let decoded: ColumnStatisticsData =
            serde_json::from_value(json).expect("deserialize union from JSON");
        assert_eq!(decoded, branch);
        assert_eq!(
            encode(&decoded),
            bytes,
            "the exact wire branch survives serde"
        );
    }

    #[test]
    fn ambiguous_or_empty_maps_are_rejected() {
        let empty = serde_json::from_str::<ColumnStatisticsData>(r#"{}"#);
        assert!(empty.is_err(), "an empty map has no branch");

        let combined = serde_json::from_str::<ColumnStatisticsData>(
            r#"{"boolean_stats": {}, "long_stats": {}}"#,
        );
        assert!(combined.is_err(), "two branches are ambiguous");

        let bogus = serde_json::from_str::<ColumnStatisticsData>(r#"{"deleted_stats": {}}"#);
        assert!(bogus.is_err(), "unknown keys are rejected");

        let wire = serde_json::from_str::<ColumnStatisticsData>(
            r#"{"unknown": {"id": 99, "type": "nope", "value": []}}"#,
        );
        assert!(wire.is_err(), "unknown wire type names are rejected");
    }

    #[test]
    fn column_statistics_obj_requires_stats_data() {
        let value = ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(LongColumnStatsData::new(0, 1)),
        );
        let json = serde_json::to_string(&value).expect("serialize object to JSON");
        let decoded: ColumnStatisticsObj =
            serde_json::from_str(&json).expect("deserialize object from JSON");
        assert_eq!(decoded, value);

        let missing = serde_json::from_str::<ColumnStatisticsObj>(
            r#"{"col_name": "id", "col_type": "bigint"}"#,
        );
        assert!(
            missing.is_err(),
            "a union branch cannot default, stats_data is required"
        );

        let extra = serde_json::from_str::<ColumnStatisticsObj>(
            r#"{"col_name": "id", "col_type": "bigint", "stats_data": {"long_stats": {"num_nulls": 0, "num_dvs": 1}}, "future_field": 1}"#,
        );
        assert!(
            extra.is_ok(),
            "unknown keys stay ignored like the derived impl"
        );
    }

    #[test]
    fn column_statistics_obj_round_trips_through_ron() {
        let value = ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(LongColumnStatsData::new(0, 1)),
        );
        let config = ron::ser::PrettyConfig::default().struct_names(true);
        let encoded = ron::ser::to_string_pretty(&value, config.clone()).expect("serialize to RON");
        assert!(
            encoded.contains("ColumnStatisticsObj"),
            "the RON form names the struct like the derived impl: {encoded}"
        );
        let decoded: ColumnStatisticsObj = ron::from_str(&encoded).expect("deserialize from RON");
        assert_eq!(decoded, value);

        let missing = ron::from_str::<ColumnStatisticsObj>(
            r#"ColumnStatisticsObj(col_name: "id", col_type: "bigint")"#,
        );
        assert!(
            missing.is_err(),
            "RON deserialization requires stats_data as well"
        );

        // A preserved unknown branch names its own helper struct in RON. The
        // written and read names must match so a normal valid unknown value
        // round-trips and stays Unknown.
        let mut unknown = crate::wire::UnknownFields::default();
        let mut payload = Vec::new();
        payload.extend_from_slice(&6i32.to_be_bytes());
        payload.extend_from_slice(b"future");
        unknown
            .insert(99, WireType::String, payload)
            .expect("insert retained unknown branch");
        let value =
            ColumnStatisticsObj::new("id", "bigint", ColumnStatisticsData::from_unknown(unknown));
        let encoded = ron::ser::to_string_pretty(&value, config).expect("serialize unknown to RON");
        assert!(
            encoded.contains("UnknownUnionBranch"),
            "the unknown helper keeps its name in RON: {encoded}"
        );
        let decoded: ColumnStatisticsObj =
            ron::from_str(&encoded).expect("deserialize unknown from RON");
        assert_eq!(decoded, value);
        assert_eq!(decoded.stats_data.view(), ColumnStatisticsDataRef::Unknown);
    }

    #[test]
    fn unknown_branches_are_validated_before_they_reach_the_wire() {
        // Incomplete payload for the declared wire type.
        for wire in [
            r#"{"unknown": {"id": 99, "type": "i32", "value": [0, 0]}}"#,
            // Trailing bytes after a complete value.
            r#"{"unknown": {"id": 99, "type": "i32", "value": [0, 0, 0, 7, 0]}}"#,
            // A string length longer than the payload.
            r#"{"unknown": {"id": 99, "type": "string", "value": [0, 0, 0, 2, 65]}}"#,
            // A list count the payload cannot satisfy.
            r#"{"unknown": {"id": 99, "type": "list", "value": [8, 0, 0, 0, 2]}}"#,
            // A map with an invalid element type.
            r#"{"unknown": {"id": 99, "type": "map", "value": [0, 8, 0, 0, 0, 1]}}"#,
        ] {
            assert!(
                serde_json::from_str::<ColumnStatisticsData>(wire).is_err(),
                "an invalid captured payload must be rejected: {wire}"
            );
        }

        // A known field id with its branch wire type reads back as that known
        // branch, so it is not a valid unknown branch. The payload itself is a
        // well-formed empty struct and would pass the payload scan.
        let known = r#"{"unknown": {"id": 1, "type": "struct", "value": [0]}}"#;
        assert!(
            serde_json::from_str::<ColumnStatisticsData>(known).is_err(),
            "a known branch id with its branch wire type must not be accepted as unknown"
        );
    }

    #[tokio::test]
    async fn known_ids_with_a_different_wire_type_stay_unknown() {
        // Field id 1 is the boolean branch id, but a string wire type does not
        // match it, so the wire decoder keeps the field as the unknown branch.
        let wire = r#"{"unknown": {"id": 1, "type": "string", "value": [0, 0, 0, 6, 102, 117, 116, 117, 114, 101]}}"#;
        let branch: ColumnStatisticsData =
            serde_json::from_str(wire).expect("deserialize unknown branch");
        assert_eq!(branch.view(), ColumnStatisticsDataRef::Unknown);
        assert_eq!(branch.unknown_fields().len(), 1);
        assert_eq!(
            branch.unknown_fields().get(1).unwrap().ty(),
            WireType::String
        );

        // The wire round trip re-emits the branch verbatim and reads it back as
        // the same unknown branch, not as the boolean branch at id 1.
        let decoded: ColumnStatisticsData = decode(&encode(&branch)).await;
        assert_eq!(decoded, branch);
        assert_eq!(decoded.view(), ColumnStatisticsDataRef::Unknown);
        let json = serde_json::to_value(&decoded).expect("serialize unknown branch");
        assert_eq!(json["unknown"]["id"], 1);
        assert_eq!(json["unknown"]["type"], "string");

        // A serde-authored unknown branch with an unrecognised id round-trips
        // through the wire as well.
        let wire =
            r#"{"unknown": {"id": 99, "type": "struct", "value": [8, 0, 1, 0, 0, 0, 7, 0]}}"#;
        let branch: ColumnStatisticsData =
            serde_json::from_str(wire).expect("deserialize unknown branch");
        let decoded: ColumnStatisticsData = decode(&encode(&branch)).await;
        assert_eq!(decoded, branch);
        assert_eq!(decoded.view(), ColumnStatisticsDataRef::Unknown);
    }
}
