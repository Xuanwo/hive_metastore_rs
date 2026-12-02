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
    let mut input = &bytes[..];
    let mut reader = WireReader::new(&mut input, config);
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
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config);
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
