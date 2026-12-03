//! PLAIN mechanism integration tests over in-memory and loopback transports.

use std::time::Duration;

use tokio::io::{AsyncReadExt, duplex};
use tokio::net::TcpListener;
use tokio::time::timeout;

use super::support::*;
use crate::error::{AuthErrorKind, ConfigError};
use crate::sasl::{LinkSecurity, PlainMechanism, Qop, SaslConfig, SaslTransport};
use crate::transport::{AuthMode, TransportConfig};

#[tokio::test]
async fn plain_handshake_sends_the_initial_response_and_auth_frames() {
    let (client_io, mut server) = duplex(64 * 1024);
    let config = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    );

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "PLAIN").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"\0alice\0secret");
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
    assert_eq!(transport.mechanism_name(), "PLAIN");

    transport.send_message(b"hello").await.unwrap();
    assert_eq!(transport.receive_message().await.unwrap(), b"world");
    server_task.await.unwrap();
}

#[tokio::test]
async fn plain_authorization_identity_is_part_of_the_response() {
    let (client_io, mut server) = duplex(64 * 1024);
    let config = SaslConfig::new(
        PlainMechanism::new("alice", "secret")
            .with_authorization_id("admin")
            .with_allow_plaintext_credentials(true),
    );

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "PLAIN").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"admin\0alice\0secret");
        write_handshake_message(&mut server, COMPLETE, b"").await;
    });

    let transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    assert_eq!(transport.mechanism_name(), "PLAIN");
    server_task.await.unwrap();
}

#[tokio::test]
async fn plain_rejects_plaintext_io_by_default() {
    let (client_io, mut server) = duplex(1024);
    let config = SaslConfig::new(PlainMechanism::new("alice", "secret"));
    let err = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect_err("PLAIN must reject a plaintext link by default");
    assert!(matches!(
        err.config_error(),
        Some(ConfigError::SaslRequiresTls)
    ));

    let mut byte = [0u8; 1];
    assert_eq!(server.read(&mut byte).await.unwrap(), 0);
}

#[tokio::test]
async fn plain_rejects_invalid_credentials_before_dialing_a_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let transport = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .unwrap();
    let config =
        SaslConfig::new(PlainMechanism::new("", "secret").with_allow_plaintext_credentials(true));

    let err = SaslTransport::connect(&transport, "127.0.0.1", address.port(), &config)
        .await
        .expect_err("PLAIN requires a non-empty username");
    assert_eq!(auth_error_kind(&err), AuthErrorKind::Identity);
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "static credential validation must run before dialing"
    );
}

#[tokio::test]
async fn plain_rejects_a_too_small_handshake_cap_before_dialing_a_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let transport = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .unwrap();
    let config = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    )
    .with_max_handshake_payload(4);

    let err = SaslTransport::connect(&transport, "127.0.0.1", address.port(), &config)
        .await
        .expect_err("the PLAIN initial response must fit the handshake cap");
    assert!(matches!(
        err.config_error(),
        Some(crate::error::ConfigError::SaslHandshakeLimitTooSmall {
            required: 13,
            limit: 4,
            ..
        })
    ));
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "static handshake size validation must run before dialing"
    );
}

#[tokio::test]
async fn plain_rejects_plaintext_before_dialing_a_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let transport = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .unwrap();
    let config = SaslConfig::new(PlainMechanism::new("alice", "secret"));

    let err = SaslTransport::connect(&transport, "127.0.0.1", address.port(), &config)
        .await
        .expect_err("PLAIN must reject a plaintext transport config");
    assert!(matches!(
        err.config_error(),
        Some(ConfigError::SaslRequiresTls)
    ));
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "the policy must be checked before dialing"
    );
}

#[tokio::test]
async fn plain_requires_confidential_transport_for_custom_io() {
    let (client_io, mut server) = duplex(64 * 1024);
    let config = SaslConfig::new(PlainMechanism::new("alice", "secret"));
    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "PLAIN").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"\0alice\0secret");
        write_handshake_message(&mut server, COMPLETE, b"").await;
    });

    let transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Confidential,
        &config,
    )
    .await
    .unwrap();
    assert_eq!(transport.mechanism_name(), "PLAIN");
    server_task.await.unwrap();
}

#[tokio::test]
async fn plain_transport_idle_probe_preserves_pending_application_bytes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let config = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    );
    let transport_config = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .unwrap();
    let (close_tx, close_rx) = tokio::sync::oneshot::channel();
    let server_task = tokio::spawn(async move {
        let (mut server, _) = listener.accept().await.unwrap();
        expect_start(&mut server, "PLAIN").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"\0alice\0secret");
        write_handshake_message(&mut server, COMPLETE, b"").await;
        write_frame(&mut server, b"pending").await;
        let _ = close_rx.await;
    });

    let mut transport =
        SaslTransport::connect(&transport_config, "127.0.0.1", address.port(), &config)
            .await
            .unwrap();

    assert!(
        !transport.is_idle_reusable(),
        "pending application bytes make the idle connection unusable"
    );
    assert_eq!(transport.receive_message().await.unwrap(), b"pending");
    assert!(transport.is_idle_reusable());

    close_tx.send(()).unwrap();
    server_task.await.unwrap();
    timeout(Duration::from_secs(2), async {
        while transport.is_idle_reusable() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the idle probe must observe the peer close");
}

#[tokio::test]
async fn plain_identity_does_not_leak_the_credential() {
    let config =
        SaslConfig::new(PlainMechanism::new("alice", "top-secret").with_authorization_id("admin"));
    assert_eq!(config.identity(), "PLAIN:5:admin:alice");
    assert!(!format!("{config:?}").contains("top-secret"));
}

#[tokio::test]
async fn plain_qop_policy_cannot_require_integrity() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let transport = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .unwrap();
    let config = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    )
    .with_qop_policy(crate::sasl::QopPolicy::AtLeast(Qop::AuthInt));

    let err = SaslTransport::connect(&transport, "127.0.0.1", address.port(), &config)
        .await
        .expect_err("PLAIN cannot provide integrity protection");
    assert_eq!(auth_error_kind(&err), AuthErrorKind::QualityOfProtection);
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "the QOP policy must be rejected before dialing"
    );
}
