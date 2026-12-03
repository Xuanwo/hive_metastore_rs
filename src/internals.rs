//! Unstable codec hooks used by the in-repository fuzz targets and benchmarks.
//!
//! This module is compiled only with the `__internal` feature. It is not part
//! of the public API, carries no stability promise, and must not be enabled by
//! applications. The hooks stay on the crate side so fuzzing and benchmarking
//! can exercise the real private wire engine instead of a copy of it.

use std::fmt::Debug;

use tokio::io::AsyncReadExt;

use crate::WireLimits;
use crate::client::rpc::{
    GetDatabaseResult, GetPartitionsResult, GetTableReqResult, GetTableResult,
};
use crate::model::{Database, Partition, Table};
use crate::transport::Framed;
use crate::wire::{
    AllocationBudget, MessageType, Reply, TBinaryEncoder, ThriftValue, WireConfig, WireError,
    WireReader, encode_message, read_response_payload,
};

fn config(limits: WireLimits) -> WireConfig {
    limits.into_wire_config()
}

fn error_text(error: impl Debug) -> String {
    format!("{error:?}")
}

fn fuzz_limits() -> WireLimits {
    WireLimits::default()
        .with_max_message_bytes(64 * 1024)
        .with_max_field_bytes(16 * 1024)
        .with_max_container_len(1024)
        .with_max_depth(16)
        .with_max_allocated_bytes(256 * 1024)
        .with_max_unknown_bytes(32 * 1024)
}

fn encode_value<T: ThriftValue>(value: &T, config: WireConfig) -> Result<Vec<u8>, WireError> {
    let mut encoder = TBinaryEncoder::new(config);
    value.encode(&mut encoder)?;
    Ok(encoder.into_bytes())
}

async fn decode_exact<T: ThriftValue>(bytes: &[u8], config: WireConfig) -> Result<T, WireError> {
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    let value = Box::pin(T::decode(&mut reader)).await?;
    if reader.bytes_read() != bytes.len() {
        return Err(WireError::Internal {
            reason: "decoded value left trailing bytes",
        });
    }
    Ok(value)
}

fn is_decode_budget_refusal(error: &WireError) -> bool {
    matches!(
        error,
        WireError::AllocationLimitExceeded { .. } | WireError::MessageBytesLimitExceeded { .. }
    )
}

fn is_encode_budget_refusal(error: &WireError) -> bool {
    matches!(
        error,
        WireError::EncodeMessageLimitExceeded { .. }
            | WireError::FieldBytesLimitExceeded { .. }
            | WireError::ContainerLengthLimitExceeded { .. }
    )
}

async fn check_round_trip<T>(data: &[u8], config: WireConfig)
where
    T: ThriftValue + PartialEq + Debug,
{
    let Ok(value) = decode_exact::<T>(data, config).await else {
        return;
    };

    let encoded = match encode_value(&value, config) {
        Ok(encoded) => encoded,
        Err(error) if is_encode_budget_refusal(&error) => return,
        Err(error) => panic!("unexpected encode error after a successful decode: {error:?}"),
    };

    // Encoding is not bounded by the decoder's conservative allocation
    // estimate, so a normalized value may legitimately need a larger decode
    // budget than the input that produced it.
    let normalized = match decode_exact::<T>(&encoded, config).await {
        Ok(normalized) => normalized,
        Err(error) if is_decode_budget_refusal(&error) => return,
        Err(error) => panic!("unexpected decode error after a successful encode: {error:?}"),
    };

    // Encoding may normalize a decoded value: a known field wins over a
    // mismatched unknown value at the same id, and a result may drop reserved
    // unknown fields once it has a semantic outcome. Encoding must be
    // idempotent from that normalized value onward.
    let reencoded = match encode_value(&normalized, config) {
        Ok(encoded) => encoded,
        Err(error) if is_encode_budget_refusal(&error) => return,
        Err(error) => panic!("unexpected encode error after normalization: {error:?}"),
    };
    assert_eq!(
        reencoded, encoded,
        "encoding a decoded value must be idempotent after normalization"
    );

    match decode_exact::<T>(&reencoded, config).await {
        Ok(roundtrip) => assert_eq!(
            roundtrip, normalized,
            "a re-encoded value must decode back to the normalized value"
        ),
        Err(error) if is_decode_budget_refusal(&error) => {}
        Err(error) => panic!("unexpected decode error after re-encoding: {error:?}"),
    }
}

/// A prepared `get_partitions` reply whose partitions are not copied again by
/// the timed encode operation.
pub struct PreparedGetPartitionsReply(GetPartitionsResult);

/// Builds a `get_partitions` reply outside a timed benchmark.
pub fn prepare_get_partitions_reply(partitions: Vec<Partition>) -> PreparedGetPartitionsReply {
    PreparedGetPartitionsReply(GetPartitionsResult::success(partitions))
}

/// Encodes a prepared `get_partitions` reply payload without its frame prefix.
pub fn encode_get_partitions_reply(
    reply: &PreparedGetPartitionsReply,
    limits: WireLimits,
) -> Result<Vec<u8>, String> {
    encode_message(
        config(limits),
        "get_partitions",
        MessageType::Reply,
        1,
        &reply.0,
    )
    .map_err(error_text)
}

/// Decodes a `get_partitions` reply payload and returns its partitions.
pub async fn decode_get_partitions_reply(
    payload: &[u8],
    limits: WireLimits,
) -> Result<Vec<Partition>, String> {
    match read_response_payload::<GetPartitionsResult>(payload, config(limits), "get_partitions", 1)
        .await
        .map_err(error_text)?
    {
        Reply::Success(partitions) => Ok(partitions),
        Reply::Declared(_) => Err("get_partitions returned a declared exception".to_owned()),
    }
}

/// A prepared `get_table_req` reply whose table is not copied again by the
/// timed encode operation.
pub struct PreparedGetTableReply(GetTableReqResult);

/// Builds a `get_table_req` reply outside a timed benchmark.
pub fn prepare_get_table_reply(table: Table) -> PreparedGetTableReply {
    PreparedGetTableReply(GetTableReqResult::success(GetTableResult {
        table,
        unknown_fields: Default::default(),
    }))
}

/// Encodes a prepared `get_table_req` reply payload without its frame prefix.
pub fn encode_get_table_reply(
    reply: &PreparedGetTableReply,
    limits: WireLimits,
) -> Result<Vec<u8>, String> {
    encode_message(
        config(limits),
        "get_table_req",
        MessageType::Reply,
        1,
        &reply.0,
    )
    .map_err(error_text)
}

/// Decodes a `get_table_req` reply payload and returns its table.
pub async fn decode_get_table_reply(payload: &[u8], limits: WireLimits) -> Result<Table, String> {
    match read_response_payload::<GetTableReqResult>(payload, config(limits), "get_table_req", 1)
        .await
        .map_err(error_text)?
    {
        Reply::Success(result) => Ok(result.table),
        Reply::Declared(_) => Err("get_table_req returned a declared exception".to_owned()),
    }
}

/// Exercises model and reply decoders with arbitrary, bounded input.
///
/// A value decoded under these limits must encode again. When the re-encoded
/// bytes fit the same decode budget, the decoded value must be identical.
pub async fn fuzz_wire_decode(data: &[u8]) {
    let config = config(fuzz_limits());
    check_round_trip::<Database>(data, config).await;
    check_round_trip::<Table>(data, config).await;
    check_round_trip::<Partition>(data, config).await;
    check_round_trip::<GetDatabaseResult>(data, config).await;
    check_round_trip::<GetTableReqResult>(data, config).await;
    check_round_trip::<GetPartitionsResult>(data, config).await;

    let _ = read_response_payload::<GetPartitionsResult>(data, config, "get_partitions", 1).await;
    let _ = read_response_payload::<GetTableReqResult>(data, config, "get_table_req", 1).await;
    let _ = read_response_payload::<GetDatabaseResult>(data, config, "get_database", 1).await;
}

/// Walks an arbitrary stream of `TFramedTransport` frames and decodes every
/// bounded payload as a `get_partitions` reply.
pub async fn fuzz_framed_stream(data: &[u8]) {
    let config = config(fuzz_limits());
    let mut stream = data;
    let Ok(mut framed) = Framed::new(&mut stream, 4096) else {
        return;
    };

    for _ in 0..64 {
        let Ok(Some(mut frame)) = framed.next_frame().await else {
            return;
        };
        let expected = frame.frame_len();
        let mut payload = Vec::new();
        if frame.read_to_end(&mut payload).await.is_err() || payload.len() != expected {
            return;
        }
        let _ = read_response_payload::<GetPartitionsResult>(&payload, config, "get_partitions", 1)
            .await;
    }
}

/// Parses an arbitrary comma-separated endpoint list.
pub fn fuzz_endpoint_list(value: &str) {
    let _ = crate::Endpoint::parse_list(value);
}

/// Parses an arbitrary stream of TSASL handshake messages.
pub async fn fuzz_sasl_handshake(data: &[u8]) {
    let _ = crate::sasl::fuzz_handshake_stream(data).await;
}
