//! Lock behavior against a real Hive Metastore.
//!
//! This is the standalone form of the L3 lock scenario. The shared
//! `tests/behavior/` harness owns the common environment and database
//! isolation; once that harness is available this scenario should move to
//! `tests/behavior/lock.rs` and be included by `tests/behavior_lock.rs`.
//!
//! Required:
//! - `HMS_TEST_URI`: HMS Thrift endpoint.
//!
//! Optional:
//! - `HMS_TEST_HIVE_VERSION`: reported server version, for diagnostics.
//! - `HMS_TEST_TRANSPORT`: `buffered` (default) or `framed`.
//! - `HMS_TEST_LOCK_TIMEOUT_SECS`: run the renewal/expiry timing scenario with
//!   this value as the server's `hive.txn.timeout`. The server must also run
//!   its timeout reaper at an interval no larger than one third of the timeout.

use std::time::Duration;

use hive_metastore::error::ServerError;
use hive_metastore::lock::{
    CheckLockRequest, HeartbeatRequest, LockComponent, LockLevel, LockRequest, LockState, LockType,
    UnlockRequest,
};
use hive_metastore::transport::{Framing, TransportConfig};
use hive_metastore::{Client, Error};

fn client(uri: &str) -> Client {
    let framing = match std::env::var("HMS_TEST_TRANSPORT").as_deref() {
        Ok("framed") => Framing::Framed,
        _ => Framing::Buffered,
    };
    Client::builder()
        .uri(uri)
        .transport(
            TransportConfig::builder()
                .framing(framing)
                .build()
                .expect("behavior transport configuration"),
        )
        .connect_timeout(Duration::from_secs(10))
        .attempt_timeout(Duration::from_secs(60))
        .request_timeout(Duration::from_secs(120))
        .build()
        .expect("behavior client")
}

fn exclusive_database_lock(db_name: &str, user: &str) -> LockRequest {
    LockRequest::builder(
        [LockComponent::builder(LockType::EXCLUSIVE, LockLevel::DB, db_name).build()],
        user,
        "hive_metastore-behavior",
    )
    .build()
}

fn assert_no_such_lock(error: &Error) {
    assert!(
        matches!(
            error,
            Error::Server(ServerError::NoSuchLockException { .. })
        ),
        "expected NoSuchLockException, got {error}"
    );
}

#[tokio::test]
async fn lock_contention_renewal_and_release_against_real_hms() {
    let Ok(uri) = std::env::var("HMS_TEST_URI") else {
        eprintln!("skipping L3 lock behavior: HMS_TEST_URI is not set");
        return;
    };
    let version = std::env::var("HMS_TEST_HIVE_VERSION").unwrap_or_else(|_| "unknown".to_owned());
    // The default database always exists in a fresh HMS. The shared behavior
    // harness will replace this with a uniquely created database once it owns
    // this scenario.
    let db_name = "default";

    let client_a = client(&uri);
    let client_b = client(&uri);
    let request_a = exclusive_database_lock(db_name, "alice");
    let request_b = exclusive_database_lock(db_name, "bob");

    let first = client_a.lock(&request_a).await.expect("client A lock");
    assert_eq!(
        first.state,
        LockState::ACQUIRED,
        "Hive {version}: client A must acquire the lock"
    );

    let second = client_b.lock(&request_b).await.expect("client B lock");
    assert_eq!(
        second.state,
        LockState::WAITING,
        "Hive {version}: client B must wait behind the exclusive lock"
    );

    let waiting = client_b
        .check_lock(&CheckLockRequest::builder(second.lock_id).build())
        .await
        .expect("check waiting lock");
    assert_eq!(waiting.state, LockState::WAITING);

    client_a
        .heartbeat(&HeartbeatRequest::for_lock(first.lock_id))
        .await
        .expect("renew client A lock");

    client_a
        .unlock(&UnlockRequest::new(first.lock_id))
        .await
        .expect("release client A lock");
    client_a
        .unlock(&UnlockRequest::new(first.lock_id))
        .await
        .expect("repeated standalone unlock must be idempotent");

    let acquired = client_b
        .check_lock(&CheckLockRequest::builder(second.lock_id).build())
        .await
        .expect("check lock after release");
    assert_eq!(
        acquired.state,
        LockState::ACQUIRED,
        "Hive {version}: client B must advance from WAITING to ACQUIRED"
    );

    client_b
        .unlock(&UnlockRequest::new(acquired.lock_id))
        .await
        .expect("release client B lock");

    let error = client_b
        .heartbeat(&HeartbeatRequest::for_lock(acquired.lock_id))
        .await
        .expect_err("a released lock cannot be renewed");
    assert_no_such_lock(&error);

    let Ok(timeout_secs) = std::env::var("HMS_TEST_LOCK_TIMEOUT_SECS") else {
        return;
    };
    let timeout_secs: u64 = timeout_secs
        .parse()
        .expect("HMS_TEST_LOCK_TIMEOUT_SECS must be an integer number of seconds");
    assert!(
        timeout_secs >= 6,
        "HMS_TEST_LOCK_TIMEOUT_SECS must be at least 6 seconds"
    );

    let renewal = client_a
        .lock(&request_a)
        .await
        .expect("acquire renewal lock");
    assert_eq!(renewal.state, LockState::ACQUIRED);
    let renewal_waiter = client_b
        .lock(&request_b)
        .await
        .expect("queue renewal waiter");
    assert_eq!(renewal_waiter.state, LockState::WAITING);

    tokio::time::sleep(Duration::from_secs(timeout_secs * 3 / 4)).await;
    client_a
        .heartbeat(&HeartbeatRequest::for_lock(renewal.lock_id))
        .await
        .expect("first renewal heartbeat");
    client_b
        .check_lock(&CheckLockRequest::builder(renewal_waiter.lock_id).build())
        .await
        .expect("keep the waiting lock alive");

    tokio::time::sleep(Duration::from_secs(timeout_secs * 3 / 4)).await;
    client_a
        .heartbeat(&HeartbeatRequest::for_lock(renewal.lock_id))
        .await
        .expect("heartbeat after the original deadline must succeed after renewal");
    let still_waiting = client_b
        .check_lock(&CheckLockRequest::builder(renewal_waiter.lock_id).build())
        .await
        .expect("check renewed waiting lock");
    assert_eq!(still_waiting.state, LockState::WAITING);

    tokio::time::sleep(Duration::from_secs(timeout_secs * 3 / 4)).await;
    let still_waiting = client_b
        .check_lock(&CheckLockRequest::builder(renewal_waiter.lock_id).build())
        .await
        .expect("keep the second waiting lock alive");
    assert_eq!(still_waiting.state, LockState::WAITING);

    tokio::time::sleep(Duration::from_secs(timeout_secs * 3 / 4)).await;
    let error = client_a
        .heartbeat(&HeartbeatRequest::for_lock(renewal.lock_id))
        .await
        .expect_err("lock must expire after the renewed deadline");
    assert_no_such_lock(&error);
    let handed_over = client_b
        .check_lock(&CheckLockRequest::builder(renewal_waiter.lock_id).build())
        .await
        .expect("acquire after the holder expired");
    assert_eq!(handed_over.state, LockState::ACQUIRED);
    client_b
        .unlock(&UnlockRequest::new(handed_over.lock_id))
        .await
        .expect("release handed-over lock");
}
