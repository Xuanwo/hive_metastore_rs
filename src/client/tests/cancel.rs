//! Cancellation and timeout isolation tests.

use std::time::Duration;

use crate::client::RpcSemantics;
use crate::transport::Framing;

use super::fake::FakeHms;
use super::models::{EchoResult, TestArgs, VoidResult, args};
use super::{builder, echo};

#[tokio::test]
async fn dropping_a_read_future_discards_its_connection() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()]).build().expect("client");

    let notified = server.hang_notified();
    let call = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .execute::<TestArgs, EchoResult>("hang", &args("first"), RpcSemantics::ReadOnly)
                .await
        }
    });
    notified.await;
    call.abort();
    let _ = call.await;

    assert_eq!(echo(&client, "second").await.expect("echo"), "second");
    assert_eq!(server.accepts(), 2);
}

#[tokio::test]
async fn timed_out_reply_never_desynchronizes_the_next_request() {
    let server = FakeHms::start(Framing::Buffered).await;
    server.set_echo_delay(Duration::from_secs(30));
    let client = builder(&[&server.uri()])
        .attempt_timeout(Duration::from_millis(400))
        .build()
        .expect("client");

    let error = echo(&client, "first").await.expect_err("must time out");
    assert!(matches!(error, crate::error::Error::Timeout(_)));

    server.set_echo_delay(Duration::ZERO);
    assert_eq!(echo(&client, "second").await.expect("echo"), "second");
    assert_eq!(server.accepts(), 2);
    assert_eq!(server.echo_calls(), 2);
}

#[tokio::test]
async fn cancelled_framed_read_does_not_leak_the_next_frame() {
    let server = FakeHms::start(Framing::Framed).await;
    server.set_echo_delay(Duration::from_secs(30));
    let client = builder(&[&server.uri()])
        .transport(super::framed_transport())
        .attempt_timeout(Duration::from_millis(400))
        .build()
        .expect("client");

    let error = echo(&client, "first").await.expect_err("must time out");
    assert!(matches!(error, crate::error::Error::Timeout(_)));

    server.set_echo_delay(Duration::ZERO);
    assert_eq!(echo(&client, "second").await.expect("echo"), "second");
    assert_eq!(server.accepts(), 2);
}

#[tokio::test]
async fn mutating_cancel_is_not_reported_as_success() {
    // Dropping the future is the caller's cancellation; the connection is
    // discarded. This test only checks that the server's request was not
    // followed by a reused connection.
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .attempt_timeout(Duration::from_secs(30))
        .build()
        .expect("client");

    let notified = server.hang_notified();
    let call = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .execute::<TestArgs, VoidResult>("hang", &args("lock"), RpcSemantics::Mutating)
                .await
        }
    });
    notified.await;
    call.abort();
    let result = call.await;
    assert!(result.expect_err("task was aborted").is_cancelled());

    assert_eq!(echo(&client, "after").await.expect("echo"), "after");
    assert_eq!(server.accepts(), 2);
}
