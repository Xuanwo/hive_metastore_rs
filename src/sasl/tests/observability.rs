//! Tracing feature tests.
//!
//! These tests assert that the opt-in instrumentation emits operational events,
//! never includes server-supplied text or PLAIN credentials, and reports
//! failover only when another endpoint is actually attempted.

use tokio::io::duplex;
use tokio::net::TcpListener;

use super::support::*;
use crate::Client;
use crate::observe::test_support::capture;
use crate::sasl::{LinkSecurity, PlainMechanism, SaslConfig, SaslTransport};

const USER: &str = "alice";
const CREDENTIAL: &str = "tracing-must-not-leak-this";

fn plain_config(credential: &'static str) -> SaslConfig {
    SaslConfig::new(PlainMechanism::new(USER, credential).with_allow_plaintext_credentials(true))
}

/// Reads the PLAIN exchange and echoes the request bytes in the rejection.
///
/// A naive `error = %error` trace field would copy the credential into the
/// event, so this server makes any such regression observable.
async fn reject_with_echo(listener: TcpListener, credential: &'static str) {
    let (mut server, _) = listener.accept().await.expect("accept connection");
    expect_start(&mut server, "PLAIN").await;
    let (status, payload) = read_handshake_message(&mut server).await;
    assert_eq!(status, COMPLETE);
    assert_eq!(payload, format!("\0{USER}\0{credential}").as_bytes());
    write_handshake_message(&mut server, ERROR, &payload).await;
}

#[tokio::test]
async fn successful_plain_handshake_is_logged_without_the_credential() {
    let (events, guard) = capture();

    let (client_io, mut server) = duplex(64 * 1024);
    let config = plain_config(CREDENTIAL);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "PLAIN").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, format!("\0{USER}\0{CREDENTIAL}").as_bytes());
        write_handshake_message(&mut server, COMPLETE, b"").await;
    });

    let _transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    drop(guard);
    server_task.await.unwrap();

    let text = events.text();
    assert!(text.contains("hms.sasl.handshake"), "events: {text}");
    assert!(text.contains("PLAIN"), "events: {text}");
    assert!(
        !text.contains(CREDENTIAL),
        "events leaked the credential: {text}"
    );
}

#[tokio::test]
async fn failed_plain_handshake_is_logged_without_the_credential() {
    let (events, guard) = capture();

    let (client_io, mut server) = duplex(64 * 1024);
    let config = plain_config(CREDENTIAL);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "PLAIN").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        write_handshake_message(&mut server, ERROR, &payload).await;
    });

    let error = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("the server rejects the handshake");
    drop(guard);
    server_task.await.unwrap();

    assert!(
        error.to_string().contains(CREDENTIAL),
        "the caller-visible error must keep the server text: {error}"
    );
    let text = events.text();
    assert!(text.contains("hms.sasl.handshake"), "events: {text}");
    assert!(text.contains("category=auth"), "events: {text}");
    assert!(
        !text.contains(CREDENTIAL),
        "events leaked the credential: {text}"
    );
}

#[tokio::test]
async fn single_endpoint_plain_rejection_has_no_credential_or_failover_event() {
    let (events, guard) = capture();

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let uri = format!("thrift://{}", listener.local_addr().unwrap());
    let client = Client::builder()
        .uri(uri)
        .sasl(plain_config(CREDENTIAL))
        .build()
        .expect("client");

    let server_task = tokio::spawn(reject_with_echo(listener, CREDENTIAL));
    let error = client
        .get_database("default")
        .await
        .expect_err("the handshake is rejected");
    drop(guard);
    server_task.await.unwrap();

    assert!(error.auth_error().is_some(), "{error}");
    assert!(
        error.to_string().contains(CREDENTIAL),
        "the caller-visible error must keep the server text: {error}"
    );
    let text = events.text();
    assert!(
        !text.contains(CREDENTIAL),
        "events leaked the credential: {text}"
    );
    assert!(!text.contains("hms.endpoint.failover"), "events: {text}");
    assert!(
        text.contains("hms.connection.dial_failed"),
        "events: {text}"
    );
    assert!(text.contains("hms.sasl.handshake"), "events: {text}");
}

#[tokio::test]
async fn failover_event_requires_an_actual_endpoint_change() {
    let (events, guard) = capture();

    let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let second = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let first_uri = format!("thrift://{}", first.local_addr().unwrap());
    let second_uri = format!("thrift://{}", second.local_addr().unwrap());
    let client = Client::builder()
        .uri(first_uri)
        .uri(second_uri)
        .sasl(plain_config(CREDENTIAL))
        .build()
        .expect("client");

    let first_task = tokio::spawn(reject_with_echo(first, CREDENTIAL));
    let second_task = tokio::spawn(async move {
        let (mut server, _) = second.accept().await.expect("accept second connection");
        expect_start(&mut server, "PLAIN").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, format!("\0{USER}\0{CREDENTIAL}").as_bytes());
        write_handshake_message(&mut server, COMPLETE, b"").await;
        // Leave the read-only business request unanswered. The client has no
        // third endpoint and returns an ordinary transport error.
        drop(server);
    });

    let _ = client.get_database("default").await;
    drop(guard);
    first_task.await.unwrap();
    second_task.await.unwrap();

    let text = events.text();
    assert!(
        !text.contains(CREDENTIAL),
        "events leaked the credential: {text}"
    );
    assert_eq!(text.matches("hms.endpoint.failover").count(), 1, "{text}");
    assert!(text.contains("from="), "events: {text}");
    assert!(text.contains("to="), "events: {text}");
    assert!(text.contains("category=auth"), "events: {text}");
}
