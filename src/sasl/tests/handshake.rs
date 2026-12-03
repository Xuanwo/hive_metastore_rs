//! Handshake state-machine tests over in-memory duplex streams.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio::time::timeout;

use super::support::*;
use crate::error::{AuthErrorKind, ConfigError, ProtocolErrorKind};
use crate::sasl::{LinkSecurity, Qop, QopPolicy, SaslConfig, SaslLimits, SaslTransport};

#[tokio::test]
async fn multi_round_handshake_then_auth_framing() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        vec![b"r1".to_vec(), b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory.clone());

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, OK);
        assert_eq!(payload, b"init");

        write_handshake_message(&mut server, OK, b"c1").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, OK);
        assert_eq!(payload, b"r1");

        write_handshake_message(&mut server, OK, b"c2").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"final");

        write_handshake_message(&mut server, COMPLETE, b"").await;

        assert_eq!(read_frame(&mut server).await, b"hello");
        write_frame(&mut server, b"world").await;
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    assert_eq!(transport.qop(), Qop::Auth);
    assert_eq!(transport.mechanism_name(), "MOCK");

    transport.send_message(b"hello").await.unwrap();
    assert_eq!(transport.receive_message().await.unwrap(), b"world");

    server_task.await.unwrap();
    assert_eq!(factory.sessions(), 1);
    assert_eq!(factory.hosts(), vec!["metastore.example".to_owned()]);
}

#[tokio::test]
async fn server_complete_finishes_the_client_without_a_final_token() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        vec![b"discarded-final".to_vec()],
        Qop::AuthInt,
    ));
    let config = SaslConfig::from_shared(factory.clone());

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, OK);
        assert_eq!(payload, b"init");

        // The server completes the negotiation with its challenge. The client
        // must not send another handshake message afterwards.
        write_handshake_message(&mut server, COMPLETE, b"c1").await;
        let mut byte = [0u8; 1];
        assert!(
            timeout(Duration::from_millis(50), server.read(&mut byte))
                .await
                .is_err(),
            "the client sent a token after the server completed the handshake"
        );

        write_frame(&mut server, &[0xa1, b's', b'e', b'r', b'v', b'e', b'r']).await;
        assert_eq!(
            read_frame(&mut server).await,
            [0xa1, b'c', b'l', b'i', b'e', b'n', b't']
        );
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    assert_eq!(transport.qop(), Qop::AuthInt);
    assert_eq!(transport.receive_message().await.unwrap(), b"server");
    transport.send_message(b"client").await.unwrap();

    server_task.await.unwrap();
}

#[tokio::test]
async fn server_bad_is_reported_as_a_negotiation_error() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let _ = read_handshake_message(&mut server).await;
        write_handshake_message(&mut server, BAD, b"credentials rejected").await;
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("a BAD status must fail the handshake");
    assert_eq!(auth_error_kind(&err), AuthErrorKind::Negotiation);
    assert!(err.to_string().contains("credentials rejected"));
    server_task.await.unwrap();
}

#[tokio::test]
async fn server_error_is_reported_as_a_negotiation_error() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let _ = read_handshake_message(&mut server).await;
        write_handshake_message(&mut server, ERROR, b"server fault").await;
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("an ERROR status must fail the handshake");
    assert_eq!(auth_error_kind(&err), AuthErrorKind::Negotiation);
    assert!(err.to_string().contains("server fault"));
    server_task.await.unwrap();
}

#[tokio::test]
async fn invalid_status_byte_is_a_protocol_error() {
    let (client_io, mut server) = duplex(1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let _ = read_handshake_message(&mut server).await;
        server.write_all(&[0x09, 0, 0, 0, 0]).await.unwrap();
        server.flush().await.unwrap();
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("an unknown status byte must fail the handshake");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::Malformed
    ));
    server_task.await.unwrap();
}

#[tokio::test]
async fn negative_handshake_length_is_a_protocol_error() {
    let (client_io, mut server) = duplex(1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let _ = read_handshake_message(&mut server).await;
        server.write_all(&[OK]).await.unwrap();
        server.write_all(&(-1i32).to_be_bytes()).await.unwrap();
        server.flush().await.unwrap();
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("a negative handshake length must fail");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::Malformed
    ));
    server_task.await.unwrap();
}

#[tokio::test]
async fn oversized_handshake_payload_is_a_resource_limit() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory).with_max_frame_size(16);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let _ = read_handshake_message(&mut server).await;
        write_handshake_message(&mut server, OK, &[0u8; 17]).await;
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("an oversized handshake payload must fail");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    server_task.await.unwrap();
}

#[tokio::test]
async fn truncated_handshake_is_a_transport_read_error() {
    let (client_io, mut server) = duplex(1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let _ = read_handshake_message(&mut server).await;
        server.write_all(&[OK, 0]).await.unwrap();
        server.flush().await.unwrap();
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("a truncated handshake must fail");
    assert!(err.is_transport());
    server_task.await.unwrap();
}

#[tokio::test]
async fn qop_policy_rejects_a_weaker_negotiation() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory).with_qop_policy(QopPolicy::AtLeast(Qop::AuthInt));

    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("a weaker QOP must be rejected");
    assert_eq!(auth_error_kind(&err), AuthErrorKind::QualityOfProtection);
    server_task.await.unwrap();
}

#[tokio::test]
async fn qop_policy_accepts_a_stronger_negotiation() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::AuthConf,
    ));
    let config = SaslConfig::from_shared(factory).with_qop_policy(QopPolicy::AtLeast(Qop::AuthInt));

    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
    });

    let transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    assert_eq!(transport.qop(), Qop::AuthConf);
    server_task.await.unwrap();
}

#[tokio::test]
async fn fresh_sessions_are_created_for_each_connection() {
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory.clone());

    for host in ["first.example", "second.example"] {
        let (client_io, mut server) = duplex(64 * 1024);
        let server_task = tokio::spawn(async move {
            one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
        });
        let _transport = SaslTransport::over_io(client_io, host, LinkSecurity::Plaintext, &config)
            .await
            .unwrap();
        server_task.await.unwrap();
    }

    assert_eq!(factory.sessions(), 2);
    assert_eq!(
        factory.hosts(),
        vec!["first.example".to_owned(), "second.example".to_owned()]
    );
}

#[tokio::test]
async fn session_context_carries_the_configured_qop_policy() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        vec![b"final".to_vec()],
        Qop::AuthConf,
    ));
    let policy = QopPolicy::AtLeast(Qop::AuthInt);
    let config = SaslConfig::from_shared(factory.clone()).with_qop_policy(policy);

    let server_task = tokio::spawn(async move {
        one_round_handshake(&mut server, "MOCK", b"", b"c1", b"final").await;
    });

    let transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect("the stronger negotiated layer satisfies the policy");
    assert_eq!(transport.qop(), Qop::AuthConf);
    assert_eq!(factory.qop_policies(), vec![policy]);
    server_task.await.unwrap();
}

#[tokio::test]
async fn connect_rejects_a_noauth_transport_config() {
    let config = SaslConfig::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let err = SaslTransport::connect(&Default::default(), "127.0.0.1", 1, &config)
        .await
        .expect_err("NoAuth must not silently become SASL");
    assert!(matches!(
        err.config_error(),
        Some(ConfigError::SaslAuthModeRequired)
    ));
}

#[tokio::test]
async fn connect_rejects_a_zero_frame_limit_before_dialing() {
    let config = SaslConfig::new(MockFactory::new(
        "MOCK",
        b"".to_vec(),
        Vec::new(),
        Qop::Auth,
    ))
    .with_max_frame_size(0);
    let transport = crate::transport::TransportConfig::builder()
        .auth(crate::transport::AuthMode::Sasl)
        .build()
        .unwrap();
    let err = SaslTransport::connect(&transport, "127.0.0.1", 1, &config)
        .await
        .expect_err("a zero frame limit must be rejected");
    assert!(matches!(
        err.config_error(),
        Some(ConfigError::ZeroMaxFrameSize)
    ));
}

#[tokio::test]
async fn client_complete_after_initial_expects_server_complete() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(
        MockFactory::new("MOCK", b"initial".to_vec(), Vec::new(), Qop::Auth)
            .complete_after_initial()
            .requires_tls()
            .with_identity("MOCK:test-identity"),
    );
    let config = SaslConfig::from_shared(factory.clone());
    assert_eq!(config.identity(), "MOCK:test-identity");
    assert!(config.requires_confidential_transport());

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"initial");
        write_handshake_message(&mut server, COMPLETE, b"").await;
        write_frame(&mut server, b"ready").await;
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Confidential,
        &config,
    )
    .await
    .unwrap();
    assert_eq!(transport.receive_message().await.unwrap(), b"ready");
    server_task.await.unwrap();
}

#[tokio::test]
async fn mechanism_that_requires_tls_rejects_plaintext_custom_io() {
    let (client_io, mut server) = duplex(1024);
    let factory =
        Arc::new(MockFactory::new("MOCK", b"".to_vec(), Vec::new(), Qop::Auth).requires_tls());
    let config = SaslConfig::from_shared(factory);

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("a mechanism that requires TLS must reject plaintext IO");
    assert!(matches!(
        err.config_error(),
        Some(ConfigError::SaslRequiresTls)
    ));

    let mut byte = [0u8; 1];
    assert_eq!(server.read(&mut byte).await.unwrap(), 0);
}

#[tokio::test]
async fn oversized_initial_response_fails_before_it_is_written() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        vec![0u8; 9],
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory).with_max_frame_size(8);

    let server_task = tokio::spawn(async move {
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(1), server.read(&mut byte))
            .await
            .expect("the server must not wait for bytes that were never sent")
            .unwrap();
        assert_eq!(
            read, 0,
            "an oversized initial response must not start a handshake"
        );
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("an oversized initial response must fail");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    drop(err);
    server_task.await.unwrap();
}

#[tokio::test]
async fn empty_mechanism_name_is_rejected_before_the_start_message() {
    let (client_io, mut server) = duplex(1024);
    let factory = Arc::new(MockFactory::new("", b"".to_vec(), Vec::new(), Qop::Auth));
    let config = SaslConfig::from_shared(factory);

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("an empty mechanism name must be rejected");
    assert_eq!(auth_error_kind(&err), AuthErrorKind::UnsupportedMechanism);

    let mut byte = [0u8; 1];
    assert_eq!(server.read(&mut byte).await.unwrap(), 0);
}

#[tokio::test]
async fn handshake_tokens_are_not_bounded_by_application_plaintext_limits() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"initial-token".to_vec(),
        vec![b"final-token".to_vec()],
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory)
        .with_limits(SaslLimits::new(2, 4, 4, 2))
        .with_max_handshake_payload(64);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, OK);
        assert_eq!(payload, b"initial-token");
        write_handshake_message(&mut server, OK, b"challenge-token").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"final-token");
        write_handshake_message(&mut server, COMPLETE, b"").await;
    });

    let transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect("handshake tokens larger than the data limits must be accepted");
    assert_eq!(transport.qop(), Qop::Auth);
    assert_eq!(transport.limits(), SaslLimits::new(2, 4, 4, 2));
    assert_eq!(config.max_handshake_payload(), 64);
    server_task.await.unwrap();
}

#[tokio::test]
async fn handshake_cap_is_independent_of_data_limits() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"large".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory)
        .with_limits(SaslLimits::new(1024, 1024, 1024, 1024))
        .with_max_handshake_payload(4);

    let server_task = tokio::spawn(async move {
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(1), server.read(&mut byte))
            .await
            .expect("an oversized handshake token must not start the handshake")
            .unwrap();
        assert_eq!(read, 0);
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("the independent handshake cap must be enforced");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    server_task.await.unwrap();
}

#[tokio::test]
async fn oversized_handshake_length_is_rejected_before_reading_the_body() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"init".to_vec(),
        Vec::new(),
        Qop::Auth,
    ));
    let config = SaslConfig::from_shared(factory).with_max_handshake_payload(4);

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;
        let _ = read_handshake_message(&mut server).await;
        // Only the header is sent. The client must reject the length before
        // allocating or reading a body.
        server.write_all(&[OK]).await.unwrap();
        server.write_all(&5i32.to_be_bytes()).await.unwrap();
        server.flush().await.unwrap();
    });

    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("the oversized handshake length must fail before the body");
    assert!(matches!(
        err.protocol_error(),
        Some(protocol) if protocol.kind() == ProtocolErrorKind::ResourceLimit
    ));
    server_task.await.unwrap();
}
