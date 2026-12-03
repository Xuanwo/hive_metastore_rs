//! Transaction lifecycle against a real Hive Metastore.
//!
//! The scenarios open a transaction, attach a transactional lock, heartbeat
//! it, inspect it with `show_locks`, and finish it with `commit_txn` or
//! `abort_txn`. They are serialized because Hive 4 on Derby can deadlock
//! independent transaction/lock RPC streams; each scenario still exercises two
//! client handles.

use hive_metastore::Error;
use hive_metastore::error::ServerError;
use hive_metastore::lock::{
    DataOperationType, HeartbeatRequest, LockComponent, LockLevel, LockRequest, LockState, LockType,
};
use hive_metastore::txn::{AbortTxnRequest, CommitTxnRequest, OpenTxnRequest, ShowLocksRequest};

use crate::harness::{Config, TestDatabase, unique_name};

static TXN_TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const USER: &str = "hive_metastore-behavior";
const HOST: &str = "hive_metastore-behavior";

fn transactional_lock(db_name: &str, txn_id: i64) -> LockRequest {
    LockRequest::builder(
        [
            LockComponent::builder(LockType::EXCLUSIVE, LockLevel::DB, db_name)
                .operation_type(DataOperationType::INSERT)
                .is_transactional(true)
                .build(),
        ],
        USER,
        HOST,
    )
    .transaction_id(txn_id)
    .build()
}

fn assert_no_such_txn(error: &Error) {
    assert!(
        matches!(
            error.server_error(),
            Some(ServerError::NoSuchTxnException { .. })
        ),
        "expected NoSuchTxnException, got {error}"
    );
}

fn assert_txn_aborted(error: &Error) {
    assert!(
        matches!(
            error.server_error(),
            Some(ServerError::TxnAbortedException { .. })
        ),
        "expected TxnAbortedException, got {error}"
    );
}

async fn open_one_transaction(config: &Config) -> i64 {
    let response = config
        .client()
        .open_txns(&OpenTxnRequest::builder(1, USER, HOST).build())
        .await
        .expect("open transaction");
    assert_eq!(response.txn_ids.len(), 1);
    response.txn_ids[0]
}

async fn show_database_locks(
    config: &Config,
    db_name: &str,
) -> Vec<hive_metastore::txn::ShowLocksResponseElement> {
    config
        .client()
        .show_locks(&ShowLocksRequest::builder().db_name(db_name).build())
        .await
        .expect("show locks")
        .locks
}

#[tokio::test]
async fn transaction_commit_flow_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("transaction_lifecycle") {
        return;
    }
    let _serial = TXN_TEST_SERIAL.lock().await;

    let database = TestDatabase::create(&config, "txn_commit")
        .await
        .expect("create transaction test database");
    let db_name = database.name().to_owned();
    let client = database.client();
    let txn_id = open_one_transaction(&config).await;

    let lock = client
        .lock(&transactional_lock(&db_name, txn_id))
        .await
        .expect("transactional lock");
    assert_eq!(lock.state, LockState::ACQUIRED);

    client
        .heartbeat(&HeartbeatRequest::for_transaction(txn_id))
        .await
        .expect("heartbeat transaction");
    client
        .heartbeat(&HeartbeatRequest::for_lock(lock.lock_id))
        .await
        .expect("heartbeat transactional lock");

    let locks = show_database_locks(&config, &db_name).await;
    let element = locks
        .iter()
        .find(|element| element.lock_id == lock.lock_id)
        .expect("transactional lock must appear in show_locks");
    assert_eq!(element.transaction_id, Some(txn_id));
    assert_eq!(element.db_name, db_name);
    assert_eq!(element.state, LockState::ACQUIRED);
    assert_eq!(element.lock_type, LockType::EXCLUSIVE);
    assert_eq!(element.user, USER);
    assert_eq!(element.hostname, HOST);
    assert!(
        element.last_heartbeat > 0,
        "show_locks must report the last heartbeat time"
    );

    if config.hive_major >= 4 {
        let by_transaction = client
            .show_locks(&ShowLocksRequest::builder().transaction_id(txn_id).build())
            .await
            .expect("show locks by transaction");
        assert!(
            by_transaction
                .locks
                .iter()
                .any(|element| element.lock_id == lock.lock_id),
            "Hive 4 transaction filter must return the lock"
        );
    }

    client
        .commit_txn(&CommitTxnRequest::new(txn_id))
        .await
        .expect("commit transaction");
    assert!(
        show_database_locks(&config, &db_name).await.is_empty(),
        "commit must release the transaction's locks"
    );

    // Hive 4 keeps the transaction row and makes an empty-commit replay a
    // no-op. Hive 2.3/3.1.3 delete the row, so the same replay reports
    // NoSuchTxnException even though the original commit succeeded.
    let empty_txn = open_one_transaction(&config).await;
    client
        .commit_txn(&CommitTxnRequest::new(empty_txn))
        .await
        .expect("commit empty transaction");
    let replay = client.commit_txn(&CommitTxnRequest::new(empty_txn)).await;
    if config.hive_major >= 4 {
        replay.expect("Hive 4 repeated commit is a no-op");
    } else {
        let error = replay.expect_err("older HMS deletes the committed transaction row");
        assert_no_such_txn(&error);
    }

    let missing = i64::MAX - 1;
    let error = client
        .commit_txn(&CommitTxnRequest::new(missing))
        .await
        .expect_err("a missing transaction cannot be committed");
    assert_no_such_txn(&error);

    database.cleanup().await.expect("drop transaction database");
}

#[tokio::test]
async fn show_locks_filters_two_transactions_across_versions() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("transaction_lifecycle") {
        return;
    }
    let _serial = TXN_TEST_SERIAL.lock().await;

    let client = config.client();
    let scopes = [unique_name("txn_filter_a"), unique_name("txn_filter_b")];
    let txns = client
        .open_txns(&OpenTxnRequest::builder(2, USER, HOST).build())
        .await
        .expect("open transactions")
        .txn_ids;
    for (scope, txn_id) in scopes.iter().zip(txns.iter().copied()) {
        let lock = client
            .lock(&transactional_lock(scope, txn_id))
            .await
            .expect("transactional lock");
        assert_eq!(lock.state, LockState::ACQUIRED);
    }

    let normal = client
        .show_locks(&ShowLocksRequest::builder().build())
        .await
        .expect("show all locks");
    let extended = client
        .show_locks(&ShowLocksRequest::builder().is_extended(true).build())
        .await
        .expect("show locks with is_extended");
    assert_eq!(
        normal, extended,
        "Hive 2.3.7/3.1.3/4.0.0 ignore is_extended and return the same extended rows"
    );

    for (scope, txn_id) in scopes.iter().zip(txns.iter().copied()) {
        let filtered = client
            .show_locks(&ShowLocksRequest::builder().db_name(scope).build())
            .await
            .expect("show locks by database");
        assert_eq!(
            filtered.locks.len(),
            1,
            "database filter must select one lock"
        );
        assert_eq!(filtered.locks[0].db_name, *scope);
        assert_eq!(filtered.locks[0].transaction_id, Some(txn_id));
        assert!(
            filtered.locks[0].lock_id_internal.is_some(),
            "the server must populate the extended lock id"
        );
    }

    let by_transaction = client
        .show_locks(&ShowLocksRequest::builder().transaction_id(txns[0]).build())
        .await
        .expect("show locks by transaction");
    if config.hive_major >= 4 {
        assert_eq!(by_transaction.locks.len(), 1);
        assert_eq!(by_transaction.locks[0].transaction_id, Some(txns[0]));
        assert_eq!(by_transaction.locks[0].db_name, scopes[0]);
    } else {
        assert_eq!(
            by_transaction, normal,
            "Hive 2.3.7/3.1.3 ignore the unknown transaction filter field"
        );
    }

    for txn_id in txns {
        client
            .commit_txn(&CommitTxnRequest::new(txn_id))
            .await
            .expect("release transaction lock");
    }
}

#[tokio::test]
async fn transaction_abort_flow_against_real_hms() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if !config.require_capability("transaction_lifecycle") {
        return;
    }
    let _serial = TXN_TEST_SERIAL.lock().await;

    let database = TestDatabase::create(&config, "txn_abort")
        .await
        .expect("create transaction test database");
    let db_name = database.name().to_owned();
    let client = database.client();
    let txn_id = open_one_transaction(&config).await;

    let lock = client
        .lock(&transactional_lock(&db_name, txn_id))
        .await
        .expect("transactional lock");
    assert_eq!(lock.state, LockState::ACQUIRED);

    client
        .heartbeat(&HeartbeatRequest::for_transaction(txn_id))
        .await
        .expect("heartbeat transaction");

    let locks = show_database_locks(&config, &db_name).await;
    assert!(
        locks.iter().any(|element| element.lock_id == lock.lock_id),
        "transactional lock must appear in show_locks before abort"
    );

    client
        .abort_txn(&AbortTxnRequest::new(txn_id))
        .await
        .expect("abort transaction");
    assert!(
        show_database_locks(&config, &db_name).await.is_empty(),
        "abort must release the transaction's locks"
    );

    // Hive treats a repeated abort as an idempotent no-op.
    client
        .abort_txn(&AbortTxnRequest::new(txn_id))
        .await
        .expect("repeated abort");

    let error = client
        .commit_txn(&CommitTxnRequest::new(txn_id))
        .await
        .expect_err("an aborted transaction cannot be committed");
    assert_txn_aborted(&error);

    database.cleanup().await.expect("drop transaction database");
}
