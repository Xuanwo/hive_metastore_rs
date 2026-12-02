use super::models::*;
use super::support::config;
use crate::wire::{
    MessageType, Reply, WireError, encode_message, read_request_framed, read_response_framed,
};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../tests/fixtures/wire/", $name))
    };
}

#[tokio::test]
async fn framed_reply_consumes_exactly_one_frame() {
    let payload = fixture!("reply.bin");
    let mut input = &payload[..];
    let reply: Reply<Outer, GetOuterError> = read_response_framed::<_, GetOuterResult>(
        &mut input,
        config(),
        "get_outer",
        7,
        payload.len(),
    )
    .await
    .unwrap();
    assert!(matches!(reply, Reply::Success(outer) if outer.id == "outer-1"));
    assert!(input.is_empty());
}

#[tokio::test]
async fn framed_multi_frame_io_keeps_later_frames_intact() {
    let payload = fixture!("reply.bin");
    let mut stream = payload.to_vec();
    stream.extend_from_slice(payload);
    let mut input = stream.as_slice();

    let first: Reply<Outer, GetOuterError> = read_response_framed::<_, GetOuterResult>(
        &mut input,
        config(),
        "get_outer",
        7,
        payload.len(),
    )
    .await
    .unwrap();
    assert!(matches!(first, Reply::Success(outer) if outer.id == "outer-1"));
    assert_eq!(input.len(), payload.len());

    let second: Reply<Outer, GetOuterError> = read_response_framed::<_, GetOuterResult>(
        &mut input,
        config(),
        "get_outer",
        7,
        payload.len(),
    )
    .await
    .unwrap();
    assert!(matches!(second, Reply::Success(outer) if outer.id == "outer-1"));
    assert!(input.is_empty());
}

#[tokio::test]
async fn framed_short_length_is_rejected() {
    let payload = fixture!("reply.bin");
    let mut input = &payload[..];
    let error = read_response_framed::<_, GetOuterResult>(
        &mut input,
        config(),
        "get_outer",
        7,
        payload.len() - 1,
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        WireError::UnexpectedEof | WireError::MessageBytesLimitExceeded { .. }
    ));
}

#[tokio::test]
async fn framed_long_length_is_rejected() {
    let payload = fixture!("reply.bin");
    let mut stream = payload.to_vec();
    stream.push(0);
    let mut input = stream.as_slice();
    let error = read_response_framed::<_, GetOuterResult>(
        &mut input,
        config(),
        "get_outer",
        7,
        stream.len(),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        WireError::FrameBoundaryViolation {
            expected,
            actual,
        } if expected == stream.len() && actual == payload.len()
    ));
}

#[tokio::test]
async fn framed_request_roundtrips_encoded_payload() {
    let args = GetOuterArgs {
        id: "outer-1".to_owned(),
        unknown_fields: Default::default(),
    };
    let payload = encode_message(config(), "get_outer", MessageType::Call, 7, &args).unwrap();
    let mut input = payload.as_slice();
    let (header, decoded): (_, GetOuterArgs) =
        read_request_framed(&mut input, config(), payload.len())
            .await
            .unwrap();
    assert_eq!(header.seqid, 7);
    assert_eq!(decoded, args);
    assert!(input.is_empty());
}

#[tokio::test]
async fn framed_response_roundtrips_encoded_payload() {
    let payload = fixture!("reply.bin");
    let mut input = payload.as_slice();
    let reply: Reply<Outer, GetOuterError> = read_response_framed::<_, GetOuterResult>(
        &mut input,
        config(),
        "get_outer",
        7,
        payload.len(),
    )
    .await
    .unwrap();
    assert!(matches!(reply, Reply::Success(_)));
}

#[tokio::test]
async fn frame_larger_than_message_budget_is_rejected() {
    let payload = fixture!("reply.bin");
    let mut config = config();
    config.max_message_bytes = payload.len() - 1;
    let mut input = payload.as_slice();
    let error = read_response_framed::<_, GetOuterResult>(
        &mut input,
        config,
        "get_outer",
        7,
        payload.len(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, WireError::MessageBytesLimitExceeded { .. }));
}
