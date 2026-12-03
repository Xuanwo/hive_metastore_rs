//! Lock and heartbeat behavior against a real Hive Metastore.
//!
//! Both scenarios create their own database through the shared harness. They
//! are serialized because Hive 4 on Derby can deadlock independent concurrent
//! lock RPC streams; each scenario still exercises two-client contention.
//! The renewal scenario requires `HMS_TEST_LOCK_TIMEOUT_SECS`; a required run
//! fails instead of silently skipping when the timeout is missing.

use std::time::Duration;

use hive_metastore::Error;
use hive_metastore::error::ServerError;
use hive_metastore::lock::{
    CheckLockRequest, HeartbeatRequest, LockComponent, LockLevel, LockRequest, LockState, LockType,
    UnlockRequest,
};

use crate::harness::{Config, TestDatabase};

// Hive 4 on Derby can deadlock its lock enqueue/checkLock transactions when
// two independent lock RPC streams start at the same time. Each scenario
// already exercises client contention, so serialize the scenarios rather than
// adding a second concurrency stress dimension to the shared fixture.
static LOCK_TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
            error.server_error(),
            Some(ServerError::NoSuchLockException { .. })
        ),
        "expected NoSuchLockException, got {error}"
    );
}

/// Returns the configured timeout for the renewal scenario.
///
/// A non-required local run skips the timing scenario when the variable is
/// absent. A required run must fail: silently skipping in CI would hide a
/// broken timeout fixture.
fn lock_timeout_secs(config: &Config) -> Option<u64> {
    parse_lock_timeout(
        config.require,
        std::env::var("HMS_TEST_LOCK_TIMEOUT_SECS").ok(),
    )
}

fn parse_lock_timeout(require: bool, value: Option<String>) -> Option<u64> {
    let timeout = match value {
        Some(value) => value,
        None if require => panic!(
            "HMS_TEST_REQUIRE is set but HMS_TEST_LOCK_TIMEOUT_SECS is missing; \
             the lock renewal/expiry scenario cannot silently skip"
        ),
        None => {
            eprintln!("skipping lock renewal/expiry: HMS_TEST_LOCK_TIMEOUT_SECS is not set");
            return None;
        }
    };
    let timeout: u64 = timeout
        .parse()
        .expect("HMS_TEST_LOCK_TIMEOUT_SECS must be an integer number of seconds");
    assert!(
        timeout >= 6,
        "HMS_TEST_LOCK_TIMEOUT_SECS must be at least 6 seconds to leave room for RPC deadlines"
    );
    Some(timeout)
}

#[test]
fn optional_lock_timeout_skips_without_a_value() {
    assert_eq!(parse_lock_timeout(false, None), None);
    assert_eq!(parse_lock_timeout(false, Some("12".to_owned())), Some(12));
}

#[test]
#[should_panic(expected = "HMS_TEST_LOCK_TIMEOUT_SECS is missing")]
fn required_lock_timeout_fails_instead_of_skipping() {
    let _ = parse_lock_timeout(true, None);
}

#[tokio::test]
async fn lock_contention_heartbeat_and_unlock_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("database_crud") {
        return;
    }
    let _serial = LOCK_TEST_SERIAL.lock().await;

    let database = TestDatabase::create(&config, "lock")
        .await
        .expect("create lock test database");
    let db_name = database.name().to_owned();
    let client_a = database.client().clone();
    let client_b = config.client();

    let first = client_a
        .lock(&exclusive_database_lock(&db_name, "alice"))
        .await
        .expect("client A lock");
    assert_eq!(first.state, LockState::ACQUIRED);

    let second = client_b
        .lock(&exclusive_database_lock(&db_name, "bob"))
        .await
        .expect("client B lock");
    assert_eq!(second.state, LockState::WAITING);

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
    assert_eq!(acquired.state, LockState::ACQUIRED);

    client_b
        .unlock(&UnlockRequest::new(acquired.lock_id))
        .await
        .expect("release client B lock");

    let error = client_b
        .heartbeat(&HeartbeatRequest::for_lock(acquired.lock_id))
        .await
        .expect_err("a released lock cannot be renewed");
    assert_no_such_lock(&error);

    database.cleanup().await.expect("drop lock test database");
}

/// Proves that a heartbeat extends the lease past the configured server
/// timeout, and that the lock expires when no further heartbeat arrives.
///
/// Both clients keep their own lock alive, so the final transition proves the
/// holder's expiry and the waiter's acquisition rather than a missing-heartbeat
/// side effect.
#[tokio::test]
async fn heartbeat_renews_lock_past_the_server_timeout() {
    let Some(config) = Config::from_env() else {
        return;
    };
    let Some(timeout_secs) = lock_timeout_secs(&config) else {
        return;
    };
    if !config.require_capability("database_crud") {
        return;
    }
    let _serial = LOCK_TEST_SERIAL.lock().await;

    let database = TestDatabase::create(&config, "lock_renew")
        .await
        .expect("create renewal test database");
    let db_name = database.name().to_owned();
    let client_a = database.client().clone();
    let client_b = config.client();
    let request_a = exclusive_database_lock(&db_name, "alice");
    let request_b = exclusive_database_lock(&db_name, "bob");

    let lock = client_a.lock(&request_a).await.expect("acquire lock");
    assert_eq!(lock.state, LockState::ACQUIRED);
    let waiter = client_b
        .lock(&request_b)
        .await
        .expect("queue renewal waiter");
    assert_eq!(waiter.state, LockState::WAITING);

    tokio::time::sleep(Duration::from_secs(timeout_secs * 3 / 4)).await;
    client_a
        .heartbeat(&HeartbeatRequest::for_lock(lock.lock_id))
        .await
        .expect("first renewal heartbeat");
    client_b
        .check_lock(&CheckLockRequest::builder(waiter.lock_id).build())
        .await
        .expect("keep the waiting lock alive");

    tokio::time::sleep(Duration::from_secs(timeout_secs * 3 / 4)).await;
    client_a
        .heartbeat(&HeartbeatRequest::for_lock(lock.lock_id))
        .await
        .expect("heartbeat after the original deadline must succeed after renewal");
    let still_waiting = client_b
        .check_lock(&CheckLockRequest::builder(waiter.lock_id).build())
        .await
        .expect("check renewed waiting lock");
    assert_eq!(still_waiting.state, LockState::WAITING);

    tokio::time::sleep(Duration::from_secs(timeout_secs * 3 / 4)).await;
    let still_waiting = client_b
        .check_lock(&CheckLockRequest::builder(waiter.lock_id).build())
        .await
        .expect("keep the second waiting lock alive");
    assert_eq!(still_waiting.state, LockState::WAITING);

    tokio::time::sleep(Duration::from_secs(timeout_secs * 3 / 4)).await;
    let error = client_a
        .heartbeat(&HeartbeatRequest::for_lock(lock.lock_id))
        .await
        .expect_err("lock must expire after the renewed deadline");
    assert_no_such_lock(&error);
    let handed_over = client_b
        .check_lock(&CheckLockRequest::builder(waiter.lock_id).build())
        .await
        .expect("acquire after the holder expired");
    assert_eq!(handed_over.state, LockState::ACQUIRED);
    client_b
        .unlock(&UnlockRequest::new(handed_over.lock_id))
        .await
        .expect("release handed-over lock");

    database
        .cleanup()
        .await
        .expect("drop renewal test database");
}
