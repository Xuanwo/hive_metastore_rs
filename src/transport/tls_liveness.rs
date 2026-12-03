//! TLS idle-liveness probes that preserve application plaintext.

use std::future::poll_fn;
use std::sync::Arc;

use rustls::pki_types::{PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use super::Stream;

async fn tls_pair(ticket_count: usize, close: bool) -> (Stream, tokio::task::JoinHandle<()>) {
    use tokio::sync::oneshot;

    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let client = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut server = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        )
        .unwrap();
    server.send_tls13_tickets = ticket_count;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (sent, received) = oneshot::channel();
    let task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = TlsAcceptor::from(Arc::new(server))
            .accept(tcp)
            .await
            .unwrap();
        tls.flush().await.unwrap();
        if close {
            tls.shutdown().await.unwrap();
        }
        sent.send(()).unwrap();
        if !close {
            std::future::pending::<()>().await;
        }
    });
    let client_tcp = TcpStream::connect(address).await.unwrap();
    let stream = TlsConnector::from(Arc::new(client))
        .connect(ServerName::try_from("localhost").unwrap(), client_tcp)
        .await
        .unwrap();
    received.await.unwrap();
    // Establish local kernel readiness without consuming TLS bytes.
    poll_fn(|cx| stream.get_ref().0.poll_read_ready(cx))
        .await
        .unwrap();
    (Stream::Tls(Box::new(stream)), task)
}

#[tokio::test]
async fn live_and_closed_tls_are_classified_with_exhausted_budget() {
    for close in [false, true] {
        let (mut stream, task) = tls_pair(2, close).await;
        crate::test_support::exhaust_cooperative_budget().await;
        assert_eq!(stream.is_idle_reusable(), !close);
        task.abort();
        let _ = task.await;
    }
}
