use super::*;
use crate::wire::WireError;

pub(crate) fn config() -> WireConfig {
    WireConfig::default()
}

pub(crate) fn encode<T: ThriftValue>(value: &T) -> Vec<u8> {
    let mut encoder = TBinaryEncoder::new(config());
    value.encode(&mut encoder).expect("encode fixture model");
    encoder.into_bytes()
}

pub(crate) async fn decode<T: ThriftValue>(bytes: &[u8]) -> T {
    try_decode(bytes).await.expect("decode fixture model")
}

pub(crate) async fn try_decode<T: ThriftValue>(bytes: &[u8]) -> Result<T, WireError> {
    let config = config();
    let budget = AllocationBudget::new(config.max_allocated_bytes);
    let mut input = bytes;
    let mut reader = WireReader::new(&mut input, config, &budget);
    Box::pin(T::decode(&mut reader)).await
}
