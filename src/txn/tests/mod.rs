//! Transaction model and client tests.
//!
//! The wire tests exercise the Hive 4.0.0 field layout, optional-field
//! presence, unknown-field retention, and unknown enum values. The client
//! tests use a small in-process transaction manager that follows the Hive
//! commit/abort semantics this client depends on: commit and abort are
//! idempotent for an already committed or aborted transaction, commit of an
//! aborted transaction returns `TxnAbortedException`, and a missing
//! transaction returns `NoSuchTxnException`.

use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

use crate::client::Client;
use crate::error::ServerError;
use crate::lock::{LockState, LockType};
use crate::transport::{Framing, TransportConfig};
use crate::txn::{
    AbortTxnRequest, CommitTxnKeyValue, CommitTxnRequest, OpenTxnRequest, OpenTxnsResponse,
    ReplLastIdInfo, ShowLocksRequest, ShowLocksResponse, ShowLocksResponseElement, TxnType,
    WriteEventInfo,
};
use crate::wire::{
    MessageType, Reply, ThriftValue, WireConfig, WireType, encode_message, read_request_payload,
    read_response_payload,
};

use super::{
    AbortTxnArgs, AbortTxnError, AbortTxnResult, CommitTxnArgs, CommitTxnError, CommitTxnResult,
    OpenTxnsArgs, OpenTxnsResult, ShowLocksArgs, ShowLocksResult,
};

fn server_config() -> WireConfig {
    WireConfig::default()
}

// ---------------------------------------------------------------------------
// Wire model tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn open_txn_request_round_trip_preserves_every_field() {
    let request = OpenTxnRequest::builder(2, "alice", "host.example")
        .agent_info("hive-metastore-test")
        .repl_policy("repl")
        .repl_src_txn_ids([11, 12])
        .txn_type(TxnType::READ_ONLY)
        .build();

    let args = OpenTxnsArgs {
        request: request.clone(),
        unknown_fields: Default::default(),
    };
    let encoded = encode_message(server_config(), "open_txns", MessageType::Call, 7, &args)
        .expect("encode open_txns");
    let (header, decoded) = read_request_payload::<OpenTxnsArgs>(&encoded, server_config())
        .await
        .expect("decode open_txns");

    assert_eq!(header.method, "open_txns");
    assert_eq!(header.seqid, 7);
    assert_eq!(decoded.request, request);
}

#[tokio::test]
async fn open_txns_response_preserves_unknown_fields() {
    let mut response = OpenTxnsResponse {
        txn_ids: vec![11, 12],
        ..OpenTxnsResponse::default()
    };
    response
        .unknown_fields
        .insert(2, WireType::I64, 99_i64.to_be_bytes().to_vec())
        .expect("open_txns response unknown field");

    let result = OpenTxnsResult::success(response.clone());
    let encoded = encode_message(server_config(), "open_txns", MessageType::Reply, 6, &result)
        .expect("encode open_txns reply");
    let reply = read_response_payload::<OpenTxnsResult>(&encoded, server_config(), "open_txns", 6)
        .await
        .expect("decode open_txns reply");
    let Reply::Success(decoded) = reply;
    assert_eq!(decoded, response);
    assert_eq!(
        decoded.unknown_fields().get(2).unwrap().bytes(),
        &99_i64.to_be_bytes()
    );

    let reencoded = encode_message(
        server_config(),
        "open_txns",
        MessageType::Reply,
        7,
        &OpenTxnsResult::success(decoded),
    )
    .expect("re-encode open_txns reply");
    let reply =
        read_response_payload::<OpenTxnsResult>(&reencoded, server_config(), "open_txns", 7)
            .await
            .expect("decode re-encoded open_txns reply");
    let Reply::Success(decoded) = reply;
    assert_eq!(decoded.txn_ids, vec![11, 12]);
    assert_eq!(
        decoded.unknown_fields().get(2).unwrap().bytes(),
        &99_i64.to_be_bytes()
    );
}

#[tokio::test]
async fn hive4_open_txn_fields_stay_absent_when_unset() {
    let base = OpenTxnRequest::builder(1, "alice", "host")
        .repl_policy("repl")
        .build();
    let without = encoded_open_txn(&base);

    let mut with_txn_type = base.clone();
    with_txn_type.txn_type = Some(TxnType::DEFAULT);
    let with = encoded_open_txn(&with_txn_type);

    assert!(
        with.len() > without.len(),
        "an explicitly set Hive 4 transaction type must add bytes, while an unset one must stay absent"
    );

    let bare = OpenTxnRequest::builder(1, "alice", "host").build();
    assert!(
        encoded_open_txn(&bare).len() < without.len(),
        "an unset replication policy must not be encoded"
    );
}

fn encoded_open_txn(request: &OpenTxnRequest) -> Vec<u8> {
    let args = OpenTxnsArgs {
        request: request.clone(),
        unknown_fields: Default::default(),
    };
    encode_message(server_config(), "open_txns", MessageType::Call, 1, &args).expect("encode")
}

#[tokio::test]
async fn commit_txn_request_round_trip_preserves_nested_models() {
    let mut write_event = WriteEventInfo::builder(5, "db", "table", "file:/tmp/a,file:/tmp/b")
        .partition("day=2026-12-03")
        .table_obj("table-object")
        .partition_obj("partition-object")
        .build();
    write_event
        .unknown_fields
        .insert(8, WireType::I64, 42_i64.to_be_bytes().to_vec())
        .expect("write event unknown field");

    let mut repl_last_id = ReplLastIdInfo::builder("db", 17)
        .table("table")
        .catalog("hive")
        .partition_list(["day=2026-12-03", "day=2026-12-04"])
        .build();
    repl_last_id
        .unknown_fields
        .insert(6, WireType::I64, 7_i64.to_be_bytes().to_vec())
        .expect("replication unknown field");

    let mut key_value = CommitTxnKeyValue::builder(9, "key", "value").build();
    key_value
        .unknown_fields
        .insert(4, WireType::I64, 8_i64.to_be_bytes().to_vec())
        .expect("key/value unknown field");

    let request = CommitTxnRequest::builder(31)
        .repl_policy("repl")
        .write_event_infos([write_event.clone()])
        .repl_last_id_info(repl_last_id.clone())
        .key_value(key_value.clone())
        .excl_write_enabled(false)
        .txn_type(TxnType::SOFT_DELETE)
        .build();

    let args = CommitTxnArgs {
        request: request.clone(),
        unknown_fields: Default::default(),
    };
    let encoded = encode_message(server_config(), "commit_txn", MessageType::Call, 8, &args)
        .expect("encode commit_txn");
    let (header, decoded) = read_request_payload::<CommitTxnArgs>(&encoded, server_config())
        .await
        .expect("decode commit_txn");

    assert_eq!(header.method, "commit_txn");
    assert_eq!(header.seqid, 8);
    assert_eq!(decoded.request, request);
    assert_eq!(
        decoded.request.write_event_infos.as_ref().unwrap()[0]
            .unknown_fields()
            .get(8)
            .unwrap()
            .bytes(),
        &42_i64.to_be_bytes()
    );

    let reencoded = encode_message(
        server_config(),
        "commit_txn",
        MessageType::Call,
        9,
        &decoded,
    )
    .expect("re-encode commit_txn");
    let (_, round_tripped) = read_request_payload::<CommitTxnArgs>(&reencoded, server_config())
        .await
        .expect("decode re-encoded commit_txn");
    assert_eq!(round_tripped.request, request);
    assert_eq!(
        round_tripped
            .request
            .repl_last_id_info
            .unwrap()
            .unknown_fields()
            .get(6)
            .unwrap()
            .bytes(),
        &7_i64.to_be_bytes()
    );
    assert_eq!(
        round_tripped
            .request
            .key_value
            .unwrap()
            .unknown_fields()
            .get(4)
            .unwrap()
            .bytes(),
        &8_i64.to_be_bytes()
    );
}

#[tokio::test]
async fn abort_txn_request_round_trip_preserves_hive4_fields() {
    let request = AbortTxnRequest::builder(44)
        .repl_policy("repl")
        .txn_type(TxnType::Unknown(77))
        .error_code(3)
        .build();

    let args = AbortTxnArgs {
        request: request.clone(),
        unknown_fields: Default::default(),
    };
    let encoded = encode_message(server_config(), "abort_txn", MessageType::Call, 3, &args)
        .expect("encode abort_txn");
    let (header, decoded) = read_request_payload::<AbortTxnArgs>(&encoded, server_config())
        .await
        .expect("decode abort_txn");

    assert_eq!(header.method, "abort_txn");
    assert_eq!(decoded.request, request);

    let reencoded = encode_message(server_config(), "abort_txn", MessageType::Call, 4, &decoded)
        .expect("re-encode abort_txn");
    let (_, round_tripped) = read_request_payload::<AbortTxnArgs>(&reencoded, server_config())
        .await
        .expect("decode re-encoded abort_txn");
    assert_eq!(round_tripped.request.txn_type, Some(TxnType::Unknown(77)));
}

#[tokio::test]
async fn show_locks_models_preserve_optional_presence_and_unknown_values() {
    assert!(
        encoded_show_locks(&ShowLocksRequest::builder().build()).len()
            < encoded_show_locks(
                &ShowLocksRequest::builder()
                    .db_name("db")
                    .is_extended(false)
                    .build()
            )
            .len(),
        "an explicitly set optional field must add bytes to the payload"
    );

    let mut element = ShowLocksResponseElement {
        lock_id: 11,
        db_name: "db".to_owned(),
        table_name: Some("table".to_owned()),
        partition_name: Some("day=1".to_owned()),
        state: LockState::Unknown(99),
        lock_type: LockType::Unknown(98),
        transaction_id: Some(31),
        last_heartbeat: 1234,
        acquired_at: Some(1200),
        user: "alice".to_owned(),
        hostname: "host".to_owned(),
        heartbeat_count: Some(4),
        agent_info: Some("agent".to_owned()),
        blocked_by_ext_id: Some(9),
        blocked_by_int_id: Some(10),
        lock_id_internal: Some(12),
        ..ShowLocksResponseElement::default()
    };
    element
        .unknown_fields
        .insert(17, WireType::I64, 55_i64.to_be_bytes().to_vec())
        .expect("lock element unknown field");

    let response = ShowLocksResponse {
        locks: vec![element.clone()],
        ..ShowLocksResponse::default()
    };
    let result = ShowLocksResult::success(response.clone());
    let encoded = encode_message(
        server_config(),
        "show_locks",
        MessageType::Reply,
        5,
        &result,
    )
    .expect("encode show_locks reply");
    let reply =
        read_response_payload::<ShowLocksResult>(&encoded, server_config(), "show_locks", 5)
            .await
            .expect("decode show_locks reply");

    let Reply::Success(decoded) = reply;
    assert_eq!(decoded, response);
    assert_eq!(
        decoded.locks[0].unknown_fields().get(17).unwrap().bytes(),
        &55_i64.to_be_bytes()
    );

    let reencoded = encode_message(
        server_config(),
        "show_locks",
        MessageType::Reply,
        6,
        &ShowLocksResult::success(decoded),
    )
    .expect("re-encode show_locks reply");
    let reply =
        read_response_payload::<ShowLocksResult>(&reencoded, server_config(), "show_locks", 6)
            .await
            .expect("decode re-encoded show_locks reply");
    let Reply::Success(decoded) = reply;
    assert_eq!(decoded.locks[0].state, LockState::Unknown(99));
    assert_eq!(decoded.locks[0].lock_type, LockType::Unknown(98));
    assert_eq!(
        decoded.locks[0].unknown_fields().get(17).unwrap().bytes(),
        &55_i64.to_be_bytes()
    );
}

fn encoded_show_locks(request: &ShowLocksRequest) -> Vec<u8> {
    let args = ShowLocksArgs {
        request: request.clone(),
        unknown_fields: Default::default(),
    };
    encode_message(server_config(), "show_locks", MessageType::Call, 1, &args).expect("encode")
}

// ---------------------------------------------------------------------------
// In-process transaction manager
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TxnState {
    Open,
    Committed,
    Aborted,
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Drop,
    Hang,
    UnknownVoidResult,
}

struct TxnServer {
    addr: SocketAddr,
    state: Arc<Mutex<ServerState>>,
    supervisor: Option<JoinHandle<()>>,
}

struct ServerState {
    txns: BTreeMap<i64, TxnState>,
    next_txn_id: i64,
    open_calls: usize,
    commit_calls: usize,
    abort_calls: usize,
    show_locks_calls: usize,
    fail_next: Option<(String, Failure)>,
    locks: Vec<ShowLocksResponseElement>,
}

impl TxnServer {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind transaction test server");
        let addr = listener
            .local_addr()
            .expect("transaction test server address");
        let state = Arc::new(Mutex::new(ServerState {
            txns: BTreeMap::new(),
            next_txn_id: 1,
            open_calls: 0,
            commit_calls: 0,
            abort_calls: 0,
            show_locks_calls: 0,
            fail_next: None,
            locks: Vec::new(),
        }));
        let state_clone = state.clone();
        let supervisor = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                let state = state_clone.clone();
                                tasks.spawn(handle_connection(stream, state));
                            }
                            Err(_) => break,
                        }
                    }
                    Some(_) = tasks.join_next() => {}
                }
            }
        });

        Self {
            addr,
            state,
            supervisor: Some(supervisor),
        }
    }

    fn uri(&self) -> String {
        format!("thrift://127.0.0.1:{}", self.addr.port())
    }

    fn client(&self) -> Client {
        Client::builder()
            .uri(self.uri())
            .transport(
                TransportConfig::builder()
                    .framing(Framing::Framed)
                    .build()
                    .expect("framed test transport"),
            )
            .build()
            .expect("transaction test client")
    }

    fn open_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .open_calls
    }

    fn commit_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .commit_calls
    }

    fn abort_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .abort_calls
    }

    fn show_locks_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .show_locks_calls
    }

    fn txn_state(&self, txn_id: i64) -> Option<TxnState> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .txns
            .get(&txn_id)
            .copied()
    }

    fn txn_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .txns
            .len()
    }

    fn set_txn_state(&self, txn_id: i64, state: TxnState) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .txns
            .insert(txn_id, state);
    }

    fn add_lock(&self, element: ShowLocksResponseElement) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .locks
            .push(element);
    }

    fn fail_next(&self, method: &str, failure: Failure) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .fail_next = Some((method.to_owned(), failure));
    }
}

impl Drop for TxnServer {
    fn drop(&mut self) {
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.abort();
        }
    }
}

async fn handle_connection(mut stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    loop {
        let Some(payload) = read_frame(&mut stream).await else {
            return;
        };
        let Some(method) = peek_method(&payload) else {
            return;
        };

        let result = match method {
            "open_txns" => handle_open_txns(&mut stream, &state, &payload).await,
            "commit_txn" => handle_commit_txn(&mut stream, &state, &payload).await,
            "abort_txn" => handle_abort_txn(&mut stream, &state, &payload).await,
            "show_locks" => handle_show_locks(&mut stream, &state, &payload).await,
            _ => None,
        };
        if result.is_none() {
            return;
        }
    }
}

async fn read_frame(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut header = [0_u8; 4];
    match stream.read_exact(&mut header).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return None,
        Err(_) => return None,
    }
    let len = i32::from_be_bytes(header);
    if len <= 0 {
        return None;
    }
    let mut payload = vec![0_u8; len as usize];
    stream.read_exact(&mut payload).await.ok()?;
    Some(payload)
}

/// Reads the method name from a framed request without decoding its arguments.
fn peek_method(payload: &[u8]) -> Option<&str> {
    let first = u32::from_be_bytes(payload.get(0..4)?.try_into().ok()?);
    if first & 0x8000_0000 == 0 || first & 0xffff_0000 != 0x8001_0000 {
        return None;
    }
    let method_len = i32::from_be_bytes(payload.get(4..8)?.try_into().ok()?);
    if method_len < 0 {
        return None;
    }
    let method_len = method_len as usize;
    let method = payload.get(8..8 + method_len)?;
    std::str::from_utf8(method).ok()
}

async fn handle_open_txns(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    payload: &[u8],
) -> Option<()> {
    let (header, args) = read_request_payload::<OpenTxnsArgs>(payload, server_config())
        .await
        .ok()?;
    let request = args.request;
    let response = {
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        state.open_calls += 1;
        let mut txn_ids = Vec::with_capacity(request.num_txns.max(0) as usize);
        for _ in 0..request.num_txns {
            let txn_id = state.next_txn_id;
            state.next_txn_id += 1;
            state.txns.insert(txn_id, TxnState::Open);
            txn_ids.push(txn_id);
        }
        OpenTxnsResponse {
            txn_ids,
            ..OpenTxnsResponse::default()
        }
    };

    match apply_failure(state, "open_txns").await {
        None => {}
        Some(Failure::Drop | Failure::UnknownVoidResult) => return None,
        Some(Failure::Hang) => std::future::pending::<()>().await,
    }
    send_result(
        stream,
        &header.method,
        header.seqid,
        &OpenTxnsResult::success(response),
    )
    .await
    .ok()?;
    Some(())
}

async fn handle_commit_txn(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    payload: &[u8],
) -> Option<()> {
    let (header, args) = read_request_payload::<CommitTxnArgs>(payload, server_config())
        .await
        .ok()?;
    let txn_id = args.request.transaction_id;
    let outcome = {
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        state.commit_calls += 1;
        match state.txns.get(&txn_id).copied() {
            Some(TxnState::Open | TxnState::Committed) => {
                state.txns.insert(txn_id, TxnState::Committed);
                Ok(())
            }
            Some(TxnState::Aborted) => {
                Err(CommitTxnError::TxnAborted(super::TxnAbortedException {
                    message: Some(format!("transaction {txn_id} already aborted")),
                    unknown_fields: Default::default(),
                }))
            }
            None => Err(CommitTxnError::NoSuchTxn(super::NoSuchTxnException {
                message: Some(format!("no such transaction {txn_id}")),
                unknown_fields: Default::default(),
            })),
        }
    };

    match apply_failure(state, "commit_txn").await {
        None => {}
        Some(Failure::Drop) => return None,
        Some(Failure::Hang) => std::future::pending::<()>().await,
        Some(Failure::UnknownVoidResult) => {
            send_unknown_void_result(stream, &header.method, header.seqid)
                .await
                .ok()?;
            return Some(());
        }
    }
    match outcome {
        Ok(()) => {
            send_result(
                stream,
                &header.method,
                header.seqid,
                &CommitTxnResult::empty(),
            )
            .await
            .ok()?;
        }
        Err(error) => {
            send_result(
                stream,
                &header.method,
                header.seqid,
                &CommitTxnResult::declared(error),
            )
            .await
            .ok()?;
        }
    }
    Some(())
}

async fn handle_abort_txn(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    payload: &[u8],
) -> Option<()> {
    let (header, args) = read_request_payload::<AbortTxnArgs>(payload, server_config())
        .await
        .ok()?;
    let txn_id = args.request.transaction_id;
    let outcome = {
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        state.abort_calls += 1;
        match state.txns.get(&txn_id).copied() {
            Some(TxnState::Open | TxnState::Aborted) => {
                state.txns.insert(txn_id, TxnState::Aborted);
                Ok(())
            }
            Some(TxnState::Committed) | None => {
                Err(AbortTxnError::NoSuchTxn(super::NoSuchTxnException {
                    message: Some(format!("transaction {txn_id} is not open")),
                    unknown_fields: Default::default(),
                }))
            }
        }
    };

    match apply_failure(state, "abort_txn").await {
        None => {}
        Some(Failure::Drop | Failure::UnknownVoidResult) => return None,
        Some(Failure::Hang) => std::future::pending::<()>().await,
    }
    match outcome {
        Ok(()) => {
            send_result(
                stream,
                &header.method,
                header.seqid,
                &AbortTxnResult::empty(),
            )
            .await
            .ok()?;
        }
        Err(error) => {
            send_result(
                stream,
                &header.method,
                header.seqid,
                &AbortTxnResult::declared(error),
            )
            .await
            .ok()?;
        }
    }
    Some(())
}

async fn handle_show_locks(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    payload: &[u8],
) -> Option<()> {
    let (header, args) = read_request_payload::<ShowLocksArgs>(payload, server_config())
        .await
        .ok()?;
    let request = args.request;
    let response = {
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        state.show_locks_calls += 1;
        let locks = state
            .locks
            .iter()
            .filter(|lock| {
                request
                    .db_name
                    .as_deref()
                    .is_none_or(|db_name| lock.db_name == db_name)
                    && request
                        .table_name
                        .as_deref()
                        .is_none_or(|table_name| lock.table_name.as_deref() == Some(table_name))
                    && request
                        .partition_name
                        .as_deref()
                        .is_none_or(|partition_name| {
                            lock.partition_name.as_deref() == Some(partition_name)
                        })
                    && request
                        .transaction_id
                        .is_none_or(|transaction_id| lock.transaction_id == Some(transaction_id))
            })
            .cloned()
            .collect();
        ShowLocksResponse {
            locks,
            ..ShowLocksResponse::default()
        }
    };

    match apply_failure(state, "show_locks").await {
        None => {}
        Some(Failure::Drop | Failure::UnknownVoidResult) => return None,
        Some(Failure::Hang) => std::future::pending::<()>().await,
    }
    send_result(
        stream,
        &header.method,
        header.seqid,
        &ShowLocksResult::success(response),
    )
    .await
    .ok()?;
    Some(())
}

/// Consumes a configured one-shot failure.
async fn apply_failure(state: &Arc<Mutex<ServerState>>, method: &str) -> Option<Failure> {
    let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
    match state.fail_next.as_ref() {
        Some((failed_method, _)) if failed_method == method => {
            state.fail_next.take().map(|(_, failure)| failure)
        }
        _ => None,
    }
}

/// Sends a void REPLY whose only field is an unknown exception-shaped field.
async fn send_unknown_void_result(
    stream: &mut TcpStream,
    method: &str,
    seqid: i32,
) -> io::Result<()> {
    let mut payload = Vec::new();
    push_i32(&mut payload, (0x8001_0000_u32 | 2) as i32); // VERSION_1 | REPLY
    push_string(&mut payload, method);
    push_i32(&mut payload, seqid);
    payload.push(12); // unknown result field type: STRUCT
    payload.extend_from_slice(&3_i16.to_be_bytes()); // undeclared exception field id
    payload.push(0); // unknown exception struct STOP
    payload.push(0); // result struct STOP
    let len = i32::try_from(payload.len()).map_err(|_| io::Error::other("reply too large"))?;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await
}

async fn send_result<R>(
    stream: &mut TcpStream,
    method: &str,
    seqid: i32,
    result: &R,
) -> io::Result<()>
where
    R: ThriftValue,
{
    let payload = encode_message(server_config(), method, MessageType::Reply, seqid, result)
        .map_err(io::Error::other)?;
    let len = i32::try_from(payload.len()).map_err(|_| io::Error::other("reply too large"))?;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await
}

// ---------------------------------------------------------------------------
// Client behavior tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn open_txns_returns_every_allocated_id() {
    let server = TxnServer::start().await;
    let client = server.client();

    let response = client
        .open_txns(
            &OpenTxnRequest::builder(3, "alice", "host")
                .agent_info("test")
                .build(),
        )
        .await
        .expect("open transactions");

    assert_eq!(response.txn_ids, vec![1, 2, 3]);
    assert_eq!(server.txn_count(), 3);
    assert_eq!(server.txn_state(1), Some(TxnState::Open));
    assert_eq!(server.open_calls(), 1);
}

#[tokio::test]
async fn commit_and_abort_follow_hive_state_semantics() {
    let server = TxnServer::start().await;
    let client = server.client();

    let opened = client
        .open_txns(&OpenTxnRequest::builder(2, "alice", "host").build())
        .await
        .expect("open transactions");
    let (committed_id, aborted_id) = (opened.txn_ids[0], opened.txn_ids[1]);

    client
        .commit_txn(&CommitTxnRequest::new(committed_id))
        .await
        .expect("commit transaction");
    assert_eq!(server.txn_state(committed_id), Some(TxnState::Committed));
    client
        .commit_txn(&CommitTxnRequest::new(committed_id))
        .await
        .expect("repeating a commit is idempotent");

    client
        .abort_txn(&AbortTxnRequest::new(aborted_id))
        .await
        .expect("abort transaction");
    assert_eq!(server.txn_state(aborted_id), Some(TxnState::Aborted));
    client
        .abort_txn(&AbortTxnRequest::new(aborted_id))
        .await
        .expect("repeating an abort is idempotent");

    let error = client
        .commit_txn(&CommitTxnRequest::new(aborted_id))
        .await
        .expect_err("an aborted transaction cannot be committed");
    assert!(matches!(
        error.server_error(),
        Some(ServerError::TxnAbortedException { .. })
    ));

    let error = client
        .abort_txn(&AbortTxnRequest::new(committed_id))
        .await
        .expect_err("a committed transaction cannot be aborted");
    assert!(matches!(
        error.server_error(),
        Some(ServerError::NoSuchTxnException { .. })
    ));

    let error = client
        .commit_txn(&CommitTxnRequest::new(404))
        .await
        .expect_err("a missing transaction cannot be committed");
    assert!(matches!(
        error.server_error(),
        Some(ServerError::NoSuchTxnException { .. })
    ));

    assert_eq!(server.commit_calls(), 4);
    assert_eq!(server.abort_calls(), 3);
}

#[tokio::test]
async fn show_locks_filters_and_returns_extended_elements() {
    let server = TxnServer::start().await;
    let client = server.client();
    let element = ShowLocksResponseElement {
        lock_id: 7,
        db_name: "db".to_owned(),
        table_name: Some("table".to_owned()),
        state: LockState::ACQUIRED,
        lock_type: LockType::EXCLUSIVE,
        transaction_id: Some(31),
        last_heartbeat: 1234,
        user: "alice".to_owned(),
        hostname: "host".to_owned(),
        agent_info: Some("agent".to_owned()),
        ..ShowLocksResponseElement::default()
    };
    server.add_lock(element.clone());

    let response = client
        .show_locks(&ShowLocksRequest::builder().db_name("db").build())
        .await
        .expect("show locks");
    assert_eq!(
        response,
        ShowLocksResponse {
            locks: vec![element],
            ..ShowLocksResponse::default()
        }
    );
    assert_eq!(
        client
            .show_locks(&ShowLocksRequest::builder().db_name("other").build())
            .await
            .expect("show locks")
            .locks,
        Vec::new()
    );
    assert_eq!(server.show_locks_calls(), 2);
}

#[tokio::test]
async fn omitted_exception_messages_still_map_to_typed_server_errors() {
    // These replies are built byte by byte, not with the generated exception
    // codec. Each declares the exception but omits its Thrift-default
    // `message` field, which must still become a typed ServerError.
    let payload = raw_declared_reply("commit_txn", 1, 1);
    let reply =
        read_response_payload::<CommitTxnResult>(&payload, server_config(), "commit_txn", 1)
            .await
            .expect("decode declared commit_txn reply");
    let Reply::Declared(error) = reply else {
        panic!("expected a declared commit_txn exception");
    };
    assert!(
        matches!(
            super::map_commit_txn_error(error).server_error(),
            Some(ServerError::NoSuchTxnException { message }) if message.is_empty()
        ),
        "NoSuchTxnException without a message must stay typed"
    );

    let payload = raw_declared_reply("commit_txn", 2, 2);
    let reply =
        read_response_payload::<CommitTxnResult>(&payload, server_config(), "commit_txn", 2)
            .await
            .expect("decode declared commit_txn reply");
    let Reply::Declared(error) = reply else {
        panic!("expected a declared commit_txn exception");
    };
    assert!(
        matches!(
            super::map_commit_txn_error(error).server_error(),
            Some(ServerError::TxnAbortedException { message }) if message.is_empty()
        ),
        "TxnAbortedException without a message must stay typed"
    );

    let payload = raw_declared_reply("abort_txn", 3, 1);
    let reply = read_response_payload::<AbortTxnResult>(&payload, server_config(), "abort_txn", 3)
        .await
        .expect("decode declared abort_txn reply");
    let Reply::Declared(error) = reply else {
        panic!("expected a declared abort_txn exception");
    };
    assert!(
        matches!(
            super::map_abort_txn_error(error).server_error(),
            Some(ServerError::NoSuchTxnException { message }) if message.is_empty()
        ),
        "NoSuchTxnException without a message must stay typed"
    );
}

/// Builds one unframed Thrift REPLY payload for a declared exception whose
/// exception struct is empty.
fn raw_declared_reply(method: &str, seqid: i32, result_field_id: i16) -> Vec<u8> {
    let mut payload = Vec::new();
    push_i32(&mut payload, (0x8001_0000_u32 | 2) as i32); // VERSION_1 | REPLY
    push_string(&mut payload, method);
    push_i32(&mut payload, seqid);
    payload.push(12); // result field type: STRUCT
    payload.extend_from_slice(&result_field_id.to_be_bytes());
    payload.push(0); // exception struct STOP: message is absent
    payload.push(0); // result struct STOP
    payload
}

fn push_i32(payload: &mut Vec<u8>, value: i32) {
    payload.extend_from_slice(&value.to_be_bytes());
}

fn push_string(payload: &mut Vec<u8>, value: &str) {
    push_i32(
        payload,
        i32::try_from(value.len()).expect("test string length"),
    );
    payload.extend_from_slice(value.as_bytes());
}

#[tokio::test]
async fn open_txns_after_send_is_uncertain_and_not_retried() {
    let first = TxnServer::start().await;
    let second = TxnServer::start().await;
    first.fail_next("open_txns", Failure::Drop);
    let client = client_with_two(&first, &second);

    let error = client
        .open_txns(&OpenTxnRequest::builder(1, "alice", "host").build())
        .await
        .expect_err("lost reply");

    assert!(
        error.is_uncertain(),
        "expected UncertainOutcome, got {error}"
    );
    assert_eq!(first.open_calls(), 1);
    assert_eq!(
        second.open_calls(),
        0,
        "a mutating open_txns RPC must not fail over after the request may have been sent"
    );
    assert_eq!(
        first.txn_count(),
        1,
        "the server did open the transaction before the reply was lost"
    );
}

#[tokio::test]
async fn commit_txn_after_send_is_uncertain_and_not_retried() {
    let first = TxnServer::start().await;
    let second = TxnServer::start().await;
    first.set_txn_state(31, TxnState::Open);
    first.fail_next("commit_txn", Failure::Drop);
    let client = client_with_two(&first, &second);

    let error = client
        .commit_txn(&CommitTxnRequest::new(31))
        .await
        .expect_err("lost reply");

    assert!(
        error.is_uncertain(),
        "expected UncertainOutcome, got {error}"
    );
    assert_eq!(first.commit_calls(), 1);
    assert_eq!(
        second.commit_calls(),
        0,
        "a mutating commit_txn RPC must not fail over after the request may have been sent"
    );
    assert_eq!(
        first.txn_state(31),
        Some(TxnState::Committed),
        "the server did commit the transaction before the reply was lost"
    );
}

#[tokio::test]
async fn commit_txn_with_unknown_only_void_reply_is_uncertain() {
    let server = TxnServer::start().await;
    server.set_txn_state(51, TxnState::Open);
    server.fail_next("commit_txn", Failure::UnknownVoidResult);
    let client = server.client();

    let error = client
        .commit_txn(&CommitTxnRequest::new(51))
        .await
        .expect_err("an unknown-only void result is not a success");

    assert!(
        error.is_uncertain(),
        "expected UncertainOutcome, got {error}"
    );
    assert_eq!(
        server.txn_state(51),
        Some(TxnState::Committed),
        "the server did commit the transaction before the malformed reply"
    );
}

#[tokio::test]
async fn abort_txn_after_send_is_uncertain_and_not_retried() {
    let first = TxnServer::start().await;
    let second = TxnServer::start().await;
    first.set_txn_state(41, TxnState::Open);
    first.fail_next("abort_txn", Failure::Drop);
    let client = client_with_two(&first, &second);

    let error = client
        .abort_txn(&AbortTxnRequest::new(41))
        .await
        .expect_err("lost reply");

    assert!(
        error.is_uncertain(),
        "expected UncertainOutcome, got {error}"
    );
    assert_eq!(first.abort_calls(), 1);
    assert_eq!(
        second.abort_calls(),
        0,
        "a mutating abort_txn RPC must not fail over after the request may have been sent"
    );
    assert_eq!(
        first.txn_state(41),
        Some(TxnState::Aborted),
        "the server did abort the transaction before the reply was lost"
    );
}

#[tokio::test]
async fn open_txns_timeout_after_send_is_uncertain_and_not_retried() {
    let first = TxnServer::start().await;
    let second = TxnServer::start().await;
    first.fail_next("open_txns", Failure::Hang);
    let client = Client::builder()
        .uri(first.uri())
        .uri(second.uri())
        .transport(
            TransportConfig::builder()
                .framing(Framing::Framed)
                .build()
                .unwrap(),
        )
        .attempt_timeout(Duration::from_millis(200))
        .request_timeout(Duration::from_secs(1))
        .build()
        .expect("client");

    let error = client
        .open_txns(&OpenTxnRequest::builder(1, "alice", "host").build())
        .await
        .expect_err("attempt timeout");

    assert!(
        error.is_uncertain(),
        "a post-send timeout must be uncertain, got {error}"
    );
    assert_eq!(first.open_calls(), 1);
    assert_eq!(
        second.open_calls(),
        0,
        "a timed-out open_txns must not fail over after the request may have been sent"
    );
    assert_eq!(first.txn_count(), 1);
}

#[tokio::test]
async fn show_locks_is_read_only_and_fails_over_after_send() {
    let first = TxnServer::start().await;
    let second = TxnServer::start().await;
    first.fail_next("show_locks", Failure::Drop);
    let client = client_with_two(&first, &second);

    let response = client
        .show_locks(&ShowLocksRequest::builder().build())
        .await
        .expect("read-only show_locks must fail over");

    assert!(response.locks.is_empty());
    assert_eq!(first.show_locks_calls(), 1);
    assert_eq!(
        second.show_locks_calls(),
        1,
        "a read-only show_locks RPC may fail over after the first connection fails"
    );
}

fn client_with_two(first: &TxnServer, second: &TxnServer) -> Client {
    Client::builder()
        .uri(first.uri())
        .uri(second.uri())
        .transport(
            TransportConfig::builder()
                .framing(Framing::Framed)
                .build()
                .expect("framed test transport"),
        )
        .build()
        .expect("two-endpoint transaction test client")
}

#[cfg(feature = "serde")]
mod serde_representation {
    use std::fmt;

    use serde::Serialize;
    use serde::de::DeserializeOwned;

    use super::*;

    fn assert_json_round_trip<T>(value: &T)
    where
        T: Serialize + DeserializeOwned + PartialEq + fmt::Debug,
    {
        let json = serde_json::to_string(value).expect("serialize transaction model to JSON");
        assert!(
            !json.contains("unknown_fields"),
            "the serde representation must not expose retained wire bytes: {json}"
        );
        let decoded: T = serde_json::from_str(&json).expect("deserialize transaction model");
        assert_eq!(&decoded, value);
    }

    fn open_txn_request() -> OpenTxnRequest {
        OpenTxnRequest::builder(2, "alice", "host.example")
            .agent_info("serde-round-trip")
            .repl_policy("repl")
            .repl_src_txn_ids([11, 12])
            .txn_type(TxnType::READ_ONLY)
            .build()
    }

    fn commit_txn_request() -> CommitTxnRequest {
        let write_event = WriteEventInfo::builder(5, "db", "table", "file:/tmp/a,file:/tmp/b")
            .partition("day=2026-12-03")
            .table_obj("table-object")
            .partition_obj("partition-object")
            .build();
        let repl_last_id = ReplLastIdInfo::builder("db", 17)
            .table("table")
            .catalog("hive")
            .partition_list(["day=2026-12-03", "day=2026-12-04"])
            .build();
        let key_value = CommitTxnKeyValue::builder(9, "key", "value").build();

        CommitTxnRequest::builder(31)
            .repl_policy("repl")
            .write_event_infos([write_event])
            .repl_last_id_info(repl_last_id)
            .key_value(key_value)
            .excl_write_enabled(false)
            .txn_type(TxnType::SOFT_DELETE)
            .build()
    }

    fn show_locks_response() -> ShowLocksResponse {
        let element = ShowLocksResponseElement {
            lock_id: 11,
            db_name: "db".to_owned(),
            table_name: Some("table".to_owned()),
            partition_name: Some("day=1".to_owned()),
            state: LockState::Unknown(99),
            lock_type: LockType::Unknown(98),
            transaction_id: Some(31),
            last_heartbeat: 1234,
            acquired_at: Some(1200),
            user: "alice".to_owned(),
            hostname: "host".to_owned(),
            heartbeat_count: Some(4),
            agent_info: Some("agent".to_owned()),
            blocked_by_ext_id: Some(9),
            blocked_by_int_id: Some(10),
            lock_id_internal: Some(12),
            ..ShowLocksResponseElement::default()
        };
        ShowLocksResponse {
            locks: vec![element],
            ..ShowLocksResponse::default()
        }
    }

    #[test]
    fn transaction_models_round_trip_through_json() {
        assert_json_round_trip(&open_txn_request());
        assert_json_round_trip(&OpenTxnsResponse {
            txn_ids: vec![11, 12],
            ..OpenTxnsResponse::default()
        });
        assert_json_round_trip(&commit_txn_request());
        assert_json_round_trip(
            &AbortTxnRequest::builder(44)
                .repl_policy("repl")
                .txn_type(TxnType::Unknown(77))
                .error_code(3)
                .build(),
        );
        assert_json_round_trip(
            &ShowLocksRequest::builder()
                .db_name("db")
                .table_name("table")
                .partition_name("day=1")
                .is_extended(true)
                .transaction_id(31)
                .build(),
        );
        assert_json_round_trip(&show_locks_response());
    }

    #[test]
    fn unknown_wire_fields_are_not_part_of_the_serde_representation() {
        let mut request = commit_txn_request();
        request.write_event_infos.as_mut().unwrap()[0]
            .unknown_fields
            .insert(8, WireType::I64, 42_i64.to_be_bytes().to_vec())
            .expect("retain unknown write-event field");
        request
            .unknown_fields
            .insert(8, WireType::I64, 43_i64.to_be_bytes().to_vec())
            .expect("retain unknown commit field");

        let json = serde_json::to_string(&request).expect("serialize commit request");
        assert!(!json.contains("unknown_fields"));
        let decoded: CommitTxnRequest =
            serde_json::from_str(&json).expect("deserialize commit request");
        let mut expected = request.clone();
        expected.unknown_fields = Default::default();
        for info in expected.write_event_infos.iter_mut().flatten() {
            info.unknown_fields = Default::default();
        }
        assert_eq!(decoded, expected);
        assert!(decoded.unknown_fields().is_empty());
        assert!(
            decoded.write_event_infos.as_ref().unwrap()[0]
                .unknown_fields()
                .is_empty()
        );
    }

    #[test]
    fn required_thrift_fields_default_through_serde() {
        let request: OpenTxnRequest =
            serde_json::from_str("{}").expect("serde defaults required fields");
        assert_eq!(request, OpenTxnRequest::default());
    }
}
