//! Behavioral tests for the buffered and framed transports.

use std::io;
use std::time::Duration;

use hive_metastore::error::{ConfigError, Error};
use hive_metastore::transport::{AuthMode, Buffered, Framed, Framing, TransportConfig};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, duplex};

#[tokio::test]
async fn framed_write_flushes_one_length_prefixed_frame() {
    let (client, mut server) = duplex(64);
    let mut framed = Framed::new(client, u32::MAX as usize).unwrap();

    // Several writes still produce a single frame.
    framed.write_all(b"he").await.unwrap();
    framed.write_all(b"llo").await.unwrap();
    framed.flush().await.unwrap();

    let mut header = [0u8; 4];
    server.read_exact(&mut header).await.unwrap();
    assert_eq!(u32::from_be_bytes(header), 5);
    let mut payload = [0u8; 5];
    server.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"hello");
}

#[tokio::test]
async fn framed_write_after_flush_starts_the_next_frame() {
    let (client, mut server) = duplex(64);
    let mut framed = Framed::new(client, u32::MAX as usize).unwrap();

    framed.write_all(b"one").await.unwrap();
    framed.flush().await.unwrap();
    framed.write_all(b"two").await.unwrap();
    framed.flush().await.unwrap();

    let mut first = [0u8; 7];
    server.read_exact(&mut first).await.unwrap();
    assert_eq!(first, [0, 0, 0, 3, b'o', b'n', b'e']);
    let mut second = [0u8; 7];
    server.read_exact(&mut second).await.unwrap();
    assert_eq!(second, [0, 0, 0, 3, b't', b'w', b'o']);
}

#[tokio::test]
async fn framed_flush_drains_writes_that_arrived_while_flushing() {
    // A four-byte duplex buffer makes the first flush return pending after a
    // partial write, so the second write lands while a frame is in flight.
    let (client, mut server) = duplex(4);
    let mut framed = Framed::new(client, 1024).unwrap();

    framed.write_all(b"first").await.unwrap();
    let flush = tokio::time::timeout(Duration::ZERO, framed.flush()).await;
    assert!(flush.is_err(), "the first flush must not complete yet");
    framed.write_all(b"second").await.unwrap();

    let writer = tokio::spawn(async move {
        framed.flush().await.unwrap();
        framed
    });

    let mut header = [0u8; 4];
    server.read_exact(&mut header).await.unwrap();
    assert_eq!(u32::from_be_bytes(header), 5);
    let mut payload = [0u8; 5];
    server.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"first");

    server.read_exact(&mut header).await.unwrap();
    assert_eq!(u32::from_be_bytes(header), 6);
    let mut payload = [0u8; 6];
    server.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"second");

    writer.await.unwrap();
}

#[tokio::test]
async fn framed_reads_assembles_frames_from_partial_writes() {
    let (mut server, client) = duplex(8);
    let mut framed = Framed::new(client, 1024).unwrap();

    let writer = tokio::spawn(async move {
        server.write_all(&[0, 0]).await.unwrap();
        tokio::task::yield_now().await;
        server.write_all(&[0, 4]).await.unwrap();
        for byte in b"ping" {
            server.write_all(&[*byte]).await.unwrap();
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        server.write_all(&[0, 0, 0, 4]).await.unwrap();
        server.write_all(b"pong").await.unwrap();
    });

    let mut payload = [0u8; 4];
    framed.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"ping");
    framed.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"pong");
    writer.await.unwrap();
}

#[tokio::test]
async fn framed_read_reports_empty_frames() {
    let (mut server, client) = duplex(8);
    let mut framed = Framed::new(client, 1024).unwrap();

    server.write_all(&[0, 0, 0, 0]).await.unwrap();
    let mut byte = [0u8; 1];
    let err = framed.read(&mut byte).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn framed_read_reports_truncated_frames() {
    let (mut server, client) = duplex(8);
    let mut framed = Framed::new(client, 1024).unwrap();

    server.write_all(&[0, 0, 0, 5]).await.unwrap();
    server.write_all(b"ab").await.unwrap();
    drop(server);

    let mut payload = [0u8; 5];
    let err = framed.read_exact(&mut payload).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

#[tokio::test]
async fn framed_rejects_frames_larger_than_the_limit() {
    let (client, mut server) = duplex(64);
    let mut framed = Framed::new(client, 4).unwrap();

    let err = framed.write_all(b"12345").await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);

    server.write_all(&[0, 0, 0, 5]).await.unwrap();
    let mut byte = [0u8; 1];
    let err = framed.read(&mut byte).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn framed_reports_frame_boundaries() {
    let (mut server, client) = duplex(64);
    let mut framed = Framed::new(client, 1024).unwrap();

    assert!(framed.is_frame_exhausted());
    server.write_all(&[0, 0, 0, 4]).await.unwrap();
    server.write_all(b"data").await.unwrap();

    let mut payload = [0u8; 2];
    framed.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"da");
    assert!(!framed.is_frame_exhausted());

    framed.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"ta");
    assert!(framed.is_frame_exhausted());
}

#[tokio::test]
async fn buffered_transport_passes_bytes_through() {
    let (client, mut server) = duplex(64);
    let mut buffered = Buffered::new(client);

    buffered.write_all(b"hello").await.unwrap();
    buffered.flush().await.unwrap();

    let mut received = [0u8; 5];
    server.read_exact(&mut received).await.unwrap();
    assert_eq!(&received, b"hello");

    server.write_all(b"world").await.unwrap();
    let available = buffered.fill_buf().await.unwrap();
    assert_eq!(available, b"world");
    buffered.consume(5);
}

#[tokio::test]
async fn transport_config_rejects_sasl_with_framed_transport() {
    let err = TransportConfig::builder()
        .framing(Framing::Framed)
        .auth(AuthMode::Sasl)
        .build()
        .unwrap_err();
    assert!(matches!(
        err,
        Error::Config(ConfigError::SaslWithFramedTransport)
    ));
}
