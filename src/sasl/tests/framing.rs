//! Post-handshake record framing, QOP, and cap tests.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::time::timeout;

use super::support::*;
use crate::error::{AuthErrorKind, Error, ProtocolErrorKind};
use crate::sasl::{LinkSecurity, Qop, SaslConfig, SaslTransport};

async fn handshake_with(factory: Arc<MockFactory>, qop: Qop) -> (SaslTransport, DuplexStream) {
    let (client_io, mut server) = duplex(64 * 1024);
    let config = SaslConfig::from_shared(factory);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        server
    });
    let transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    assert_eq!(transport.qop(), qop);
    (transport, server_task.await.unwrap())
}

#[tokio::test]
async fn auth_uses_plain_length_prefixed_records() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let (mut transport, mut server) = handshake_with(factory.clone(), Qop::Auth).await;

    transport.send_message(b"hello").await.unwrap();
    assert_eq!(read_frame(&mut server).await, b"hello");

    write_frame(&mut server, b"world").await;
    assert_eq!(transport.receive_message().await.unwrap(), b"world");

    assert_eq!(factory.wraps(), 0);
    assert_eq!(factory.unwraps(), 0);
}

#[tokio::test]
async fn auth_int_wraps_and_unwraps_records() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::AuthInt,
    ));
    let (mut transport, mut server) = handshake_with(factory.clone(), Qop::AuthInt).await;

    transport.send_message(b"hello").await.unwrap();
    assert_eq!(read_frame(&mut server).await, b"\xa1hello");

    write_frame(&mut server, b"\xa1world").await;
    assert_eq!(transport.receive_message().await.unwrap(), b"world");

    assert_eq!(factory.wraps(), 1);
    assert_eq!(factory.unwraps(), 1);
}

#[tokio::test]
async fn auth_conf_uses_the_confidentiality_wrapper() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::AuthConf,
    ));
    let (mut transport, mut server) = handshake_with(factory.clone(), Qop::AuthConf).await;

    transport.send_message(b"hello").await.unwrap();
    assert_eq!(read_frame(&mut server).await, b"\xa2hello");

    write_frame(&mut server, b"\xa2world").await;
    assert_eq!(transport.receive_message().await.unwrap(), b"world");
    assert_eq!(factory.wraps(), 1);
    assert_eq!(factory.unwraps(), 1);
}

#[tokio::test]
async fn messages_stay_inside_their_own_records() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let (mut transport, mut server) = handshake_with(factory, Qop::Auth).await;

    transport.send_message(b"one").await.unwrap();
    transport.send_message(b"two").await.unwrap();
    assert_eq!(read_frame(&mut server).await, b"one");
    assert_eq!(read_frame(&mut server).await, b"two");

    write_frame(&mut server, b"first").await;
    write_frame(&mut server, b"second").await;
    assert_eq!(transport.receive_message().await.unwrap(), b"first");
    assert_eq!(transport.receive_message().await.unwrap(), b"second");
}

#[tokio::test]
async fn empty_messages_are_zero_length_records() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let (mut transport, mut server) = handshake_with(factory, Qop::Auth).await;

    transport.send_message(b"").await.unwrap();
    assert!(read_frame(&mut server).await.is_empty());

    write_frame(&mut server, b"").await;
    assert!(transport.receive_message().await.unwrap().is_empty());
}

#[tokio::test]
async fn outgoing_message_over_the_limit_fails_before_writing() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory).with_max_frame_size(8);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(1), server.read(&mut byte))
            .await
            .expect("the server must not wait for data that was never sent")
            .unwrap();
        assert_eq!(read, 0, "an oversized message must not reach the wire");
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    let err = transport
        .send_message(&[0u8; 9])
        .await
        .expect_err("a message above the frame cap must fail");
    assert!(matches!(
        err,
        Error::Protocol(ref protocol)
            if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));

    drop(transport);
    server_task.await.unwrap();
}

#[tokio::test]
async fn mechanism_session_cap_is_honored() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(
        MockFactory::new("MOCK", b"".to_vec(), vec![b"final".to_vec()], Qop::Auth)
            .with_session_cap(4),
    );
    let config = SaslConfig::from_shared(factory);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(1), server.read(&mut byte))
            .await
            .expect("the server must not wait for data that was never sent")
            .unwrap();
        assert_eq!(read, 0, "no data may reach the wire");
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    let err = transport
        .send_message(b"hello")
        .await
        .expect_err("the mechanism session cap must be enforced");
    assert!(matches!(
        err,
        Error::Protocol(ref protocol)
            if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    drop(transport);
    server_task.await.unwrap();
}

#[tokio::test]
async fn incoming_oversized_frame_is_rejected_before_allocation() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory).with_max_frame_size(8);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        server.write_all(&9i32.to_be_bytes()).await.unwrap();
        server.flush().await.unwrap();
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    let err = transport
        .receive_message()
        .await
        .expect_err("an oversized frame must fail");
    assert!(matches!(
        err,
        Error::Protocol(ref protocol)
            if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    drop(transport);
    server_task.await.unwrap();
}

#[tokio::test]
async fn incoming_negative_frame_is_a_protocol_error() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        server.write_all(&(-1i32).to_be_bytes()).await.unwrap();
        server.flush().await.unwrap();
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    let err = transport
        .receive_message()
        .await
        .expect_err("a negative frame length must fail");
    assert!(matches!(
        err,
        Error::Protocol(ref protocol)
            if protocol.kind() == ProtocolErrorKind::Malformed
    ));
    drop(transport);
    server_task.await.unwrap();
}

#[tokio::test]
async fn unwrap_failure_is_a_message_protection_error() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::AuthInt,
    ));
    let config = SaslConfig::from_shared(factory);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        write_frame(&mut server, b"not-wrapped").await;
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    let err = transport
        .receive_message()
        .await
        .expect_err("an unwrap failure must fail the message");
    assert_eq!(auth_error_kind(&err), AuthErrorKind::MessageProtection);
    drop(transport);
    server_task.await.unwrap();
}

#[tokio::test]
async fn wrap_failure_is_a_message_protection_error() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(
        MockFactory::new("MOCK", b"".to_vec(), vec![b"final".to_vec()], Qop::AuthInt)
            .with_wrap_failure(),
    );
    let config = SaslConfig::from_shared(factory);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(1), server.read(&mut byte))
            .await
            .expect("the server must not wait for data that was never sent")
            .unwrap();
        assert_eq!(read, 0, "no data may reach the wire");
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    let err = transport
        .send_message(b"hello")
        .await
        .expect_err("a wrap failure must fail the message");
    assert_eq!(auth_error_kind(&err), AuthErrorKind::MessageProtection);
    drop(transport);
    server_task.await.unwrap();
}
