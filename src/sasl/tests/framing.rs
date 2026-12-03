//! Post-handshake record framing, QOP, and cap tests.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::time::timeout;

use super::support::*;
use crate::error::{AuthErrorKind, ProtocolErrorKind, TransportStage};
use crate::sasl::{LinkSecurity, Qop, SaslConfig, SaslLimits, SaslTransport};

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
async fn an_idle_authenticated_transport_detects_a_peer_close() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let (mut transport, server) = handshake_with(factory, Qop::Auth).await;

    assert!(transport.is_idle_reusable());
    drop(server);
    assert!(!transport.is_idle_reusable());
}

#[tokio::test]
async fn an_idle_probe_ignores_exhausted_cooperative_budget() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let (mut transport, server) = handshake_with(factory, Qop::Auth).await;
    drop(server);

    for _ in 0..128 {
        if !tokio::task::coop::has_budget_remaining() {
            break;
        }
        tokio::task::consume_budget().await;
    }
    assert!(!tokio::task::coop::has_budget_remaining());
    assert!(!transport.is_idle_reusable());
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
    assert!(!err.may_have_sent());
    assert!(matches!(
        err.error().protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));

    drop(transport);
    server_task.await.unwrap();
}

#[tokio::test]
async fn mechanism_session_cap_is_honored() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(
        MockFactory::new("MOCK", b"".to_vec(), vec![b"final".to_vec()], Qop::AuthInt)
            .with_session_limits(SaslLimits::new(4, usize::MAX, usize::MAX, usize::MAX)),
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
    assert!(!err.may_have_sent());
    assert!(matches!(
        err.error().protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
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
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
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
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::Malformed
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
    assert!(!err.may_have_sent());
    assert_eq!(
        auth_error_kind(err.error()),
        AuthErrorKind::MessageProtection
    );
    drop(transport);
    server_task.await.unwrap();
}

async fn asymmetric_directions(qop: Qop) {
    let (client_io, mut server) = duplex(256 * 1024);
    let session_limits = SaslLimits::new(900, 1024, 64 * 1024, 63 * 1024);
    let config_limits = SaslLimits::new(1024, 2048, 128 * 1024, 128 * 1024);
    let factory = Arc::new(
        MockFactory::new("MOCK", b"".to_vec(), vec![b"final".to_vec()], qop)
            .with_session_limits(session_limits),
    );
    let config = SaslConfig::from_shared(factory).with_limits(config_limits);
    let marker = match qop {
        Qop::AuthConf => 0xa2,
        _ => 0xa1,
    };

    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;

        let frame = read_frame(&mut server).await;
        assert_eq!(frame.len(), 901);
        assert_eq!(frame[0], marker);
        assert!(frame[1..].iter().all(|byte| *byte == b'a'));

        // The peer is allowed to send a record that unwraps to more than our
        // outbound wrap limit. RFC 4752 negotiates the two directions
        // independently.
        let mut payload = vec![marker];
        payload.extend(std::iter::repeat_n(b'x', 4096));
        write_frame(&mut server, &payload).await;
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    assert_eq!(
        transport.limits(),
        SaslLimits::new(900, 1024, 64 * 1024, 63 * 1024)
    );

    transport.send_message(&vec![b'a'; 900]).await.unwrap();
    let reply = transport.receive_message().await.unwrap();
    assert_eq!(reply.len(), 4096);
    assert!(reply.iter().all(|byte| *byte == b'x'));
    server_task.await.unwrap();
}

#[tokio::test]
async fn auth_int_directions_are_independent() {
    asymmetric_directions(Qop::AuthInt).await;
}

#[tokio::test]
async fn auth_conf_directions_are_independent() {
    asymmetric_directions(Qop::AuthConf).await;
}

#[tokio::test]
async fn configured_incoming_plaintext_cap_does_not_use_the_outgoing_cap() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::AuthInt,
    ));
    let config =
        SaslConfig::from_shared(factory).with_limits(SaslLimits::new(1024, 2048, 64 * 1024, 4));
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        let mut payload = vec![0xa1];
        payload.extend_from_slice(b"12345");
        write_frame(&mut server, &payload).await;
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
        .expect_err("the incoming plaintext cap must be enforced");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    drop(transport);
    server_task.await.unwrap();
}

#[tokio::test]
async fn session_incoming_wire_limit_is_checked_before_allocation() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(
        MockFactory::new("MOCK", b"".to_vec(), vec![b"final".to_vec()], Qop::AuthInt)
            .with_session_limits(SaslLimits::new(usize::MAX, usize::MAX, 8, usize::MAX)),
    );
    let config = SaslConfig::from_shared(factory);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        // Only the header is written; the client must reject it before
        // reading or allocating a body.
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
        .expect_err("the session incoming wire cap must be enforced");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    drop(transport);
    server_task.await.unwrap();
}

async fn faulty_transport(config: SaslConfig) -> (SaslTransport, FaultHandle, DuplexStream) {
    let (client_io, mut server) = duplex(64 * 1024);
    let (faulty, handle) = FaultyIo::new(client_io);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        server
    });
    let transport = SaslTransport::over_io(
        faulty,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    let server = server_task.await.unwrap();
    handle.reset();
    (transport, handle, server)
}

#[tokio::test]
async fn local_size_rejection_never_writes() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory).with_max_frame_size(8);
    let (mut transport, handle, _server) = faulty_transport(config).await;

    let err = transport
        .send_message(&[0u8; 9])
        .await
        .expect_err("the local size cap must reject the message");
    assert!(!err.may_have_sent());
    assert!(matches!(
        err.error().protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    assert_eq!(handle.writes(), 0);
}

#[tokio::test]
async fn local_wrap_failure_never_writes() {
    let factory = Arc::new(
        MockFactory::new("MOCK", b"".to_vec(), vec![b"final".to_vec()], Qop::AuthInt)
            .with_wrap_failure(),
    );
    let config = SaslConfig::from_shared(factory);
    let (mut transport, handle, _server) = faulty_transport(config).await;

    let err = transport
        .send_message(b"hello")
        .await
        .expect_err("the wrap failure must reject the message");
    assert!(!err.may_have_sent());
    assert_eq!(
        auth_error_kind(err.error()),
        AuthErrorKind::MessageProtection
    );
    assert_eq!(handle.writes(), 0);
}

#[tokio::test]
async fn local_protected_size_rejection_never_writes() {
    let factory = Arc::new(
        MockFactory::new("MOCK", b"".to_vec(), vec![b"final".to_vec()], Qop::AuthInt)
            .with_session_limits(SaslLimits::new(1024, 4, usize::MAX, usize::MAX)),
    );
    let config = SaslConfig::from_shared(factory);
    let (mut transport, handle, _server) = faulty_transport(config).await;

    let err = transport
        .send_message(b"wrap")
        .await
        .expect_err("the protected size cap must reject the message");
    assert!(!err.may_have_sent());
    assert!(matches!(
        err.error().protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    assert_eq!(handle.writes(), 0);
}

#[tokio::test]
async fn prefix_io_failure_may_have_sent() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);
    let (mut transport, handle, _server) = faulty_transport(config).await;
    handle.fail_write(1);

    let err = transport
        .send_message(b"hello")
        .await
        .expect_err("the injected prefix write failure must fail the send");
    assert!(err.may_have_sent());
    let error = err.into_error();
    let transport = error
        .transport_error()
        .unwrap_or_else(|| panic!("expected a transport error, got {error}"));
    assert_eq!(transport.stage(), TransportStage::Write);
    assert_eq!(handle.writes(), 1);
}

#[tokio::test]
async fn body_io_failure_may_have_sent() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);
    let (mut transport, handle, _server) = faulty_transport(config).await;
    handle.fail_write(2);

    let err = transport
        .send_message(b"hello")
        .await
        .expect_err("the injected body write failure must fail the send");
    assert!(err.may_have_sent());
    let transport = err.error().transport_error().expect("transport error");
    assert_eq!(transport.stage(), TransportStage::Write);
    assert_eq!(handle.writes(), 2);
}

#[tokio::test]
async fn flush_io_failure_may_have_sent() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);
    let (mut transport, handle, _server) = faulty_transport(config).await;
    handle.fail_flush();

    let err = transport
        .send_message(b"hello")
        .await
        .expect_err("the injected flush failure must fail the send");
    assert!(err.may_have_sent());
    let transport = err.error().transport_error().expect("transport error");
    assert_eq!(transport.stage(), TransportStage::Flush);
    assert_eq!(handle.writes(), 2);
}

#[tokio::test]
async fn session_incoming_plaintext_cap_is_enforced() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(
        MockFactory::new("MOCK", b"".to_vec(), vec![b"final".to_vec()], Qop::AuthInt)
            .with_session_limits(SaslLimits::new(usize::MAX, usize::MAX, usize::MAX, 4)),
    );
    let config = SaslConfig::from_shared(factory);
    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        let mut payload = vec![0xa1];
        payload.extend_from_slice(b"12345");
        write_frame(&mut server, &payload).await;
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
        .expect_err("the session incoming plaintext cap must be enforced");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    drop(transport);
    server_task.await.unwrap();
}

#[tokio::test]
async fn configured_protected_size_rejection_never_writes() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::AuthInt,
    ));
    let config = SaslConfig::from_shared(factory).with_limits(SaslLimits::new(
        1024,
        4,
        usize::MAX,
        usize::MAX,
    ));
    let (mut transport, handle, _server) = faulty_transport(config).await;

    let err = transport
        .send_message(b"wrap")
        .await
        .expect_err("the configured protected size cap must reject the message");
    assert!(!err.may_have_sent());
    assert!(matches!(
        err.error().protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    assert_eq!(handle.writes(), 0);
}
