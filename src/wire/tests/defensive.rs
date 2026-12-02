use super::models::*;
use super::support::{config, decode, encode};
use super::*;
use crate::wire::{
    MessageType, Reply, ThriftValue, WireError, WireReader, WireType, encode_message,
    read_request_payload, read_response_framed, read_response_payload,
};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../tests/fixtures/wire/", $name))
    };
}

#[tokio::test]
async fn enclosing_field_limit_applies_inside_known_composites() {
    let bytes = fixture!("outer.bin");
    let mut config = config();
    config.max_field_bytes = 12;
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = &bytes[..];
    let mut reader = WireReader::new(&mut input, config, &budget);
    let error = <Outer as ThriftValue>::decode(&mut reader)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::FieldBytesLimitExceeded { limit: 12 }
    ));
    // The decoder stopped at the oversized nested field instead of consuming
    // the complete outer field first.
    assert!(reader.bytes_read() < bytes.len());
}

#[tokio::test]
async fn unknown_retention_is_message_scoped_across_nesting() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("outer").unwrap();
    body.field_begin(WireType::Struct, 2).unwrap();
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("inner").unwrap();
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("a").unwrap();
    body.field_stop().unwrap();
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("b").unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let mut config = config();
    config.max_unknown_bytes = 64;
    let error = try_decode_with::<Outer>(&bytes, config).await.unwrap_err();
    assert!(matches!(
        error,
        WireError::UnknownRetentionLimitExceeded { limit: 64 }
    ));
}

#[tokio::test]
async fn recursive_box_model_roundtrips() {
    let node = Node {
        value: 1,
        next: Some(Box::new(Node {
            value: 2,
            next: Some(Box::new(Node {
                value: 3,
                next: None,
                unknown_fields: Default::default(),
            })),
            unknown_fields: Default::default(),
        })),
        unknown_fields: Default::default(),
    };
    let bytes = encode(&node);
    let decoded: Node = decode(&bytes).await;
    assert_eq!(decoded, node);
}

#[tokio::test]
async fn recursive_box_model_respects_depth_and_allocation_budgets() {
    let node = Node {
        value: 1,
        next: Some(Box::new(Node {
            value: 2,
            next: None,
            unknown_fields: Default::default(),
        })),
        unknown_fields: Default::default(),
    };
    let bytes = encode(&node);

    let mut limited = config();
    limited.max_depth = 1;
    let error = try_decode_with::<Node>(&bytes, limited).await.unwrap_err();
    assert!(matches!(error, WireError::DepthLimitExceeded { limit: 1 }));

    let mut limited = config();
    limited.max_allocated_bytes = 300;
    let error = try_decode_with::<Node>(&bytes, limited).await.unwrap_err();
    assert!(matches!(error, WireError::AllocationLimitExceeded { .. }));
}

#[tokio::test]
async fn framed_application_exception_checks_whole_payload() {
    let mut payload = fixture!("exception_unknown_method.bin").to_vec();
    payload.push(0);
    let frame_len = payload.len();
    let mut input = payload.as_slice();
    let error =
        read_response_framed::<_, GetOuterResult>(&mut input, config(), "get_outer", 7, frame_len)
            .await
            .unwrap_err();
    assert!(matches!(
        error,
        WireError::FrameBoundaryViolation {
            expected,
            actual,
        } if expected == frame_len && actual == frame_len - 1
    ));
}

#[tokio::test]
async fn framed_missing_result_checks_whole_payload() {
    let mut payload = fixture!("reply_missing.bin").to_vec();
    payload.push(0);
    let frame_len = payload.len();
    let mut input = payload.as_slice();
    let error =
        read_response_framed::<_, GetOuterResult>(&mut input, config(), "get_outer", 7, frame_len)
            .await
            .unwrap_err();
    assert!(matches!(
        error,
        WireError::FrameBoundaryViolation {
            expected,
            actual,
        } if expected == frame_len && actual == frame_len - 1
    ));
}

#[tokio::test]
async fn framed_semantic_check_does_not_mask_parse_errors() {
    let mut payload = fixture!("reply_missing.bin").to_vec();
    let result_start = 4 + 4 + "get_outer".len() + 4;
    assert_eq!(payload[result_start], 0);
    payload[result_start] = 0x7f;
    payload.push(0);
    let frame_len = payload.len();
    let mut input = payload.as_slice();
    let error =
        read_response_framed::<_, GetOuterResult>(&mut input, config(), "get_outer", 7, frame_len)
            .await
            .unwrap_err();
    assert!(matches!(error, WireError::InvalidWireType { value: 0x7f }));
}

#[tokio::test]
async fn payload_entry_points_enforce_exact_consumption() {
    let payload = fixture!("reply.bin");
    let reply: Reply<Outer, GetOuterError> =
        read_response_payload::<GetOuterResult>(payload, config(), "get_outer", 7)
            .await
            .unwrap();
    assert!(matches!(reply, Reply::Success(outer) if outer.id == "outer-1"));

    let mut extra = payload.to_vec();
    extra.push(0);
    let error = read_response_payload::<GetOuterResult>(&extra, config(), "get_outer", 7)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::FrameBoundaryViolation {
            expected,
            actual,
        } if expected == payload.len() + 1 && actual == payload.len()
    ));

    let args = GetOuterArgs {
        id: "outer-1".to_owned(),
        unknown_fields: Default::default(),
    };
    let payload = encode_message(config(), "get_outer", MessageType::Call, 7, &args).unwrap();
    let mut extra = payload.clone();
    extra.push(0);
    let error = read_request_payload::<GetOuterArgs>(&extra, config())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::FrameBoundaryViolation {
            expected,
            actual,
        } if expected == payload.len() + 1 && actual == payload.len()
    ));
}

async fn try_decode_with<T: ThriftValue>(bytes: &[u8], config: WireConfig) -> Result<T, WireError> {
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    T::decode(&mut reader).await
}

#[tokio::test]
async fn unknown_retention_budget_names_the_unknown_limit() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("id").unwrap();
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("too-long").unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let mut limited = config();
    limited.max_unknown_bytes = 8;
    let error = try_decode_with::<Outer>(&bytes, limited).await.unwrap_err();
    assert!(matches!(
        error,
        WireError::UnknownRetentionLimitExceeded { limit: 8 }
    ));
}

fn named_inner(name: &str) -> Inner {
    Inner {
        name: name.to_owned(),
        value: None,
        flag: None,
        unknown_fields: Default::default(),
    }
}

#[tokio::test]
async fn unordered_map_and_set_input_is_canonicalized() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("outer").unwrap();

    body.field_begin(WireType::Set, 4).unwrap();
    body.set_begin(WireType::String, 3).unwrap();
    for value in ["b", "a", "b"] {
        body.write_string(value).unwrap();
    }

    body.field_begin(WireType::Map, 5).unwrap();
    body.map_begin(WireType::String, WireType::Struct, 3)
        .unwrap();
    body.write_string("b").unwrap();
    named_inner("b").encode(&mut body).unwrap();
    body.write_string("a").unwrap();
    named_inner("a-first").encode(&mut body).unwrap();
    body.write_string("a").unwrap();
    named_inner("a-last").encode(&mut body).unwrap();

    body.field_begin(WireType::Map, 7).unwrap();
    body.map_begin(WireType::I32, WireType::List, 3).unwrap();
    for (key, value) in [(2, "two"), (1, "one"), (2, "two-last")] {
        body.write_i32(key).unwrap();
        body.list_begin(WireType::String, 1).unwrap();
        body.write_string(value).unwrap();
    }
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let outer: Outer = decode(&bytes).await;
    let tags = outer.tags.as_ref().unwrap();
    assert_eq!(
        tags.iter().cloned().collect::<Vec<_>>(),
        vec!["a".to_owned(), "b".to_owned()]
    );
    assert_eq!(tags, &WireSet::from(["b".to_owned(), "a".to_owned()]));

    let by_name = outer.by_name.as_ref().unwrap();
    assert_eq!(
        by_name
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert_eq!(by_name.get(&"a".to_owned()).unwrap().name, "a-last");
    let expected = WireMap::from([
        ("b".to_owned(), named_inner("b")),
        ("a".to_owned(), named_inner("a-last")),
    ]);
    assert_eq!(by_name, &expected);

    let numbers = outer.numbers.as_ref().unwrap();
    assert_eq!(numbers.get(&2).unwrap(), &vec!["two-last".to_owned()]);
    assert_eq!(numbers.len(), 2);

    let encoded = encode(&outer);
    let decoded: Outer = decode(&encoded).await;
    assert_eq!(decoded, outer);
}

#[tokio::test]
async fn map_and_set_equality_ignores_construction_order() {
    let first = WireMap::from([("b".to_owned(), 2), ("a".to_owned(), 1)]);
    let second = WireMap::from([("a".to_owned(), 1), ("b".to_owned(), 2)]);
    assert_eq!(first, second);

    let first = WireSet::from(["b".to_owned(), "a".to_owned()]);
    let second = WireSet::from(["a".to_owned(), "b".to_owned()]);
    assert_eq!(first, second);

    // Batch construction shares canonicalization and keeps the last map value
    // and first equivalent set member without repeated sorted insertions.
    let map = WireMap::from([("b", 2), ("a", 1), ("a", 3)]);
    assert_eq!(map.len(), 2);
    assert_eq!(map.get(&"a"), Some(&3));
    let set = WireSet::from(["b", "a", "a"]);
    assert_eq!(set.iter().copied().collect::<Vec<_>>(), vec!["a", "b"]);
}

#[tokio::test]
async fn map_entry_and_conversion_storage_is_charged() {
    let mut body = TBinaryEncoder::new(config());
    body.map_begin(WireType::I32, WireType::I32, 2).unwrap();
    body.write_i32(2).unwrap();
    body.write_i32(20).unwrap();
    body.write_i32(1).unwrap();
    body.write_i32(10).unwrap();
    let bytes = body.into_bytes();

    let entry_bytes = crate::wire::collections::map_entry_storage::<i32, i32>() * 2;
    let canonical_bytes = std::mem::size_of::<(i32, i32)>() * 2;
    let limit = entry_bytes + canonical_bytes - 1;
    let mut limited = config();
    limited.max_allocated_bytes = limit;
    let error = try_decode_with::<WireMap<i32, i32>>(&bytes, limited)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::AllocationLimitExceeded { limit: actual } if actual == limit
    ));
}

#[tokio::test]
async fn framed_missing_result_keeps_method_diagnostic() {
    let payload = fixture!("reply_missing.bin");
    let mut input = payload.as_slice();
    let error = read_response_framed::<_, GetOuterResult>(
        &mut input,
        config(),
        "get_outer",
        7,
        payload.len(),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        WireError::MissingResult { method } if method == "get_outer"
    ));
}
