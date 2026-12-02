mod framing;
mod handshake;
mod plain;
mod support;

#[test]
fn transport_and_config_are_sendable_for_connection_pools() {
    fn assert_send<T: Send>() {}
    fn assert_send_sync<T: Send + Sync>() {}

    assert_send::<crate::sasl::SaslTransport>();
    assert_send_sync::<crate::sasl::SaslConfig>();
}
