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
