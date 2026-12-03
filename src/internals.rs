//! Unstable codec hooks used by the in-repository fuzz targets and benchmarks.
//!
//! This module is compiled only with the `__internal` feature. It is not part
//! of the public API, carries no stability promise, and must not be enabled by
//! applications. The hooks stay on the crate side so fuzzing and benchmarking
//! can exercise the real private wire engine instead of a copy of it.

use std::fmt::Debug;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::WireLimits;
use crate::client::rpc::{
    GetDatabaseResult, GetPartitionsResult, GetTableReqResult, GetTableResult,
};
use crate::model::{
    BinaryColumnStatsData, BooleanColumnStatsData, ColumnStatisticsData, Database, Date,
    DateColumnStatsData, Decimal, DecimalColumnStatsData, DoubleColumnStatsData,
    LongColumnStatsData, Partition, StringColumnStatsData, Table, Timestamp,
    TimestampColumnStatsData,
};
use crate::sasl::{LinkSecurity, PlainMechanism, SaslConfig, SaslTransport};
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

fn is_allocation_budget_refusal(error: &WireError) -> bool {
    matches!(error, WireError::AllocationLimitExceeded { .. })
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

    // The encoder's byte budget is not the decoder's conservative allocation
    // estimate. This first decode of the emitted message is the only place
    // where an allocation-budget refusal is expected; from here on the
    // canonical message must round-trip and encode stably.
    let normalized = match decode_exact::<T>(&encoded, config).await {
        Ok(normalized) => normalized,
        Err(error) if is_allocation_budget_refusal(&error) => return,
        Err(error) => panic!("unexpected decode error after a successful encode: {error:?}"),
    };

    // Encoding may normalize a decoded value: a known field wins over a
    // mismatched unknown value at the same id, and a result may drop reserved
    // unknown fields once it has a semantic outcome. Encoding must be
    // idempotent from that normalized value onward.
    let reencoded =
        encode_value(&normalized, config).expect("encode a normalized canonical message");
    assert_eq!(
        reencoded, encoded,
        "encoding a decoded value must be idempotent after normalization"
    );

    let roundtrip = decode_exact::<T>(&reencoded, config)
        .await
        .expect("decode a re-encoded canonical message");
    assert_eq!(
        roundtrip, normalized,
        "a re-encoded value must decode back to the normalized value"
    );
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

/// Checks semantic round trips for every valid `ColumnStatisticsData` branch.
///
/// The input only varies the bounded numeric values; every constructed union
/// is a valid model value with one known branch.
pub async fn conformance_column_statistics(data: &[u8]) {
    let seed = i64::from(data.first().copied().unwrap_or(0));

    let mut long = LongColumnStatsData::new(seed + 3, seed + 4);
    long.low_value = Some(-seed);
    long.high_value = Some(seed);
    long.bit_vectors = Some(vec![0x01, 0x02]);

    let mut double = DoubleColumnStatsData::new(seed + 5, seed + 6);
    double.low_value = Some(-1.5);
    double.high_value = Some(2.5);
    double.histogram = Some(vec![0x03, 0x04]);

    let mut decimal = DecimalColumnStatsData::new(seed + 10, seed + 11);
    decimal.low_value = Some(Decimal::new(2, vec![0x01, 0x02]));
    decimal.high_value = Some(Decimal::new(2, vec![0x03, 0x04]));

    let mut date = DateColumnStatsData::new(seed + 12, seed + 13);
    date.low_value = Some(Date::new(-seed));
    date.high_value = Some(Date::new(seed));

    let mut timestamp = TimestampColumnStatsData::new(seed + 14, seed + 15);
    timestamp.low_value = Some(Timestamp::new(-seed));
    timestamp.high_value = Some(Timestamp::new(seed));

    let variants = [
        ColumnStatisticsData::boolean(BooleanColumnStatsData::new(seed, seed + 1, seed + 2)),
        ColumnStatisticsData::long(long),
        ColumnStatisticsData::double(double),
        ColumnStatisticsData::string(StringColumnStatsData::new(64, 12.5, seed + 7, seed + 8)),
        ColumnStatisticsData::binary(BinaryColumnStatsData::new(32, 8.25, seed + 9)),
        ColumnStatisticsData::decimal(decimal),
        ColumnStatisticsData::date(date),
        ColumnStatisticsData::timestamp(timestamp),
    ];

    let config = config(fuzz_limits());
    for variant in variants {
        let bytes = encode_value(&variant, config).expect("encode a valid statistics union");
        let decoded: ColumnStatisticsData = decode_exact(&bytes, config)
            .await
            .expect("decode a valid statistics union");
        assert_eq!(decoded, variant, "statistics union round trip");
        assert_eq!(
            encode_value(&decoded, config).expect("re-encode a valid statistics union"),
            bytes,
            "statistics union encoding stability"
        );
    }
}

/// Builds bounded application payloads from the target input.
fn generated_sasl_payloads(data: &[u8]) -> Vec<Vec<u8>> {
    let source = if data.is_empty() { &[0x5a][..] } else { data };
    let count = 1 + usize::from(source[0]) % 8;
    let mut state = source.iter().fold(0x9e37_79b9_7f4a_7c15u64, |state, byte| {
        state
            .wrapping_mul(0x0000_0100_0000_01b3)
            .wrapping_add(u64::from(*byte))
    });

    (0..count)
        .map(|index| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = (state as usize).wrapping_add(index.wrapping_mul(131)) % 4097;
            (0..len)
                .map(|offset| {
                    let byte = source[(index + offset) % source.len()];
                    byte ^ (offset as u8).wrapping_mul(31)
                })
                .collect()
        })
        .collect()
}

async fn read_handshake_message<R>(io: &mut R) -> (u8, Vec<u8>)
where
    R: AsyncRead + Unpin,
{
    let mut header = [0u8; 5];
    io.read_exact(&mut header)
        .await
        .expect("read a SASL handshake header");
    let length = i32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    assert!(length >= 0, "valid handshake payload length");
    let mut payload = vec![0u8; length as usize];
    io.read_exact(&mut payload)
        .await
        .expect("read a SASL handshake payload");
    (header[0], payload)
}

async fn write_handshake_message<W>(io: &mut W, status: u8, payload: &[u8])
where
    W: AsyncWrite + Unpin,
{
    let length = i32::try_from(payload.len()).expect("bounded handshake payload");
    io.write_all(&[status]).await.expect("write SASL status");
    io.write_all(&length.to_be_bytes())
        .await
        .expect("write SASL handshake length");
    io.write_all(payload)
        .await
        .expect("write SASL handshake payload");
    io.flush().await.expect("flush SASL handshake");
}

async fn write_data_record<W>(io: &mut W, payload: &[u8])
where
    W: AsyncWrite + Unpin,
{
    let length = i32::try_from(payload.len()).expect("bounded data record");
    io.write_all(&length.to_be_bytes())
        .await
        .expect("write SASL record length");
    io.write_all(payload).await.expect("write SASL record");
    io.flush().await.expect("flush SASL record");
}

/// Runs a real local SASL session over well-formed in-memory data records.
///
/// The PLAIN handshake is fixed; the input only derives the bounded record
/// payloads. Every successful receive must return the expected record bytes.
pub async fn conformance_sasl_records(data: &[u8]) {
    const START: u8 = 0x01;
    const COMPLETE: u8 = 0x05;

    let expected = generated_sasl_payloads(data);
    let server_payloads = expected.clone();
    let (client_io, mut server) = tokio::io::duplex(64 * 1024);

    let server_task = tokio::spawn(async move {
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, START);
        assert_eq!(payload, b"PLAIN");

        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"\0conformance\0conformance");

        write_handshake_message(&mut server, COMPLETE, b"").await;
        for payload in &server_payloads {
            write_data_record(&mut server, payload).await;
        }
    });

    let config = SaslConfig::new(
        PlainMechanism::new("conformance", "conformance").with_allow_plaintext_credentials(true),
    );
    let mut transport = SaslTransport::over_io(
        client_io,
        "local-conformance",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect("complete the fixed PLAIN handshake");

    for payload in expected {
        assert_eq!(
            transport
                .receive_message()
                .await
                .expect("receive a well-formed SASL record"),
            payload,
            "established SASL session must return the record payload"
        );
    }
    server_task.await.expect("local SASL server script");
}
