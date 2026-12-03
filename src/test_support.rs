//! Shared helpers for deterministic tests.

use std::time::Duration;

/// Exhausts the calling task's Tokio cooperative budget.
///
/// `sleep(Duration::ZERO)` consumes one unit of Tokio's per-poll budget before
/// it becomes ready. Yielding once first gives the task a fresh budget, then
/// exactly 128 zero-duration sleeps leave it at zero without waiting for a
/// timer. This uses only stable Tokio APIs and behaves the same on every
/// supported platform.
pub(crate) async fn exhaust_cooperative_budget() {
    tokio::task::yield_now().await;
    for _ in 0..128 {
        tokio::time::sleep(Duration::ZERO).await;
    }
}

/// Returns the `ring` crypto provider for tests that need one explicitly.
///
/// rustls deprecated `ring::default_provider` in 0.23.48 because *ring* has no
/// post-quantum key exchange. These tests accept that classical-only limit, and
/// the library itself never selects a provider.
#[cfg(feature = "tls")]
#[allow(deprecated)]
pub(crate) fn ring_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::ring::default_provider())
}
