//! Behavioral tests for the buffered and framed transports.

use std::future::Future;
use std::io;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use hive_metastore::error::ConfigError;
use hive_metastore::transport::{AuthMode, Buffered, Framed, Framing, Transport, TransportConfig};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, duplex};
use tokio::net::TcpListener;

#[tokio::test]
async fn framed_write_flushes_one_length_prefixed_frame() {
    let (client, mut server) = duplex(64);
    let mut framed = Framed::new(client, i32::MAX as usize).unwrap();

    // Several writes still produce a single frame.
    framed.write_all(b"he").await.unwrap();
    framed.write_all(b"llo").await.unwrap();
    framed.flush().await.unwrap();

    let mut header = [0u8; 4];
    server.read_exact(&mut header).await.unwrap();
    assert_eq!(i32::from_be_bytes(header), 5);
    let mut payload = [0u8; 5];
    server.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"hello");
}

#[tokio::test]
async fn framed_write_after_flush_starts_the_next_frame() {
    let (client, mut server) = duplex(64);
    let mut framed = Framed::new(client, i32::MAX as usize).unwrap();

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
    assert_eq!(i32::from_be_bytes(header), 5);
    let mut payload = [0u8; 5];
    server.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"first");

    server.read_exact(&mut header).await.unwrap();
    assert_eq!(i32::from_be_bytes(header), 6);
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
async fn framed_read_returns_clean_eof_between_frames() {
    let wire: &[u8] = b"\x00\x00\x00\x04ping";
    let mut framed = Framed::new(wire, 1024).unwrap();
    let mut payload = Vec::new();
    let read = framed.read_to_end(&mut payload).await.unwrap();
    assert_eq!(read, 4);
    assert_eq!(payload, b"ping");
}

#[tokio::test]
async fn framed_zero_capacity_read_completes_without_starting_a_frame() {
    let (mut peer, client) = duplex(16);
    let mut framed = Framed::new(client, 1024).unwrap();
    {
        let mut empty_read = std::pin::pin!(framed.read(&mut []));
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(
            empty_read.as_mut().poll(&mut context),
            Poll::Ready(Ok(0))
        ));
    }
    assert!(framed.is_frame_exhausted());

    peer.write_all(b"\x00\x00\x00\x04ping").await.unwrap();
    let mut payload = [0u8; 4];
    framed.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"ping");
}

#[tokio::test]
async fn framed_read_reports_truncated_length_prefix() {
    let wire: &[u8] = b"\x00\x00";
    let mut framed = Framed::new(wire, 1024).unwrap();
    let mut payload = Vec::new();
    let err = framed.read_to_end(&mut payload).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

#[tokio::test]
async fn framed_read_reports_truncated_payload() {
    let wire: &[u8] = b"\x00\x00\x00\x05ab";
    let mut framed = Framed::new(wire, 1024).unwrap();
    let mut payload = Vec::new();
    let err = framed.read_to_end(&mut payload).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}

#[tokio::test]
async fn framed_read_reports_empty_frames() {
    let wire: &[u8] = b"\x00\x00\x00\x00";
    let mut framed = Framed::new(wire, 1024).unwrap();
    let mut payload = Vec::new();
    let err = framed.read_to_end(&mut payload).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn framed_read_rejects_negative_lengths() {
    // Apache Thrift frame lengths are signed i32 values; -1 must not be
    // interpreted as a huge unsigned frame.
    let wire: &[u8] = b"\xff\xff\xff\xff";
    let mut framed = Framed::new(wire, i32::MAX as usize).unwrap();
    let mut payload = Vec::new();
    let err = framed.read_to_end(&mut payload).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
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
async fn next_frame_is_bounded_to_one_frame() {
    let (mut server, client) = duplex(64);
    let mut framed = Framed::new(client, 1024).unwrap();
    server.write_all(&[0, 0, 0, 4]).await.unwrap();
    server.write_all(b"ping").await.unwrap();
    server.write_all(&[0, 0, 0, 4]).await.unwrap();
    server.write_all(b"pong").await.unwrap();

    {
        let mut frame = framed.next_frame().await.unwrap().unwrap();
        let mut payload = Vec::new();
        frame.read_to_end(&mut payload).await.unwrap();
        assert_eq!(payload, b"ping");
        assert!(frame.is_exhausted());
    }

    let mut frame = framed.next_frame().await.unwrap().unwrap();
    let mut payload = Vec::new();
    frame.read_to_end(&mut payload).await.unwrap();
    assert_eq!(payload, b"pong");
}

#[tokio::test]
async fn next_frame_returns_none_at_clean_eof() {
    let wire: &[u8] = b"\x00\x00\x00\x04ping";
    let mut framed = Framed::new(wire, 1024).unwrap();
    {
        let mut frame = framed.next_frame().await.unwrap().unwrap();
        let mut payload = Vec::new();
        frame.read_to_end(&mut payload).await.unwrap();
        assert_eq!(payload, b"ping");
    }
    assert!(framed.next_frame().await.unwrap().is_none());
}

#[tokio::test]
async fn next_frame_resumes_after_a_cancelled_length_prefix_read() {
    let (mut peer, client) = duplex(16);
    let mut framed = Framed::new(client, 1024).unwrap();
    let mut context = Context::from_waker(Waker::noop());

    peer.write_all(&[0, 0]).await.unwrap();
    {
        let mut next = std::pin::pin!(framed.next_frame());
        assert!(next.as_mut().poll(&mut context).is_pending());
    }
    assert!(!framed.is_frame_exhausted());

    peer.write_all(&[0, 4]).await.unwrap();
    peer.write_all(b"ping").await.unwrap();
    let mut frame = framed.next_frame().await.unwrap().unwrap();
    let mut payload = Vec::new();
    frame.read_to_end(&mut payload).await.unwrap();
    assert_eq!(payload, b"ping");
}

#[tokio::test]
async fn next_frame_rejects_an_under_consumed_frame() {
    let (mut server, client) = duplex(64);
    let mut framed = Framed::new(client, 1024).unwrap();
    server.write_all(&[0, 0, 0, 4]).await.unwrap();
    server.write_all(b"ping").await.unwrap();
    server.write_all(&[0, 0, 0, 4]).await.unwrap();
    server.write_all(b"pong").await.unwrap();

    {
        let mut frame = framed.next_frame().await.unwrap().unwrap();
        let mut two = [0u8; 2];
        frame.read_exact(&mut two).await.unwrap();
        assert_eq!(&two, b"pi");
    }
    let err = framed.next_frame().await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn transport_next_frame_reads_one_frame_at_a_time() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        tcp.write_all(&[0, 0, 0, 4]).await.unwrap();
        tcp.write_all(b"ping").await.unwrap();
        tcp.write_all(&[0, 0, 0, 4]).await.unwrap();
        tcp.write_all(b"pong").await.unwrap();
        tcp.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    });

    let config = TransportConfig::builder()
        .framing(Framing::Framed)
        .build()
        .unwrap();
    let mut transport = Transport::connect(&config, "127.0.0.1", addr.port())
        .await
        .unwrap();
    assert!(!transport.is_tls());

    {
        let mut first = transport.next_frame().await.unwrap().unwrap();
        assert_eq!(first.frame_len(), 4);
        let mut payload = Vec::new();
        first.read_to_end(&mut payload).await.unwrap();
        assert_eq!(payload, b"ping");
    }

    let mut second = transport.next_frame().await.unwrap().unwrap();
    let mut payload = Vec::new();
    second.read_to_end(&mut payload).await.unwrap();
    assert_eq!(payload, b"pong");

    server.await.unwrap();
}

#[tokio::test]
async fn transport_next_frame_requires_framing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (_tcp, _) = listener.accept().await.unwrap();
    });

    let config = TransportConfig::builder().build().unwrap();
    let mut transport = Transport::connect(&config, "127.0.0.1", addr.port())
        .await
        .unwrap();
    let err = transport.next_frame().await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    server.await.unwrap();
}

#[tokio::test]
async fn buffered_zero_capacity_read_completes_without_data() {
    let (_peer, client) = duplex(16);
    let mut buffered = Buffered::new(client);
    let mut empty_read = std::pin::pin!(buffered.read(&mut []));
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(
        empty_read.as_mut().poll(&mut context),
        Poll::Ready(Ok(0))
    ));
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
        err.config_error(),
        Some(ConfigError::SaslWithFramedTransport)
    ));
}

#[tokio::test]
async fn frame_size_limits_are_truthful() {
    // The signed wire prefix caps the effective limit even when a larger
    // value is requested.
    assert_eq!(
        Framed::new((), usize::MAX).unwrap().max_frame_size(),
        i32::MAX as usize
    );
    let config = TransportConfig::builder()
        .max_frame_size(usize::MAX)
        .build()
        .unwrap();
    assert_eq!(config.max_frame_size(), i32::MAX as usize);

    // A smaller configured limit stays effective.
    assert_eq!(Framed::new((), 4).unwrap().max_frame_size(), 4);
    let config = TransportConfig::builder()
        .max_frame_size(4)
        .build()
        .unwrap();
    assert_eq!(config.max_frame_size(), 4);
}

#[tokio::test]
async fn transport_connect_requires_the_sasl_transport_for_sasl_configs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let config = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .unwrap();

    let err = Transport::connect(&config, "127.0.0.1", address.port())
        .await
        .expect_err("the unauthenticated transport must reject a SASL config");
    assert!(matches!(
        err.config_error(),
        Some(ConfigError::SaslHandshakeRequired)
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "the auth-mode check must run before dialing"
    );
}
