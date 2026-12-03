//! Client-configured wire budgets apply to encoded requests and decoded replies.

use crate::client::WireLimits;
use crate::error::{Error, ProtocolErrorKind};
use crate::transport::Framing;

use super::fake::FakeHms;
use super::{builder, echo};

fn resource_limit(error: &Error) -> &crate::error::ProtocolError {
    let error = error
        .protocol_error()
        .unwrap_or_else(|| panic!("expected a protocol resource-limit error, got {error}"));
    assert_eq!(error.kind(), ProtocolErrorKind::ResourceLimit);
    error
}

#[tokio::test]
async fn custom_wire_limits_apply_to_encoded_requests() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .wire_limits(WireLimits::default().with_max_message_bytes(16))
        .build()
        .expect("client");

    let error = echo(&client, "a request larger than the configured write budget")
        .await
        .expect_err("the request exceeds the configured message budget");
    let error = resource_limit(&error);
    assert!(error.message().contains("write budget"));
    assert_eq!(
        server.echo_calls(),
        0,
        "the request must fail before it is sent"
    );
}

#[tokio::test]
async fn custom_wire_limits_apply_to_decoded_replies() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        // `get_all_databases` has an empty request; the fake server answers
        // with a 100-element list. Lowering the container budget affects the
        // reply decode but not the request encode.
        .wire_limits(WireLimits::default().with_max_container_len(64))
        .build()
        .expect("client");

    let error = client
        .get_all_databases()
        .await
        .expect_err("the reply container exceeds the configured element budget");
    let error = resource_limit(&error);
    assert!(error.message().contains("container"));
}

#[test]
fn the_default_limits_preserve_the_built_in_budgets() {
    let limits = WireLimits::default();
    assert_eq!(limits.max_message_bytes(), 64 * 1024 * 1024);
    assert_eq!(limits.max_field_bytes(), 16 * 1024 * 1024);
    assert_eq!(limits.max_container_len(), 1_000_000);
    assert_eq!(limits.max_depth(), 64);
    assert_eq!(limits.max_allocated_bytes(), 64 * 1024 * 1024);
    assert_eq!(limits.max_unknown_bytes(), 4 * 1024 * 1024);
}
