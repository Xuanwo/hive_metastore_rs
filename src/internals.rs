//! Unstable codec hooks used by the in-repository fuzz targets and benchmarks.
//!
//! This module is compiled only with the `__internal` feature. It is not part
//! of the public API, carries no stability promise, and must not be enabled by
//! applications. The hooks stay on the crate side so fuzzing and benchmarking
//! can exercise the real private wire engine instead of a copy of it.

use tokio::io::AsyncReadExt;

use crate::WireLimits;
use crate::client::rpc::{
    GetDatabaseResult, GetPartitionsResult, GetTableReqResult, GetTableResult,
};
use crate::model::{Database, Partition, Table};
use crate::transport::Framed;
use crate::wire::{
    AllocationBudget, MessageType, Reply, TBinaryEncoder, ThriftValue, WireConfig, WireReader,
    encode_message, read_response_payload,
};

fn config(limits: WireLimits) -> WireConfig {
    limits.into_wire_config()
}

fn error_text(error: impl std::fmt::Debug) -> String {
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

fn encode_value<T: ThriftValue>(value: &T, config: WireConfig) -> Result<Vec<u8>, String> {
    let mut encoder = TBinaryEncoder::new(config);
    value.encode(&mut encoder).map_err(error_text)?;
    Ok(encoder.into_bytes())
}

async fn decode_exact<T: ThriftValue>(bytes: &[u8], config: WireConfig) -> Result<T, String> {
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    let value = Box::pin(T::decode(&mut reader)).await.map_err(error_text)?;
    if reader.bytes_read() != bytes.len() {
        return Err(format!(
            "decoded {} of {} bytes",
            reader.bytes_read(),
            bytes.len()
        ));
    }
    Ok(value)
}

async fn check_model<T: ThriftValue>(data: &[u8], config: WireConfig) {
    let Ok(value) = decode_exact::<T>(data, config).await else {
        return;
    };
    let encoded = encode_value(&value, config)
        .expect("a value decoded under these limits must encode under the same limits");
    decode_exact::<T>(&encoded, config)
        .await
        .expect("a re-encoded value must decode under the same limits");
}

/// Encodes a `Database` value with the private wire engine.
pub fn encode_database(value: &Database, limits: WireLimits) -> Result<Vec<u8>, String> {
    encode_value(value, config(limits))
}

/// Decodes a complete `Database` value with the private wire engine.
pub async fn decode_database(bytes: &[u8], limits: WireLimits) -> Result<Database, String> {
    decode_exact(bytes, config(limits)).await
}

/// Encodes a `Table` value with the private wire engine.
pub fn encode_table(value: &Table, limits: WireLimits) -> Result<Vec<u8>, String> {
    encode_value(value, config(limits))
}

/// Decodes a complete `Table` value with the private wire engine.
pub async fn decode_table(bytes: &[u8], limits: WireLimits) -> Result<Table, String> {
    decode_exact(bytes, config(limits)).await
}

/// Encodes a `Partition` value with the private wire engine.
pub fn encode_partition(value: &Partition, limits: WireLimits) -> Result<Vec<u8>, String> {
    encode_value(value, config(limits))
}

/// Decodes a complete `Partition` value with the private wire engine.
pub async fn decode_partition(bytes: &[u8], limits: WireLimits) -> Result<Partition, String> {
    decode_exact(bytes, config(limits)).await
}

/// Encodes a `get_partitions` reply payload without its frame length prefix.
pub fn encode_get_partitions_reply(
    partitions: &[Partition],
    limits: WireLimits,
) -> Result<Vec<u8>, String> {
    let result = GetPartitionsResult::success(partitions.to_vec());
    encode_message(
        config(limits),
        "get_partitions",
        MessageType::Reply,
        1,
        &result,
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

/// Encodes a `get_table_req` reply payload without its frame length prefix.
pub fn encode_get_table_reply(table: &Table, limits: WireLimits) -> Result<Vec<u8>, String> {
    let result = GetTableReqResult::success(GetTableResult {
        table: table.clone(),
        unknown_fields: Default::default(),
    });
    encode_message(
        config(limits),
        "get_table_req",
        MessageType::Reply,
        1,
        &result,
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

/// Encodes a `get_database` reply payload without its frame length prefix.
pub fn encode_get_database_reply(
    database: &Database,
    limits: WireLimits,
) -> Result<Vec<u8>, String> {
    let result = GetDatabaseResult::success(database.clone());
    encode_message(
        config(limits),
        "get_database",
        MessageType::Reply,
        1,
        &result,
    )
    .map_err(error_text)
}

/// Decodes a `get_database` reply payload and returns its database.
pub async fn decode_get_database_reply(
    payload: &[u8],
    limits: WireLimits,
) -> Result<Database, String> {
    match read_response_payload::<GetDatabaseResult>(payload, config(limits), "get_database", 1)
        .await
        .map_err(error_text)?
    {
        Reply::Success(database) => Ok(database),
        Reply::Declared(_) => Err("get_database returned a declared exception".to_owned()),
    }
}

/// Exercises model and reply decoders with arbitrary, bounded input.
///
/// A value decoded under these limits must encode again, and the re-encoded
/// bytes must decode, so the fuzzer covers more than panic freedom.
pub async fn fuzz_wire_decode(data: &[u8]) {
    let config = config(fuzz_limits());
    check_model::<Database>(data, config).await;
    check_model::<Table>(data, config).await;
    check_model::<Partition>(data, config).await;
    check_model::<GetDatabaseResult>(data, config).await;
    check_model::<GetTableReqResult>(data, config).await;
    check_model::<GetPartitionsResult>(data, config).await;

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
