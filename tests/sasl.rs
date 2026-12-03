//! Public SASL API tests: custom mechanism extension, TCP dialing, and PLAIN.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hive_metastore::Error;
use hive_metastore::sasl::{
    LinkSecurity, PlainMechanism, Qop, SaslConfig, SaslMechanismFactory, SaslSession,
    SaslSessionContext, SaslTransport,
};
use hive_metastore::transport::{AuthMode, Transport, TransportConfig};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, duplex};
use tokio::net::TcpListener;

const START: u8 = 0x01;
const OK: u8 = 0x02;
const COMPLETE: u8 = 0x05;

async fn read_sasl_message<S>(io: &mut S) -> (u8, Vec<u8>)
where
    S: AsyncRead + Unpin,
{
    let mut header = [0u8; 5];
    io.read_exact(&mut header).await.unwrap();
    let length = i32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    assert!(length >= 0);
    let mut payload = vec![0u8; length as usize];
    io.read_exact(&mut payload).await.unwrap();
    (header[0], payload)
}

async fn write_sasl_message<S>(io: &mut S, status: u8, payload: &[u8])
where
    S: AsyncWrite + Unpin,
{
    io.write_all(&[status]).await.unwrap();
    io.write_all(&(payload.len() as i32).to_be_bytes())
        .await
        .unwrap();
    io.write_all(payload).await.unwrap();
    io.flush().await.unwrap();
}

async fn read_frame<S>(io: &mut S) -> Vec<u8>
where
    S: AsyncRead + Unpin,
{
    let mut header = [0u8; 4];
    io.read_exact(&mut header).await.unwrap();
    let length = i32::from_be_bytes(header);
    assert!(length >= 0);
    let mut payload = vec![0u8; length as usize];
    io.read_exact(&mut payload).await.unwrap();
    payload
}

async fn write_frame<S>(io: &mut S, payload: &[u8])
where
    S: AsyncWrite + Unpin,
{
    io.write_all(&(payload.len() as i32).to_be_bytes())
        .await
        .unwrap();
    io.write_all(payload).await.unwrap();
    io.flush().await.unwrap();
}

/// A mechanism implemented outside the crate, as the Kerberos companion crate
/// will implement it.
#[derive(Debug)]
struct ExternalFactory {
    sessions: AtomicUsize,
    hosts: Mutex<Vec<String>>,
}

impl ExternalFactory {
    fn new() -> Self {
        Self {
            sessions: AtomicUsize::new(0),
            hosts: Mutex::new(Vec::new()),
        }
    }
}

impl SaslMechanismFactory for ExternalFactory {
    fn mechanism_name(&self) -> &str {
        "EXTERNAL"
    }

    fn identity(&self) -> String {
        "EXTERNAL:test".to_owned()
    }

    fn create_session(&self, ctx: &SaslSessionContext<'_>) -> Result<Box<dyn SaslSession>, Error> {
        self.hosts.lock().unwrap().push(ctx.host().to_owned());
        self.sessions.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(ExternalSession {
            step: 0,
            complete: false,
        }))
    }
}

struct ExternalSession {
    step: u8,
    complete: bool,
}

impl SaslSession for ExternalSession {
    fn initial_response(&mut self) -> Result<Vec<u8>, Error> {
        Ok(b"initial".to_vec())
    }

    fn evaluate_challenge(&mut self, challenge: &[u8]) -> Result<Vec<u8>, Error> {
        assert_eq!(challenge, b"challenge");
        self.step += 1;
        self.complete = true;
        Ok(b"final".to_vec())
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn negotiated_qop(&self) -> Result<Qop, Error> {
        Ok(Qop::Auth)
    }
}

#[tokio::test]
async fn external_mechanism_drives_a_duplex_handshake() {
    let (client_io, mut server) = duplex(64 * 1024);
    let factory = Arc::new(ExternalFactory::new());
    let config = SaslConfig::from_shared(factory.clone());

    let server_task = tokio::spawn(async move {
        let (status, payload) = read_sasl_message(&mut server).await;
        assert_eq!(status, START);
        assert_eq!(payload, b"EXTERNAL");

        let (status, payload) = read_sasl_message(&mut server).await;
        assert_eq!(status, OK);
        assert_eq!(payload, b"initial");

        write_sasl_message(&mut server, OK, b"challenge").await;
        let (status, payload) = read_sasl_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"final");
        write_sasl_message(&mut server, COMPLETE, b"").await;

        assert_eq!(read_frame(&mut server).await, b"ping");
        write_frame(&mut server, b"pong").await;
    });

    let mut transport = SaslTransport::over_io(
        client_io,
        "metastore.example",
        LinkSecurity::Plaintext,
        &config,
    )
    .await
    .unwrap();
    transport.send_message(b"ping").await.unwrap();
    assert_eq!(transport.receive_message().await.unwrap(), b"pong");
    server_task.await.unwrap();
    assert_eq!(factory.sessions.load(Ordering::SeqCst), 1);
    assert_eq!(
        factory.hosts.lock().unwrap().as_slice(),
        ["metastore.example"]
    );
    assert_eq!(config.identity(), "EXTERNAL:test");
}

#[tokio::test]
async fn connect_dials_and_authenticates_over_tcp() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let (mut server, _) = listener.accept().await.unwrap();
        let (status, payload) = read_sasl_message(&mut server).await;
        assert_eq!(status, START);
        assert_eq!(payload, b"EXTERNAL");
        let _ = read_sasl_message(&mut server).await;
        write_sasl_message(&mut server, OK, b"challenge").await;
        let (status, payload) = read_sasl_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"final");
        write_sasl_message(&mut server, COMPLETE, b"").await;
        assert_eq!(read_frame(&mut server).await, b"over-tcp");
        write_frame(&mut server, b"reply").await;
        // The client's graceful shutdown is observable as a clean EOF.
        let mut byte = [0u8; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });

    let transport_config = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .unwrap();
    let config = SaslConfig::new(ExternalFactory::new());
    let mut transport =
        SaslTransport::connect(&transport_config, "127.0.0.1", address.port(), &config)
            .await
            .unwrap();
    transport.send_message(b"over-tcp").await.unwrap();
    assert_eq!(transport.receive_message().await.unwrap(), b"reply");
    transport.shutdown().await.unwrap();
    server_task.await.unwrap();
}

#[tokio::test]
async fn plain_connects_over_loopback_when_explicitly_allowed() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let (mut server, _) = listener.accept().await.unwrap();
        let (status, payload) = read_sasl_message(&mut server).await;
        assert_eq!(status, START);
        assert_eq!(payload, b"PLAIN");
        let (status, payload) = read_sasl_message(&mut server).await;
        assert_eq!(status, COMPLETE);
        assert_eq!(payload, b"\0alice\0secret");
        write_sasl_message(&mut server, COMPLETE, b"").await;
        assert_eq!(read_frame(&mut server).await, b"hello");
        write_frame(&mut server, b"world").await;
    });

    let transport_config = TransportConfig::builder()
        .auth(AuthMode::Sasl)
        .build()
        .unwrap();
    let config = SaslConfig::new(
        PlainMechanism::new("alice", "secret").with_allow_plaintext_credentials(true),
    );
    let mut transport =
        SaslTransport::connect(&transport_config, "127.0.0.1", address.port(), &config)
            .await
            .unwrap();
    transport.send_message(b"hello").await.unwrap();
    assert_eq!(transport.receive_message().await.unwrap(), b"world");
    server_task.await.unwrap();
}

#[tokio::test]
async fn noauth_uses_the_direct_transport_without_tsasl_bytes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let (mut server, _) = listener.accept().await.unwrap();
        let mut message = [0u8; 4];
        server.read_exact(&mut message).await.unwrap();
        assert_ne!(
            message[0], START,
            "NoAuth must not send a TSASL status byte"
        );
        assert_eq!(&message, b"ping");
        server.write_all(&message).await.unwrap();
        server.flush().await.unwrap();
    });

    let transport_config = TransportConfig::builder().build().unwrap();
    let mut transport = Transport::connect(&transport_config, "127.0.0.1", address.port())
        .await
        .unwrap();
    transport.write_all(b"ping").await.unwrap();
    transport.flush().await.unwrap();
    let mut reply = [0u8; 4];
    transport.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ping");
    server_task.await.unwrap();
}
