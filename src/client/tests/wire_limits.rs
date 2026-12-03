//! Client-configured wire budgets apply to encoded requests and decoded replies.

use crate::client::WireLimits;
use crate::error::{Error, ProtocolErrorKind};
use crate::model::Database;
use crate::transport::Framing;

use super::fake::FakeHms;
use super::write_once;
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

#[tokio::test]
async fn outgoing_field_budget_is_classified_as_a_resource_limit() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .wire_limits(WireLimits::default().with_max_field_bytes(24))
        .build()
        .expect("client");

    let error = write_once(&client, &"x".repeat(25))
        .await
        .expect_err("the request field exceeds the configured field budget");
    let error = resource_limit(&error);
    assert!(error.message().contains("request field"));
    assert_eq!(server.write_calls(), 0, "no request may be written");
}

#[tokio::test]
async fn outgoing_container_budget_is_classified_as_a_resource_limit() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .wire_limits(WireLimits::default().with_max_container_len(2))
        .build()
        .expect("client");
    let database = Database::builder("analytics")
        .parameter("a", "1")
        .parameter("b", "2")
        .parameter("c", "3")
        .build();

    let error = client
        .create_database(&database)
        .await
        .expect_err("the request container exceeds the configured element budget");
    let error = resource_limit(&error);
    assert!(error.message().contains("request container"));
}

#[tokio::test]
async fn outgoing_depth_budget_is_classified_as_a_resource_limit() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .wire_limits(WireLimits::default().with_max_depth(0))
        .build()
        .expect("client");

    let error = write_once(&client, "hello")
        .await
        .expect_err("the request struct exceeds the configured nesting budget");
    let error = resource_limit(&error);
    assert!(error.message().contains("nesting"));
    assert_eq!(server.write_calls(), 0, "no request may be written");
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
