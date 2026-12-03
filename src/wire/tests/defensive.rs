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
    assert_eq!(tags, &BTreeSet::from(["b".to_owned(), "a".to_owned()]));
    assert!(tags.contains("a"));

    let by_name = outer.by_name.as_ref().unwrap();
    assert_eq!(
        by_name.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert_eq!(by_name.get(&"a".to_owned()).unwrap().name, "a-last");
    let expected = BTreeMap::from([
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
    let first = BTreeMap::from([("b".to_owned(), 2), ("a".to_owned(), 1)]);
    let second = BTreeMap::from([("a".to_owned(), 1), ("b".to_owned(), 2)]);
    assert_eq!(first, second);

    let first = BTreeSet::from(["b".to_owned(), "a".to_owned()]);
    let second = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
    assert_eq!(first, second);

    // The standard collections keep the last map value and first equivalent
    // set member. Borrowed lookups work without allocating a key.
    let map = BTreeMap::from([("b", 2), ("a", 1), ("a", 3)]);
    assert_eq!(map.len(), 2);
    assert_eq!(map.get("a"), Some(&3));
    let set = BTreeSet::from(["b", "a", "a"]);
    assert_eq!(set.iter().copied().collect::<Vec<_>>(), vec!["a", "b"]);
    assert!(set.contains("a"));
}

#[tokio::test]
async fn btree_map_and_set_storage_is_charged_before_storage() {
    let mut map_body = TBinaryEncoder::new(config());
    map_body.map_begin(WireType::I32, WireType::I32, 2).unwrap();
    map_body.write_i32(2).unwrap();
    map_body.write_i32(20).unwrap();
    map_body.write_i32(1).unwrap();
    map_body.write_i32(10).unwrap();
    let map_bytes = map_body.into_bytes();

    let map_limit = crate::wire::collections::map_allocation::<i32, i32>(2);
    let mut limited = config();
    limited.max_allocated_bytes = map_limit - 1;
    let error = try_decode_with::<BTreeMap<i32, i32>>(&map_bytes, limited)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::AllocationLimitExceeded { limit: actual } if actual == map_limit - 1
    ));

    let mut exact = config();
    exact.max_allocated_bytes = map_limit;
    let decoded: BTreeMap<i32, i32> = try_decode_with(&map_bytes, exact).await.unwrap();
    assert_eq!(decoded.get(&1), Some(&10));
    assert_eq!(decoded.get(&2), Some(&20));

    let mut set_body = TBinaryEncoder::new(config());
    set_body.set_begin(WireType::I32, 2).unwrap();
    set_body.write_i32(2).unwrap();
    set_body.write_i32(1).unwrap();
    let set_bytes = set_body.into_bytes();

    let set_limit = crate::wire::collections::set_allocation::<i32>(2);
    let mut limited = config();
    limited.max_allocated_bytes = set_limit - 1;
    let error = try_decode_with::<BTreeSet<i32>>(&set_bytes, limited)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::AllocationLimitExceeded { limit: actual } if actual == set_limit - 1
    ));

    let mut exact = config();
    exact.max_allocated_bytes = set_limit;
    let decoded: BTreeSet<i32> = try_decode_with(&set_bytes, exact).await.unwrap();
    assert_eq!(decoded.into_iter().collect::<Vec<_>>(), [1, 2]);
}

#[tokio::test]
async fn btree_map_length_is_rejected_before_entries_are_read() {
    let mut body = TBinaryEncoder::new(config());
    body.map_begin(WireType::I32, WireType::I32, 1000).unwrap();
    let bytes = body.into_bytes();

    let mut limited = config();
    limited.max_allocated_bytes = 512;
    let error = try_decode_with::<BTreeMap<i32, i32>>(&bytes, limited)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::AllocationLimitExceeded { limit: 512 }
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

fn encode_error<T: ThriftValue>(value: &T, config: WireConfig) -> Result<(), WireError> {
    let mut encoder = TBinaryEncoder::new(config);
    value.encode(&mut encoder)
}

fn depth_fixture(inner: Option<Inner>, inners: Option<Vec<Inner>>) -> Outer {
    Outer {
        id: "outer".to_owned(),
        inner,
        inners,
        tags: None,
        by_name: None,
        kind: None,
        numbers: None,
        payload: None,
        ratio: None,
        big: None,
        ints: None,
        choice: None,
        unknown_fields: Default::default(),
    }
}

#[test]
fn encode_depth_budget_counts_structs_and_containers() {
    let inner = Inner {
        name: "inner".to_owned(),
        value: None,
        flag: None,
        unknown_fields: Default::default(),
    };

    let mut flat = config();
    flat.max_depth = 1;
    encode_error(&depth_fixture(None, None), flat).expect("a flat struct is one scope");

    let mut one_scope = config();
    one_scope.max_depth = 1;
    let error = encode_error(&depth_fixture(Some(inner.clone()), None), one_scope).unwrap_err();
    assert!(matches!(error, WireError::DepthLimitExceeded { limit: 1 }));

    let mut one_scope = config();
    one_scope.max_depth = 1;
    let error =
        encode_error(&depth_fixture(None, Some(vec![inner.clone()])), one_scope).unwrap_err();
    assert!(matches!(error, WireError::DepthLimitExceeded { limit: 1 }));

    let mut two_scopes = config();
    two_scopes.max_depth = 2;
    encode_error(&depth_fixture(Some(inner.clone()), None), two_scopes)
        .expect("a struct and its nested struct fit two scopes");

    let mut with_ints = depth_fixture(None, None);
    with_ints.ints = Some(vec![1, 2, 3]);
    let mut two_scopes = config();
    two_scopes.max_depth = 2;
    encode_error(&with_ints, two_scopes).expect("a struct and its list fit two scopes");

    // A list element is another scope, so nested struct plus list plus element
    // needs three.
    let mut two_scopes = config();
    two_scopes.max_depth = 2;
    let error =
        encode_error(&depth_fixture(None, Some(vec![inner.clone()])), two_scopes).unwrap_err();
    assert!(matches!(error, WireError::DepthLimitExceeded { limit: 2 }));

    let mut three_scopes = config();
    three_scopes.max_depth = 3;
    encode_error(&depth_fixture(None, Some(vec![inner])), three_scopes)
        .expect("a struct, its list, and an element fit three scopes");
}

#[tokio::test]
async fn composite_field_span_respects_the_field_byte_budget() {
    let inner = Inner {
        name: "x".repeat(20),
        value: None,
        flag: None,
        unknown_fields: Default::default(),
    };
    let outer = depth_fixture(Some(inner), None);
    let encoded = encode(&outer);

    let mut limited = config();
    limited.max_field_bytes = 24;
    let error = encode_error(&outer, limited).unwrap_err();
    assert!(matches!(
        error,
        WireError::FieldBytesLimitExceeded { limit: 24 }
    ));

    let error = try_decode_with::<Outer>(&encoded, limited)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::FieldBytesLimitExceeded { limit: 24 }
    ));

    let mut exact = config();
    exact.max_field_bytes = 28;
    encode_error(&outer, exact).expect("the complete composite field fits exactly");
}

async fn preserved_value_message(ty: WireType, value: &[u8]) -> Vec<u8> {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("outer").unwrap();
    body.field_begin(ty, 99).unwrap();
    body.write_bytes(value).unwrap();
    body.field_stop().unwrap();
    body.into_bytes()
}

#[tokio::test]
async fn preserved_container_is_checked_when_re_encoded() {
    let mut value = TBinaryEncoder::new(config());
    value.list_begin(WireType::I32, 5).unwrap();
    for item in 0..5 {
        value.write_i32(item).unwrap();
    }
    value.list_end();
    let raw = value.into_bytes();
    let bytes = preserved_value_message(WireType::List, &raw).await;
    let outer: Outer = decode(&bytes).await;

    encode(&outer);

    let mut tight = config();
    tight.max_container_len = 2;
    let error = encode_error(&outer, tight).unwrap_err();
    assert!(matches!(
        error,
        WireError::ContainerLengthLimitExceeded { limit: 2 }
    ));
}

#[tokio::test]
async fn preserved_nesting_is_checked_when_re_encoded() {
    let mut inner = TBinaryEncoder::new(config());
    inner.field_begin(WireType::I32, 1).unwrap();
    inner.write_i32(1).unwrap();
    inner.field_stop().unwrap();
    let inner = inner.into_bytes();

    let mut value = TBinaryEncoder::new(config());
    value.field_begin(WireType::Struct, 1).unwrap();
    value.write_bytes(&inner).unwrap();
    value.field_stop().unwrap();
    let raw = value.into_bytes();
    let bytes = preserved_value_message(WireType::Struct, &raw).await;
    let outer: Outer = decode(&bytes).await;

    encode(&outer);

    let mut tight = config();
    tight.max_depth = 2;
    let error = encode_error(&outer, tight).unwrap_err();
    assert!(matches!(error, WireError::DepthLimitExceeded { limit: 2 }));

    let mut exact = config();
    exact.max_depth = 3;
    encode_error(&outer, exact).expect("the preserved nesting fits three scopes");
}
