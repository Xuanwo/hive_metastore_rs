//! Shared helpers for deterministic tests.

use std::task::{Context, Waker};

use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

/// Exhausts the calling task's Tokio cooperative budget without relying on
/// unstable APIs that older compatible Tokio releases do not provide.
///
/// A readable socket is kept alive, then `poll_read_ready` is polled exactly
/// 128 times. The next poll must return `Pending` because Tokio checks the
/// budget before reporting the readiness that is already present.
pub(crate) async fn exhaust_cooperative_budget() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let writer = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(b"p").await.unwrap();
        stream.flush().await.unwrap();
        ready_tx.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    let probe = TcpStream::connect(address).await.unwrap();
    ready_rx.await.unwrap();

    // Start from a fresh per-poll budget after the setup awaits above.
    tokio::task::yield_now().await;
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..128 {
        assert!(
            probe.poll_read_ready(&mut cx).is_ready(),
            "readiness disappeared before the budget was exhausted"
        );
    }
    assert!(
        probe.poll_read_ready(&mut cx).is_pending(),
        "the cooperative budget was not exhausted"
    );

    writer.abort();
}
