//! Deterministic in-memory transport transcript for the SASL state machine.
//!
//! The server side is a fixed script over a Tokio duplex stream. No socket,
//! Kerberos credential, or external service is involved.

use std::sync::Arc;

use tokio::io::duplex;

use super::support::*;
use crate::sasl::{LinkSecurity, Qop, SaslConfig, SaslTransport};

#[tokio::test]
async fn multi_round_handshake_then_representative_received_records() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(MockFactory::new(
        "MOCK",
        b"initial".to_vec(),
        vec![b"response-1".to_vec(), b"final-token".to_vec()],
        Qop::AuthInt,
    ));
    let config = SaslConfig::from_shared(factory.clone());

    let server_task = tokio::spawn(async move {
        expect_start(&mut server, "MOCK").await;

        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, OK);
        assert_eq!(payload, b"initial");

        write_handshake_message(&mut server, OK, b"challenge-1").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, OK);
        assert_eq!(payload, b"response-1");

        write_handshake_message(&mut server, OK, b"challenge-2").await;
        let (status, payload) = read_handshake_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"final-token");
        write_handshake_message(&mut server, COMPLETE, b"").await;

        let records = bounded_records();
        for record in &records {
            let mut protected = Vec::with_capacity(record.len() + 1);
            protected.push(0xa1);
            protected.extend_from_slice(record);
            write_frame(&mut server, &protected).await;
        }

        assert_eq!(read_frame(&mut server).await, b"\xa1client-record");
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .expect("complete the scripted handshake");
    assert_eq!(transport.qop(), Qop::AuthInt);
    assert_eq!(
        factory.challenges(),
        vec![b"challenge-1".to_vec(), b"challenge-2".to_vec()],
        "the session must receive each scripted challenge in order"
    );

    for expected in bounded_records() {
        assert_eq!(
            transport
                .receive_message()
                .await
                .expect("receive the next scripted record"),
            expected
        );
    }

    transport
        .send_message(b"client-record")
        .await
        .expect("send one authenticated record");
    server_task.await.expect("server script");

    assert_eq!(factory.sessions(), 1);
    assert_eq!(factory.unwraps(), bounded_records().len());
    assert_eq!(factory.wraps(), 1);
}

/// Bounded, deterministic application payloads with varied lengths and bytes.
fn bounded_records() -> Vec<Vec<u8>> {
    [
        0usize, 1, 2, 3, 7, 8, 15, 16, 31, 32, 63, 64, 255, 256, 1023, 1024, 4096,
    ]
    .into_iter()
    .map(|len| {
        (0..len)
            .map(|index| (index.wrapping_mul(37).wrapping_add(len)) as u8)
            .collect()
    })
    .collect()
}
