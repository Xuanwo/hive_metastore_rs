//! Pool reuse and identity-initialization tests.

use std::time::Duration;

use crate::transport::Framing;

use super::fake::FakeHms;
use super::{builder, echo, framed_transport};

#[tokio::test]
async fn sequential_calls_reuse_one_clean_connection() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()]).build().expect("client");

    assert_eq!(echo(&client, "first").await.expect("first echo"), "first");
    assert_eq!(
        echo(&client, "second").await.expect("second echo"),
        "second"
    );

    assert_eq!(server.accepts(), 1);
    assert_eq!(server.echo_calls(), 2);
}

#[tokio::test]
async fn framed_calls_reuse_one_clean_connection() {
    let server = FakeHms::start(Framing::Framed).await;
    let client = builder(&[&server.uri()])
        .transport(framed_transport())
        .build()
        .expect("client");

    assert_eq!(echo(&client, "one").await.expect("first echo"), "one");
    assert_eq!(echo(&client, "two").await.expect("second echo"), "two");

    assert_eq!(server.accepts(), 1);
    assert_eq!(server.echo_calls(), 2);
}

#[tokio::test]
async fn set_ugi_runs_once_before_the_first_business_request() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .ugi("alice", ["group-b", "group-a"])
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");
    assert_eq!(echo(&client, "again").await.expect("echo"), "again");

    assert_eq!(server.accepts(), 1);
    assert_eq!(
        server.set_ugi_calls(),
        vec![(
            "alice".to_owned(),
            vec!["group-a".to_owned(), "group-b".to_owned()]
        )]
    );
}

#[tokio::test]
async fn set_ugi_failure_discards_the_connection_and_fails_over() {
    let primary = FakeHms::start(Framing::Buffered).await;
    primary.reject_ugi(true);
    let secondary = FakeHms::start(Framing::Buffered).await;

    let client = builder(&[&primary.uri(), &secondary.uri()])
        .ugi("alice", Vec::<String>::new())
        .build()
        .expect("client");

    assert_eq!(echo(&client, "hello").await.expect("echo"), "hello");

    assert_eq!(primary.accepts(), 1);
    assert_eq!(primary.set_ugi_calls().len(), 1);
    assert_eq!(primary.echo_calls(), 0);
    assert_eq!(secondary.accepts(), 1);
    assert_eq!(secondary.set_ugi_calls().len(), 1);
    assert_eq!(secondary.echo_calls(), 1);
}

#[tokio::test]
async fn zero_idle_limit_opens_a_fresh_connection_per_request() {
    let server = FakeHms::start(Framing::Buffered).await;
    let client = builder(&[&server.uri()])
        .max_idle_connections_per_endpoint(0)
        .build()
        .expect("client");

    assert_eq!(echo(&client, "one").await.expect("echo"), "one");
    assert_eq!(echo(&client, "two").await.expect("echo"), "two");

    assert_eq!(server.accepts(), 2);
}

#[tokio::test]
async fn request_deadline_discards_a_connection_with_an_unread_reply() {
    let server = FakeHms::start(Framing::Buffered).await;
    server.set_echo_delay(Duration::from_secs(30));
    let client = builder(&[&server.uri()])
        .attempt_timeout(Duration::from_millis(400))
        .build()
        .expect("client");

    let error = echo(&client, "late").await.expect_err("must time out");
    assert!(matches!(
        error,
        crate::error::Error::Timeout(ref timeout)
            if timeout.stage() == crate::error::TimeoutStage::ReadReply
    ));

    server.set_echo_delay(Duration::ZERO);
    assert_eq!(echo(&client, "fresh").await.expect("fresh echo"), "fresh");
    assert_eq!(server.accepts(), 2);
}
