mod blocking;
mod fixture;
mod framing;
mod handshake;
#[cfg(feature = "tracing")]
mod observability;
mod plain;
mod support;

#[test]
fn transport_and_config_are_sendable_for_connection_pools() {
    fn assert_send<T: Send>() {}
    fn assert_send_sync<T: Send + Sync>() {}

    assert_send::<crate::sasl::SaslTransport>();
    assert_send_sync::<crate::sasl::SaslConfig>();
}

#[test]
fn directional_limits_have_a_stable_display_for_pool_keys() {
    let limits = crate::sasl::SaslLimits::new(1, 2, 3, 4);
    assert_eq!(
        limits.to_string(),
        "out-plaintext=1 out-protected=2 in-wire=3 in-plaintext=4"
    );
}
