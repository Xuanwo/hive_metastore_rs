//! Transaction, lock, heartbeat, and recovery inspection.
//!
//! ```bash
//! HIVE_METASTORE_URI=thrift://127.0.0.1:9083 \
//!     cargo run --example locks_and_txns
//! ```
//!
//! The example opens a transaction, takes an exclusive database lock, renews
//! it with a heartbeat, lists the server locks, and commits. Hive 3.1.3 and
//! 4.0.0 exercise the full path; Hive 2.3 does not expose the same transaction
//! lifecycle guarantees.

use std::env;
use std::time::Duration;

use hive_metastore::Client;
use hive_metastore::lock::{
    DataOperationType, HeartbeatRequest, LockComponent, LockLevel, LockRequest, LockState, LockType,
};
use hive_metastore::txn::{CommitTxnRequest, OpenTxnRequest, ShowLocksRequest};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let uri =
        env::var("HIVE_METASTORE_URI").unwrap_or_else(|_| "thrift://127.0.0.1:9083".to_owned());
    let client = Client::builder().uri(uri).build()?;
    let user = env::var("USER").unwrap_or_else(|_| "hive-metastore-example".to_owned());
    let host = "localhost";

    let txn_id = client
        .open_txns(&OpenTxnRequest::builder(1, user.as_str(), host).build())
        .await?
        .txn_ids[0];
    println!("opened transaction {txn_id}");

    let component = LockComponent::builder(LockType::EXCLUSIVE, LockLevel::DB, "default")
        .operation_type(DataOperationType::INSERT)
        .is_transactional(true)
        .build();
    let lock_request = LockRequest::builder([component], user.as_str(), host)
        .transaction_id(txn_id)
        .build();
    let mut lock = client.lock(&lock_request).await?;
    while lock.state == LockState::WAITING {
        tokio::time::sleep(Duration::from_millis(250)).await;
        lock = client
            .check_lock(
                &hive_metastore::lock::CheckLockRequest::builder(lock.lock_id)
                    .transaction_id(txn_id)
                    .build(),
            )
            .await?;
    }
    if lock.state != LockState::ACQUIRED {
        client
            .abort_txn(&hive_metastore::txn::AbortTxnRequest::new(txn_id))
            .await?;
        return Err(format!("lock {} ended in {:?}", lock.lock_id, lock.state).into());
    }
    println!("acquired lock {}", lock.lock_id);

    client
        .heartbeat(&HeartbeatRequest::for_lock_and_transaction(
            lock.lock_id,
            txn_id,
        ))
        .await?;
    let locks = client
        .show_locks(&ShowLocksRequest::builder().transaction_id(txn_id).build())
        .await?;
    println!(
        "show_locks reports {} row(s) for transaction {txn_id}",
        locks.locks.len()
    );

    client.commit_txn(&CommitTxnRequest::new(txn_id)).await?;
    println!("committed transaction {txn_id}; its lock was released");
    Ok(())
}
