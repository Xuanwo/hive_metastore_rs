use tokio::io::{AsyncBufRead, AsyncWriteExt, BufReader, DuplexStream, duplex};

use crate::wire::{
    AllocationBudget, Reply, TBinaryEncoder, ThriftValue, WireConfig, WireError, WireReader,
    WireType, read_request, read_response, write_request,
};

use super::models::*;
use super::support::config;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../tests/fixtures/wire/", $name))
    };
}

fn message(method: &str, message_type: u8, seqid: i32, body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend((0x8001_0000u32 | u32::from(message_type)).to_be_bytes());
    bytes.extend((method.len() as i32).to_be_bytes());
    bytes.extend(method.as_bytes());
    bytes.extend(seqid.to_be_bytes());
    bytes.extend(body);
    bytes
}

async fn write_one_byte(mut writer: DuplexStream, bytes: Vec<u8>) {
    for byte in bytes {
        writer.write_all(&[byte]).await.unwrap();
    }
    writer.shutdown().await.unwrap();
}

async fn write_random_chunks(mut writer: DuplexStream, bytes: Vec<u8>) {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut offset = 0;
    while offset < bytes.len() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let chunk = ((state % 7) as usize + 1).min(bytes.len() - offset);
        writer
            .write_all(&bytes[offset..offset + chunk])
            .await
            .unwrap();
        offset += chunk;
        tokio::task::yield_now().await;
    }
    writer.shutdown().await.unwrap();
}

async fn decode_from_stream<T: ThriftValue, R: AsyncBufRead + Send + Unpin>(reader: &mut R) -> T {
    let config = config();
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut parser = WireReader::new(reader, config, &budget);
    Box::pin(T::decode(&mut parser)).await.unwrap()
}

#[tokio::test]
async fn one_byte_chunks_decode_reply() {
    let (client, server) = duplex(16);
    let writer = tokio::spawn(write_one_byte(server, fixture!("reply.bin").to_vec()));
    let mut reader = BufReader::new(client);
    let reply: Reply<Outer, GetOuterError> =
        read_response::<_, GetOuterResult>(&mut reader, config(), "get_outer", 7)
            .await
            .unwrap();
    assert!(matches!(reply, Reply::Success(outer) if outer.id == "outer-1"));
    writer.await.unwrap();
}

#[tokio::test]
async fn random_chunks_decode_struct() {
    let (client, server) = duplex(16);
    let writer = tokio::spawn(write_random_chunks(server, fixture!("outer.bin").to_vec()));
    let mut reader = BufReader::new(client);
    let outer: Outer = decode_from_stream(&mut reader).await;
    assert_eq!(outer.id, "outer-1");
    assert_eq!(outer.unknown_fields().len(), 5);
    writer.await.unwrap();
}

#[tokio::test]
async fn coalesced_messages_stop_at_message_boundary() {
    let mut bytes = fixture!("call.bin").to_vec();
    bytes.extend_from_slice(fixture!("call.bin"));
    let (client, server) = duplex(64);
    let writer = tokio::spawn(write_random_chunks(server, bytes));
    let mut reader = BufReader::new(client);

    let (first, args): (_, GetOuterArgs) = read_request(&mut reader, config()).await.unwrap();
    assert_eq!(first.seqid, 7);
    assert_eq!(args.id, "outer-1");

    let (second, args): (_, GetOuterArgs) = read_request(&mut reader, config()).await.unwrap();
    assert_eq!(second.seqid, 7);
    assert_eq!(args.id, "outer-1");
    writer.await.unwrap();
}

#[tokio::test]
async fn premature_eof_is_reported() {
    let (client, server) = duplex(16);
    let writer = tokio::spawn(write_one_byte(
        server,
        fixture!("call_truncated.bin").to_vec(),
    ));
    let mut reader = BufReader::new(client);
    let error = read_request::<_, GetOuterArgs>(&mut reader, config())
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::UnexpectedEof));
    writer.await.unwrap();
}

#[tokio::test]
async fn malformed_wire_type_is_rejected() {
    let mut bytes = fixture!("call.bin").to_vec();
    let field_offset = 4 + 4 + "get_outer".len() + 4;
    assert_eq!(bytes[field_offset], WireType::String.as_u8());
    bytes[field_offset] = 0x7f;
    let mut input = &bytes[..];
    let error = read_request::<_, GetOuterArgs>(&mut input, config())
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::InvalidWireType { value: 0x7f }));
}

#[tokio::test]
async fn invalid_bool_is_rejected() {
    let args = Inner {
        name: "n".to_owned(),
        value: None,
        flag: Some(true),
        unknown_fields: Default::default(),
    };
    let mut bytes = Vec::new();
    write_request(&mut bytes, config(), "inner", 1, false, &args)
        .await
        .unwrap();
    let bool_offset = bytes.len() - 2;
    assert_eq!(bytes[bool_offset], 1);
    bytes[bool_offset] = 2;
    let mut input = &bytes[..];
    let error = read_request::<_, Inner>(&mut input, config())
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::InvalidBool { value: 2 }));
}

#[tokio::test]
async fn negative_string_length_is_rejected() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_i32(-1).unwrap();
    body.field_stop().unwrap();
    let bytes = message("get_outer", 1, 7, &body.into_bytes());
    let mut input = &bytes[..];
    let error = read_request::<_, GetOuterArgs>(&mut input, config())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::NegativeLength {
            what: "string",
            value: -1
        }
    ));
}

#[tokio::test]
async fn invalid_container_element_type_is_rejected() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::List, 3).unwrap();
    body.write_u8(0x7f).unwrap();
    body.write_i32(1).unwrap();
    body.field_stop().unwrap();
    let bytes = message("outer", 1, 7, &body.into_bytes());
    let mut input = &bytes[..];
    let error = read_request::<_, Outer>(&mut input, config())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::InvalidElementType { value: 0x7f }
    ));
}

#[tokio::test]
async fn invalid_utf8_is_rejected() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_i32(1).unwrap();
    body.write_u8(0xff).unwrap();
    body.field_stop().unwrap();
    let bytes = message("get_outer", 1, 7, &body.into_bytes());
    let mut input = &bytes[..];
    let error = read_request::<_, GetOuterArgs>(&mut input, config())
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::InvalidUtf8));
}

#[tokio::test]
async fn message_budget_is_enforced() {
    let mut config = config();
    config.max_message_bytes = 8;
    let mut input = &fixture!("call.bin")[..];
    let error = read_request::<_, GetOuterArgs>(&mut input, config)
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::MessageBytesLimitExceeded { .. }));
}

#[tokio::test]
async fn field_budget_is_enforced() {
    let mut config = config();
    config.max_field_bytes = 4;
    let mut input = &fixture!("call.bin")[..];
    let error = read_request::<_, GetOuterArgs>(&mut input, config)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::FieldBytesLimitExceeded { limit: 4 }
    ));
}

#[tokio::test]
async fn container_budget_is_enforced() {
    let mut config = config();
    config.max_container_len = 1;
    let error = try_decode_with::<Outer>(fixture!("outer.bin"), config)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WireError::ContainerLengthLimitExceeded { limit: 1 }
    ));
}

#[tokio::test]
async fn depth_budget_is_enforced() {
    let mut config = config();
    config.max_depth = 1;
    let error = try_decode_with::<Outer>(fixture!("outer.bin"), config)
        .await
        .unwrap_err();
    assert!(matches!(error, WireError::DepthLimitExceeded { limit: 1 }));
}

#[tokio::test]
async fn unknown_retention_budget_is_enforced() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("id").unwrap();
    body.field_begin(WireType::String, 99).unwrap();
    body.write_string("a").unwrap();
    body.field_begin(WireType::String, 100).unwrap();
    body.write_string("b").unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let mut config = config();
    config.max_unknown_bytes = 8;
    let error = try_decode_with::<Outer>(&bytes, config).await.unwrap_err();
    assert!(matches!(
        error,
        WireError::UnknownRetentionLimitExceeded { limit: 8 }
    ));
}

#[tokio::test]
async fn allocation_budget_is_enforced() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("id").unwrap();
    body.field_begin(WireType::List, 3).unwrap();
    body.write_u8(WireType::Struct.as_u8()).unwrap();
    body.write_i32(1000).unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let mut config = config();
    config.max_allocated_bytes = 10_000;
    let error = try_decode_with::<Outer>(&bytes, config).await.unwrap_err();
    assert!(
        matches!(error, WireError::AllocationLimitExceeded { limit: 10_000 }),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn impossible_container_count_is_rejected_before_allocation() {
    let mut body = TBinaryEncoder::new(config());
    body.field_begin(WireType::String, 1).unwrap();
    body.write_string("id").unwrap();
    body.field_begin(WireType::List, 3).unwrap();
    body.write_u8(WireType::Struct.as_u8()).unwrap();
    body.write_i32(1_000_000).unwrap();
    body.field_stop().unwrap();
    let bytes = body.into_bytes();

    let mut config = config();
    config.max_message_bytes = 1000;
    let error = try_decode_with::<Outer>(&bytes, config).await.unwrap_err();
    assert!(matches!(error, WireError::MessageBytesLimitExceeded { .. }));
}

async fn try_decode_with<T: ThriftValue>(bytes: &[u8], config: WireConfig) -> Result<T, WireError> {
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    Box::pin(T::decode(&mut reader)).await
}
