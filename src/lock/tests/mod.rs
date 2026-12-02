//! Lock model and client tests.
//!
//! The behavior tests use a small in-process lock manager that follows the
//! Hive lock semantics this client depends on: conflicting requests wait,
//! `check_lock` advances a waiting lock, heartbeats renew it, and `unlock`
//! removes it. The real-server behavior test lives under `tests/behavior/`
//! and is driven by the shared Hive 3/4 harness.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

use crate::client::Client;
use crate::error::{ConfigError, Error, ServerError};
use crate::lock::{
    CheckLockError, CheckLockRequest, LockComponent, LockLevel, LockResponse, LockState, LockType,
    UnlockRequest,
};
use crate::transport::{Framing, TransportConfig};
use crate::wire::{
    MessageType, Reply, ThriftValue, WireConfig, WireType, encode_message, read_request_payload,
    read_response_payload,
};

use super::{
    CheckLockArgs, HeartbeatArgs, HeartbeatError, HeartbeatRequest, HeartbeatResult, LockArgs,
    LockRequest, LockResult, UnlockArgs, UnlockError, UnlockResult,
};

fn server_config() -> WireConfig {
    WireConfig::default()
}

// ---------------------------------------------------------------------------
// Wire model tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lock_request_round_trip_preserves_every_field() {
    let request = LockRequest::builder(
        [
            LockComponent::builder(LockType::EXCL_WRITE, LockLevel::PARTITION, "db")
                .table_name("table")
                .partition_name("day=2026-12-02")
                .operation_type(super::DataOperationType::INSERT)
                .is_transactional(true)
                .is_dynamic_partition_write(true)
                .build(),
        ],
        "alice",
        "host.example",
    )
    .transaction_id(42)
    .agent_info("hive-metastore-test")
    .zero_wait_read_enabled(true)
    .exclusive_ctas(false)
    .lockless_reads_enabled(true)
    .build();

    let args = LockArgs {
        request: request.clone(),
        unknown_fields: Default::default(),
    };
    let encoded = encode_message(server_config(), "lock", MessageType::Call, 7, &args).unwrap();
    let (header, decoded) = read_request_payload::<LockArgs>(&encoded, server_config())
        .await
        .unwrap();

    assert_eq!(header.method, "lock");
    assert_eq!(header.seqid, 7);
    assert_eq!(decoded.request, request);
}

#[tokio::test]
async fn zero_wait_not_acquired_response_round_trips() {
    let response = LockResponse {
        lock_id: 9,
        state: LockState::NOT_ACQUIRED,
        error_message: Some("blocked by lock 3".to_owned()),
        unknown_fields: Default::default(),
    };
    let encoded = encode_message(
        server_config(),
        "lock",
        MessageType::Reply,
        4,
        &LockResult::success(response.clone()),
    )
    .unwrap();
    let reply = read_response_payload::<LockResult>(&encoded, server_config(), "lock", 4)
        .await
        .unwrap();
    let Reply::Success(decoded) = reply else {
        panic!("expected a successful lock reply");
    };
    assert_eq!(decoded, response);
}

#[tokio::test]
async fn unset_hive4_lock_request_fields_are_not_encoded() {
    let base = LockRequest::builder(
        [LockComponent::builder(LockType::EXCLUSIVE, LockLevel::DB, "db").build()],
        "alice",
        "host",
    )
    .build();
    let without = encoded_request(&base);
    let mut with_explicit_false = base.clone();
    with_explicit_false.zero_wait_read_enabled = Some(false);
    let with = encoded_request(&with_explicit_false);

    assert!(
        with.len() > without.len(),
        "an explicitly set Hive 4 flag must add bytes, while an unset one must stay absent"
    );
}

fn encoded_request(request: &LockRequest) -> Vec<u8> {
    let args = LockArgs {
        request: request.clone(),
        unknown_fields: Default::default(),
    };
    encode_message(server_config(), "lock", MessageType::Call, 1, &args).unwrap()
}

#[tokio::test]
async fn lock_response_preserves_optional_presence_and_unknown_fields() {
    assert!(
        encoded_response(&LockResponse {
            error_message: None,
            ..LockResponse::default()
        })
        .len()
            < encoded_response(&LockResponse {
                error_message: Some("conflict".to_owned()),
                ..LockResponse::default()
            })
            .len(),
        "an explicitly set optional field must add bytes to the payload"
    );

    let mut response = LockResponse {
        lock_id: 11,
        state: LockState::Unknown(99),
        error_message: Some("newer server state".to_owned()),
        unknown_fields: Default::default(),
    };
    response
        .unknown_fields
        .insert(4, WireType::I64, 1234_i64.to_be_bytes().to_vec())
        .unwrap();

    let result = LockResult::success(response.clone());
    let encoded = encode_message(server_config(), "lock", MessageType::Reply, 9, &result).unwrap();
    let reply = read_response_payload::<LockResult>(&encoded, server_config(), "lock", 9)
        .await
        .unwrap();

    let Reply::Success(decoded) = reply else {
        panic!("expected a successful lock reply");
    };
    assert_eq!(decoded, response);
    assert_eq!(
        decoded.unknown_fields().get(4).unwrap().bytes(),
        &1234_i64.to_be_bytes()
    );

    // Re-encoding the decoded response must keep the unknown field, including
    // a newer enum value, intact.
    let reencoded = encode_message(
        server_config(),
        "lock",
        MessageType::Reply,
        10,
        &LockResult::success(decoded),
    )
    .unwrap();
    let reply = read_response_payload::<LockResult>(&reencoded, server_config(), "lock", 10)
        .await
        .unwrap();
    let Reply::Success(decoded) = reply else {
        panic!("expected a successful lock reply");
    };
    assert_eq!(decoded.state, LockState::Unknown(99));
    assert_eq!(
        decoded.unknown_fields().get(4).unwrap().bytes(),
        &1234_i64.to_be_bytes()
    );
}

#[tokio::test]
async fn declared_lock_exceptions_decode_as_typed_replies() {
    let reply =
        super::CheckLockResult::declared(CheckLockError::NoSuchLock(super::NoSuchLockException {
            message: Some("lock 7 expired".to_owned()),
            unknown_fields: Default::default(),
        }));
    let encoded =
        encode_message(server_config(), "check_lock", MessageType::Reply, 3, &reply).unwrap();
    let decoded =
        read_response_payload::<super::CheckLockResult>(&encoded, server_config(), "check_lock", 3)
            .await
            .unwrap();
    match decoded {
        Reply::Declared(CheckLockError::NoSuchLock(error)) => {
            assert_eq!(error.message.as_deref(), Some("lock 7 expired"));
        }
        _ => panic!("expected the declared NoSuchLockException"),
    }
}

fn encoded_response(response: &LockResponse) -> Vec<u8> {
    encode_message(
        server_config(),
        "lock",
        MessageType::Reply,
        1,
        &LockResult::success(response.clone()),
    )
    .unwrap()
}

#[tokio::test]
async fn omitted_exception_messages_still_map_to_typed_server_errors() {
    // These replies are built byte by byte, not with the generated exception
    // codec. Each declares the exception but omits its Thrift-default
    // `message` field, which must still become a typed ServerError.
    let payload = raw_declared_reply("lock", 1, 1);
    let reply = read_response_payload::<super::LockResult>(&payload, server_config(), "lock", 1)
        .await
        .unwrap();
    let Reply::Declared(error) = reply else {
        panic!("expected a declared lock exception");
    };
    assert!(
        matches!(
            super::map_lock_error(error),
            Error::Server(ServerError::NoSuchTxnException { message }) if message.is_empty()
        ),
        "NoSuchTxnException without a message must stay typed"
    );

    let payload = raw_declared_reply("check_lock", 2, 2);
    let reply =
        read_response_payload::<super::CheckLockResult>(&payload, server_config(), "check_lock", 2)
            .await
            .unwrap();
    let Reply::Declared(error) = reply else {
        panic!("expected a declared check_lock exception");
    };
    assert!(
        matches!(
            super::map_check_lock_error(error),
            Error::Server(ServerError::TxnAbortedException { message }) if message.is_empty()
        ),
        "TxnAbortedException without a message must stay typed"
    );

    let payload = raw_declared_reply("unlock", 3, 2);
    let reply =
        read_response_payload::<super::UnlockResult>(&payload, server_config(), "unlock", 3)
            .await
            .unwrap();
    let Reply::Declared(error) = reply else {
        panic!("expected a declared unlock exception");
    };
    assert!(
        matches!(
            super::map_unlock_error(error),
            Error::Server(ServerError::TxnOpenException { message }) if message.is_empty()
        ),
        "TxnOpenException without a message must stay typed"
    );

    let payload = raw_declared_reply("heartbeat", 4, 1);
    let reply =
        read_response_payload::<super::HeartbeatResult>(&payload, server_config(), "heartbeat", 4)
            .await
            .unwrap();
    let Reply::Declared(error) = reply else {
        panic!("expected a declared heartbeat exception");
    };
    assert!(
        matches!(
            super::map_heartbeat_error(error),
            Error::Server(ServerError::NoSuchLockException { message }) if message.is_empty()
        ),
        "NoSuchLockException without a message must stay typed"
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

// ---------------------------------------------------------------------------
// In-process lock manager
// ---------------------------------------------------------------------------

struct LockServer {
    addr: SocketAddr,
    state: Arc<Mutex<ServerState>>,
    connections: Arc<AtomicUsize>,
    drop_next_lock_reply: Arc<AtomicBool>,
    hang_next_lock_reply: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
}

struct ServerState {
    locks: Vec<LockRecord>,
    next_id: i64,
    lock_calls: usize,
    heartbeat_calls: usize,
}

#[derive(Clone)]
struct LockRecord {
    id: i64,
    components: Vec<LockComponent>,
    state: LockState,
    transaction_id: Option<i64>,
    heartbeat_count: i64,
}

impl LockServer {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind lock test server");
        let addr = listener.local_addr().expect("lock test server address");
        let state = Arc::new(Mutex::new(ServerState {
            locks: Vec::new(),
            next_id: 1,
            lock_calls: 0,
            heartbeat_calls: 0,
        }));
        let connections = Arc::new(AtomicUsize::new(0));
        let drop_next_lock_reply = Arc::new(AtomicBool::new(false));
        let hang_next_lock_reply = Arc::new(AtomicBool::new(false));
        let state_clone = state.clone();
        let connections_clone = connections.clone();
        let drop_clone = drop_next_lock_reply.clone();
        let hang_clone = hang_next_lock_reply.clone();
        let supervisor = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                connections_clone.fetch_add(1, Ordering::SeqCst);
                                let state = state_clone.clone();
                                let drop_next = drop_clone.clone();
                                let hang_next = hang_clone.clone();
                                tasks.spawn(handle_connection(stream, state, drop_next, hang_next));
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
            connections,
            drop_next_lock_reply,
            hang_next_lock_reply,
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
            .expect("lock test client")
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    fn lock_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lock_calls
    }

    fn lock_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .locks
            .len()
    }

    fn heartbeat_count(&self, lock_id: i64) -> Option<i64> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .locks
            .iter()
            .find(|lock| lock.id == lock_id)
            .map(|lock| lock.heartbeat_count)
    }

    fn lock_state(&self, lock_id: i64) -> Option<LockState> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .locks
            .iter()
            .find(|lock| lock.id == lock_id)
            .map(|lock| lock.state)
    }

    fn drop_next_lock_reply(&self) {
        self.drop_next_lock_reply.store(true, Ordering::SeqCst);
    }

    fn hang_next_lock_reply(&self) {
        self.hang_next_lock_reply.store(true, Ordering::SeqCst);
    }
}

impl Drop for LockServer {
    fn drop(&mut self) {
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.abort();
        }
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    state: Arc<Mutex<ServerState>>,
    drop_next_lock_reply: Arc<AtomicBool>,
    hang_next_lock_reply: Arc<AtomicBool>,
) {
    loop {
        let Some(payload) = read_frame(&mut stream).await else {
            return;
        };
        let Some(method) = peek_method(&payload) else {
            return;
        };

        let result = match method {
            "lock" => {
                handle_lock(
                    &mut stream,
                    &state,
                    &drop_next_lock_reply,
                    &hang_next_lock_reply,
                    &payload,
                )
                .await
            }
            "check_lock" => handle_check_lock(&mut stream, &state, &payload).await,
            "unlock" => handle_unlock(&mut stream, &state, &payload).await,
            "heartbeat" => handle_heartbeat(&mut stream, &state, &payload).await,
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
///
/// The lock RPCs all use field 1, but with different types. Reading the method
/// name first lets the test server choose the matching generated args struct,
/// just as a real Thrift service dispatcher does.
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

async fn handle_lock(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    drop_next_lock_reply: &Arc<AtomicBool>,
    hang_next_lock_reply: &Arc<AtomicBool>,
    payload: &[u8],
) -> Option<()> {
    let (header, args) = read_request_payload::<LockArgs>(payload, server_config())
        .await
        .ok()?;
    let request = args.request;
    let response = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        state.lock_calls += 1;
        let lock_id = state.next_id;
        state.next_id += 1;
        let acquired = can_acquire(&state.locks, None, &request.components);
        state.locks.push(LockRecord {
            id: lock_id,
            components: request.components.clone(),
            state: if acquired {
                LockState::ACQUIRED
            } else {
                LockState::WAITING
            },
            transaction_id: request.transaction_id,
            heartbeat_count: 0,
        });
        LockResponse {
            lock_id,
            state: if acquired {
                LockState::ACQUIRED
            } else {
                LockState::WAITING
            },
            error_message: None,
            unknown_fields: Default::default(),
        }
    };

    if drop_next_lock_reply.swap(false, Ordering::SeqCst) {
        // Execute the mutation, then lose the reply. The connection closes so
        // the client observes a post-write failure.
        return None;
    }

    if hang_next_lock_reply.swap(false, Ordering::SeqCst) {
        // Execute the mutation and keep the connection open without a reply,
        // so the client observes its attempt deadline.
        std::future::pending::<()>().await;
    }

    send_result(
        stream,
        &header.method,
        header.seqid,
        &LockResult::success(response),
    )
    .await
    .ok()?;
    Some(())
}

async fn handle_check_lock(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    payload: &[u8],
) -> Option<()> {
    let (header, args) = read_request_payload::<CheckLockArgs>(payload, server_config())
        .await
        .ok()?;
    let request = args.request;
    let outcome = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        match state
            .locks
            .iter()
            .position(|lock| lock.id == request.lock_id)
        {
            Some(index) => {
                let lock_id = state.locks[index].id;
                let components = state.locks[index].components.clone();
                let should_acquire = state.locks[index].state == LockState::WAITING
                    && can_acquire(&state.locks, Some(lock_id), &components);
                if should_acquire {
                    state.locks[index].state = LockState::ACQUIRED;
                }
                let lock = &state.locks[index];
                Ok(LockResponse {
                    lock_id: lock.id,
                    state: lock.state,
                    error_message: None,
                    unknown_fields: Default::default(),
                })
            }
            None => Err(CheckLockError::NoSuchLock(super::NoSuchLockException {
                message: Some(format!("lock {} does not exist", request.lock_id)),
                unknown_fields: Default::default(),
            })),
        }
    };

    match outcome {
        Ok(response) => {
            send_result(
                stream,
                &header.method,
                header.seqid,
                &super::CheckLockResult::success(response),
            )
            .await
            .ok()?;
        }
        Err(error) => {
            send_result(
                stream,
                &header.method,
                header.seqid,
                &super::CheckLockResult::declared(error),
            )
            .await
            .ok()?;
        }
    }
    Some(())
}

async fn handle_unlock(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    payload: &[u8],
) -> Option<()> {
    let (header, args) = read_request_payload::<UnlockArgs>(payload, server_config())
        .await
        .ok()?;
    let request = args.request;
    let released = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        match state
            .locks
            .iter()
            .position(|lock| lock.id == request.lock_id)
        {
            Some(index) => {
                state.locks.remove(index);
                true
            }
            None => false,
        }
    };

    if released {
        send_result(stream, &header.method, header.seqid, &UnlockResult::empty())
            .await
            .ok()?;
    } else {
        send_result(
            stream,
            &header.method,
            header.seqid,
            &UnlockResult::declared(UnlockError::NoSuchLock(super::NoSuchLockException {
                message: Some(format!("lock {} does not exist", request.lock_id)),
                unknown_fields: Default::default(),
            })),
        )
        .await
        .ok()?;
    }
    Some(())
}

async fn handle_heartbeat(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    payload: &[u8],
) -> Option<()> {
    let (header, args) = read_request_payload::<HeartbeatArgs>(payload, server_config())
        .await
        .ok()?;
    let request = args.request;
    let error = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        state.heartbeat_calls += 1;
        match request.lock_id {
            Some(lock_id) => match state.locks.iter_mut().find(|lock| lock.id == lock_id) {
                Some(lock) => {
                    lock.heartbeat_count += 1;
                    if let Some(transaction_id) = request.transaction_id {
                        lock.transaction_id = Some(transaction_id);
                    }
                    None
                }
                None => Some(HeartbeatError::NoSuchLock(super::NoSuchLockException {
                    message: Some(format!("lock {lock_id} does not exist")),
                    unknown_fields: Default::default(),
                })),
            },
            None => None,
        }
    };

    match error {
        Some(error) => {
            send_result(
                stream,
                &header.method,
                header.seqid,
                &HeartbeatResult::declared(error),
            )
            .await
            .ok()?;
        }
        None => {
            send_result(
                stream,
                &header.method,
                header.seqid,
                &HeartbeatResult::empty(),
            )
            .await
            .ok()?;
        }
    }
    Some(())
}

fn can_acquire(
    locks: &[LockRecord],
    except_lock_id: Option<i64>,
    components: &[LockComponent],
) -> bool {
    !locks.iter().any(|lock| {
        if Some(lock.id) == except_lock_id || lock.state == LockState::ABORT {
            return false;
        }
        components.iter().any(|requested| {
            lock.components.iter().any(|held| {
                same_object(held, requested) && conflicts(held.lock_type, requested.lock_type)
            })
        })
    })
}

fn same_object(held: &LockComponent, requested: &LockComponent) -> bool {
    held.db_name == requested.db_name
        && held.table_name == requested.table_name
        && held.partition_name == requested.partition_name
}

fn conflicts(held: LockType, requested: LockType) -> bool {
    !(held == LockType::SHARED_READ && requested == LockType::SHARED_READ)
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
async fn two_clients_contend_waiting_then_acquired() {
    let server = LockServer::start().await;
    let client_a = server.client();
    let client_b = server.client();
    let request = exclusive_database_lock("default", "alice");

    let first = client_a.lock(&request).await.expect("first lock");
    assert_eq!(first.state, LockState::ACQUIRED);
    assert_eq!(server.lock_count(), 1);

    let second = client_b.lock(&request).await.expect("second lock");
    assert_eq!(second.state, LockState::WAITING);
    assert_eq!(server.lock_count(), 2);

    let still_waiting = client_b
        .check_lock(&CheckLockRequest::builder(second.lock_id).build())
        .await
        .expect("check waiting lock");
    assert_eq!(still_waiting.state, LockState::WAITING);

    client_a
        .heartbeat(&HeartbeatRequest::for_lock(first.lock_id))
        .await
        .expect("renew first lock");
    assert_eq!(server.heartbeat_count(first.lock_id), Some(1));

    client_a
        .unlock(&UnlockRequest::new(first.lock_id))
        .await
        .expect("release first lock");
    assert_eq!(server.lock_count(), 1);

    let acquired = client_b
        .check_lock(&CheckLockRequest::builder(second.lock_id).build())
        .await
        .expect("check acquired lock");
    assert_eq!(acquired.state, LockState::ACQUIRED);
    assert_eq!(server.lock_state(second.lock_id), Some(LockState::ACQUIRED));

    client_b
        .unlock(&UnlockRequest::new(acquired.lock_id))
        .await
        .expect("release acquired lock");
    assert_eq!(server.lock_count(), 0);
}

#[tokio::test]
async fn heartbeat_renews_until_unlock_and_then_reports_no_such_lock() {
    let server = LockServer::start().await;
    let client = server.client();
    let request = exclusive_database_lock("default", "alice");
    let lock = client.lock(&request).await.expect("acquire lock");

    for expected in 1..=3 {
        client
            .heartbeat(&HeartbeatRequest::for_lock(lock.lock_id))
            .await
            .expect("renew lock");
        assert_eq!(server.heartbeat_count(lock.lock_id), Some(expected));
    }

    client
        .unlock(&UnlockRequest::new(lock.lock_id))
        .await
        .expect("unlock");

    let error = client
        .heartbeat(&HeartbeatRequest::for_lock(lock.lock_id))
        .await
        .expect_err("a released lock cannot be renewed");
    assert!(matches!(
        error,
        Error::Server(ServerError::NoSuchLockException { .. })
    ));

    let error = client
        .check_lock(&CheckLockRequest::builder(lock.lock_id).build())
        .await
        .expect_err("a released lock cannot be checked");
    assert!(matches!(
        error,
        Error::Server(ServerError::NoSuchLockException { .. })
    ));
}

#[tokio::test]
async fn lock_after_request_may_have_been_sent_is_uncertain_and_not_retried() {
    let first = LockServer::start().await;
    let second = LockServer::start().await;
    first.drop_next_lock_reply();
    let client = Client::builder()
        .uri(first.uri())
        .uri(second.uri())
        .transport(
            TransportConfig::builder()
                .framing(Framing::Framed)
                .build()
                .unwrap(),
        )
        .build()
        .expect("client");
    let request = exclusive_database_lock("default", "alice");

    let error = client.lock(&request).await.expect_err("lost reply");

    assert!(
        error.is_uncertain(),
        "expected UncertainOutcome, got {error}"
    );
    assert_eq!(first.lock_calls(), 1);
    assert_eq!(
        second.lock_calls(),
        0,
        "a mutating lock RPC must not fail over after the request may have been sent"
    );
    assert_eq!(
        first.lock_count(),
        1,
        "the server did create the lock before the reply was lost"
    );
}

#[tokio::test]
async fn lock_timeout_after_send_is_uncertain_and_not_retried() {
    let first = LockServer::start().await;
    let second = LockServer::start().await;
    first.hang_next_lock_reply();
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
    let request = exclusive_database_lock("default", "alice");

    let error = client.lock(&request).await.expect_err("attempt timeout");

    assert!(
        error.is_uncertain(),
        "a post-send timeout must be uncertain, got {error}"
    );
    assert_eq!(first.lock_calls(), 1);
    assert_eq!(
        second.lock_calls(),
        0,
        "a timed-out lock must not fail over after the request may have been sent"
    );
    assert_eq!(first.lock_count(), 1);
}

#[tokio::test]
async fn declared_exceptions_are_not_uncertain() {
    let server = LockServer::start().await;
    let client = server.client();

    for result in [
        client
            .check_lock(&CheckLockRequest::builder(404).build())
            .await
            .map(|_| ()),
        client.unlock(&UnlockRequest::new(404)).await,
        client.heartbeat(&HeartbeatRequest::for_lock(404)).await,
    ] {
        let error = result.expect_err("missing lock must fail");
        assert!(matches!(
            error,
            Error::Server(ServerError::NoSuchLockException { .. })
        ));
    }
}

#[tokio::test]
async fn waiting_lock_can_be_aborted_by_the_server() {
    let server = LockServer::start().await;
    let client_a = server.client();
    let client_b = server.client();
    let request = exclusive_database_lock("default", "alice");

    let first = client_a.lock(&request).await.unwrap();
    let waiting = client_b.lock(&request).await.unwrap();
    assert_eq!(waiting.state, LockState::WAITING);

    {
        let mut state = server.state.lock().unwrap_or_else(|e| e.into_inner());
        let lock = state
            .locks
            .iter_mut()
            .find(|lock| lock.id == waiting.lock_id)
            .unwrap();
        lock.state = LockState::ABORT;
    }

    let aborted = client_b
        .check_lock(&CheckLockRequest::builder(waiting.lock_id).build())
        .await
        .unwrap();
    assert_eq!(aborted.state, LockState::ABORT);

    client_a
        .unlock(&UnlockRequest::new(first.lock_id))
        .await
        .unwrap();
}

#[tokio::test]
async fn invalid_table_and_partition_scopes_fail_before_connecting() {
    let server = LockServer::start().await;
    let client = server.client();
    let cases: &[(LockLevel, Option<&str>, Option<&str>, &str)] = &[
        (LockLevel::TABLE, None, None, "table_name"),
        (LockLevel::TABLE, Some(""), None, "table_name"),
        (LockLevel::PARTITION, None, Some("day=1"), "table_name"),
        (LockLevel::PARTITION, Some(""), Some("day=1"), "table_name"),
        (LockLevel::PARTITION, Some("table"), None, "partition_name"),
        (
            LockLevel::PARTITION,
            Some("table"),
            Some(""),
            "partition_name",
        ),
    ];

    for (level, table_name, partition_name, missing) in cases {
        let mut component = LockComponent::builder(LockType::EXCLUSIVE, *level, "default");
        if let Some(table_name) = table_name {
            component = component.table_name(*table_name);
        }
        if let Some(partition_name) = partition_name {
            component = component.partition_name(*partition_name);
        }
        let request = LockRequest::builder([component.build()], "alice", "host").build();

        let error = client
            .lock(&request)
            .await
            .expect_err("an incomplete lock scope must be rejected");
        match error {
            Error::Config(ConfigError::InvalidLockRequest { reason }) => {
                assert!(
                    reason.contains(missing),
                    "reason {reason:?} must name the missing {missing}"
                );
            }
            other => panic!("expected InvalidLockRequest, got {other}"),
        }
    }

    assert_eq!(
        server.connections(),
        0,
        "invalid lock scopes must not open a connection"
    );
    assert_eq!(
        server.lock_calls(),
        0,
        "invalid lock scopes must not send a lock request"
    );
}

#[tokio::test]
async fn complete_table_and_partition_scopes_are_sent() {
    let server = LockServer::start().await;
    let client = server.client();

    let table = LockRequest::builder(
        [
            LockComponent::builder(LockType::EXCLUSIVE, LockLevel::TABLE, "default")
                .table_name("table")
                .build(),
        ],
        "alice",
        "host",
    )
    .build();
    let table_lock = client.lock(&table).await.expect("table lock");
    assert_eq!(table_lock.state, LockState::ACQUIRED);
    client
        .unlock(&UnlockRequest::new(table_lock.lock_id))
        .await
        .expect("release table lock");

    let partition = LockRequest::builder(
        [
            LockComponent::builder(LockType::EXCLUSIVE, LockLevel::PARTITION, "default")
                .table_name("table")
                .partition_name("day=2026-12-02")
                .build(),
        ],
        "alice",
        "host",
    )
    .build();
    let partition_lock = client.lock(&partition).await.expect("partition lock");
    assert_eq!(partition_lock.state, LockState::ACQUIRED);

    assert_eq!(server.lock_calls(), 2);
    assert!(server.connections() >= 1);
}

fn exclusive_database_lock(db_name: &str, user: &str) -> LockRequest {
    LockRequest::builder(
        [LockComponent::builder(LockType::EXCLUSIVE, LockLevel::DB, db_name).build()],
        user,
        "test-host",
    )
    .build()
}
