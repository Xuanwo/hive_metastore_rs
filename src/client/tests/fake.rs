//! An in-process fake HMS server used by the client execution tests.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};

use crate::client::rpc::GetAllDatabasesResult;
use crate::client::rpc::catalog::{GetCatalogsResponse, GetCatalogsResult};
use crate::transport::Framing;
use crate::wire::{
    ApplicationExceptionKind, MessageType, ThriftValue, WireConfig, encode_message, read_request,
    read_request_payload, write_application_exception, write_response,
};

use super::models::{EchoResult, TestArgs, TestMetaException, UgiError, UgiResult, VoidResult};

type SetUgiCalls = Arc<Mutex<Vec<(String, Vec<String>)>>>;

fn server_config() -> WireConfig {
    WireConfig::default()
}

/// A local fake HMS server.
pub(crate) struct FakeHms {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    echo_calls: Arc<AtomicUsize>,
    write_calls: Arc<AtomicUsize>,
    catalogs_calls: Arc<AtomicUsize>,
    set_ugi_calls: SetUgiCalls,
    hang_seen: Arc<Notify>,
    reject_ugi: Arc<AtomicBool>,
    echo_delay: Arc<AtomicU64>,
    write_delay: Arc<AtomicU64>,
    drop_echo: Arc<AtomicBool>,
    catalog_support: Arc<AtomicBool>,
    drop_catalogs: Arc<AtomicBool>,
    close_after_reply: Arc<AtomicBool>,
    closed_connections: Arc<AtomicUsize>,
    closed: Arc<Notify>,
    active_connections: Arc<AtomicUsize>,
    max_active_connections: Arc<AtomicUsize>,
    supervisor: Option<JoinHandle<()>>,
}

impl FakeHms {
    pub(crate) async fn start(framing: Framing) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind fake HMS");
        let addr = listener.local_addr().expect("fake HMS address");
        let accepts = Arc::new(AtomicUsize::new(0));
        let echo_calls = Arc::new(AtomicUsize::new(0));
        let write_calls = Arc::new(AtomicUsize::new(0));
        let catalogs_calls = Arc::new(AtomicUsize::new(0));
        let set_ugi_calls = Arc::new(Mutex::new(Vec::new()));
        let hang_seen = Arc::new(Notify::new());
        let reject_ugi = Arc::new(AtomicBool::new(false));
        let echo_delay = Arc::new(AtomicU64::new(0));
        let write_delay = Arc::new(AtomicU64::new(0));
        let drop_echo = Arc::new(AtomicBool::new(false));
        let catalog_support = Arc::new(AtomicBool::new(true));
        let drop_catalogs = Arc::new(AtomicBool::new(false));
        let close_after_reply = Arc::new(AtomicBool::new(false));
        let closed_connections = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(Notify::new());
        let active_connections = Arc::new(AtomicUsize::new(0));
        let max_active_connections = Arc::new(AtomicUsize::new(0));

        let state = ServerState {
            framing,
            echo_calls: echo_calls.clone(),
            write_calls: write_calls.clone(),
            catalogs_calls: catalogs_calls.clone(),
            set_ugi_calls: set_ugi_calls.clone(),
            hang_seen: hang_seen.clone(),
            reject_ugi: reject_ugi.clone(),
            echo_delay: echo_delay.clone(),
            write_delay: write_delay.clone(),
            drop_echo: drop_echo.clone(),
            catalog_support: catalog_support.clone(),
            drop_catalogs: drop_catalogs.clone(),
            close_after_reply: close_after_reply.clone(),
            closed_connections: closed_connections.clone(),
            closed: closed.clone(),
        };
        let accept_count = accepts.clone();
        let active_count = active_connections.clone();
        let max_active_count = max_active_connections.clone();
        let supervisor = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                accept_count.fetch_add(1, Ordering::SeqCst);
                                let active = active_count.fetch_add(1, Ordering::SeqCst) + 1;
                                max_active_count.fetch_max(active, Ordering::SeqCst);
                                let active_count = active_count.clone();
                                let state = state.clone();
                                tasks.spawn(async move {
                                    handle_connection(stream, state).await;
                                    active_count.fetch_sub(1, Ordering::SeqCst);
                                });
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
            accepts,
            echo_calls,
            write_calls,
            catalogs_calls,
            set_ugi_calls,
            hang_seen,
            reject_ugi,
            echo_delay,
            write_delay,
            drop_echo,
            catalog_support,
            drop_catalogs,
            close_after_reply,
            closed_connections,
            closed,
            active_connections,
            max_active_connections,
            supervisor: Some(supervisor),
        }
    }

    pub(crate) fn uri(&self) -> String {
        format!("thrift://127.0.0.1:{}", self.addr.port())
    }

    pub(crate) fn endpoint(&self) -> crate::client::Endpoint {
        crate::client::Endpoint::new("127.0.0.1", self.addr.port()).expect("test endpoint")
    }

    pub(crate) fn accepts(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }

    pub(crate) fn echo_calls(&self) -> usize {
        self.echo_calls.load(Ordering::SeqCst)
    }

    pub(crate) fn write_calls(&self) -> usize {
        self.write_calls.load(Ordering::SeqCst)
    }

    pub(crate) fn catalogs_calls(&self) -> usize {
        self.catalogs_calls.load(Ordering::SeqCst)
    }

    pub(crate) fn set_catalog_support(&self, supported: bool) {
        self.catalog_support.store(supported, Ordering::SeqCst);
    }

    pub(crate) fn drop_catalogs(&self, drop_reply: bool) {
        self.drop_catalogs.store(drop_reply, Ordering::SeqCst);
    }

    pub(crate) fn set_ugi_calls(&self) -> Vec<(String, Vec<String>)> {
        self.set_ugi_calls
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    pub(crate) fn reject_ugi(&self, reject: bool) {
        self.reject_ugi.store(reject, Ordering::SeqCst);
    }

    pub(crate) fn set_echo_delay(&self, delay: Duration) {
        self.echo_delay
            .store(delay.as_millis() as u64, Ordering::SeqCst);
    }

    pub(crate) fn set_write_delay(&self, delay: Duration) {
        self.write_delay
            .store(delay.as_millis() as u64, Ordering::SeqCst);
    }

    pub(crate) fn drop_echo(&self, drop_reply: bool) {
        self.drop_echo.store(drop_reply, Ordering::SeqCst);
    }

    pub(crate) fn close_after_reply(&self, close: bool) {
        self.close_after_reply.store(close, Ordering::SeqCst);
    }

    pub(crate) async fn wait_for_closed_connection(&self) {
        loop {
            if self.closed_connections.load(Ordering::SeqCst) > 0 {
                return;
            }
            self.closed.notified().await;
        }
    }

    pub(crate) fn active_connections(&self) -> usize {
        self.active_connections.load(Ordering::SeqCst)
    }

    pub(crate) fn max_active_connections(&self) -> usize {
        self.max_active_connections.load(Ordering::SeqCst)
    }

    pub(crate) fn hang_notified(&self) -> impl Future<Output = ()> + '_ {
        self.hang_seen.notified()
    }
}

impl Drop for FakeHms {
    fn drop(&mut self) {
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.abort();
        }
    }
}

#[derive(Clone)]
struct ServerState {
    framing: Framing,
    echo_calls: Arc<AtomicUsize>,
    write_calls: Arc<AtomicUsize>,
    catalogs_calls: Arc<AtomicUsize>,
    set_ugi_calls: SetUgiCalls,
    hang_seen: Arc<Notify>,
    reject_ugi: Arc<AtomicBool>,
    echo_delay: Arc<AtomicU64>,
    write_delay: Arc<AtomicU64>,
    drop_echo: Arc<AtomicBool>,
    catalog_support: Arc<AtomicBool>,
    drop_catalogs: Arc<AtomicBool>,
    close_after_reply: Arc<AtomicBool>,
    closed_connections: Arc<AtomicUsize>,
    closed: Arc<Notify>,
}

enum Action {
    Echo(String),
    Void,
    Ugi(Vec<String>),
    Catalogs,
    DeclaredUgi(TestMetaException),
    Databases(Vec<String>),
    Drop,
    Hang,
    Unknown,
}

async fn handle_connection(stream: TcpStream, state: ServerState) {
    match state.framing {
        Framing::Buffered => serve_buffered(stream, state).await,
        Framing::Framed => serve_framed(stream, state).await,
    }
}

async fn serve_buffered(stream: TcpStream, state: ServerState) {
    let mut reader = BufReader::new(stream);
    loop {
        let Ok((header, args)) = read_request::<_, TestArgs>(&mut reader, server_config()).await
        else {
            break;
        };

        match dispatch(&header.method, &args, &state).await {
            Action::Echo(text) => {
                if send_echo(reader.get_mut(), false, &header.method, header.seqid, &text)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::Void => {
                if send_void(reader.get_mut(), false, &header.method, header.seqid)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::Ugi(groups) => {
                if send_ugi(
                    reader.get_mut(),
                    false,
                    &header.method,
                    header.seqid,
                    &groups,
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            Action::Catalogs => {
                if send_catalogs(reader.get_mut(), false, &header.method, header.seqid)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::Databases(names) => {
                let result = GetAllDatabasesResult::success(names);
                if send_result(
                    reader.get_mut(),
                    false,
                    &header.method,
                    header.seqid,
                    &result,
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            Action::DeclaredUgi(error) => {
                let result = UgiResult::declared(UgiError::Meta(error));
                if send_result(
                    reader.get_mut(),
                    false,
                    &header.method,
                    header.seqid,
                    &result,
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            Action::Unknown => {
                if write_application_exception(
                    reader.get_mut(),
                    server_config(),
                    &header.method,
                    header.seqid,
                    ApplicationExceptionKind::UnknownMethod,
                    "unknown test method",
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            Action::Drop => break,
            Action::Hang => std::future::pending::<()>().await,
        }

        if close_after_reply(reader.get_mut(), &state).await {
            break;
        }
    }
}

async fn serve_framed(mut stream: TcpStream, state: ServerState) {
    loop {
        let mut header = [0u8; 4];
        if stream.read_exact(&mut header).await.is_err() {
            break;
        }
        let len = i32::from_be_bytes(header);
        if len <= 0 {
            break;
        }
        let mut payload = vec![0u8; len as usize];
        if stream.read_exact(&mut payload).await.is_err() {
            break;
        }
        let Ok((message, args)) = read_request_payload::<TestArgs>(&payload, server_config()).await
        else {
            break;
        };

        match dispatch(&message.method, &args, &state).await {
            Action::Echo(text) => {
                if send_echo(&mut stream, true, &message.method, message.seqid, &text)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::Void => {
                if send_void(&mut stream, true, &message.method, message.seqid)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::Ugi(groups) => {
                if send_ugi(&mut stream, true, &message.method, message.seqid, &groups)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::Catalogs => {
                if send_catalogs(&mut stream, true, &message.method, message.seqid)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::Databases(names) => {
                let result = GetAllDatabasesResult::success(names);
                if send_result(&mut stream, true, &message.method, message.seqid, &result)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::DeclaredUgi(error) => {
                let result = UgiResult::declared(UgiError::Meta(error));
                if send_result(&mut stream, true, &message.method, message.seqid, &result)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Action::Unknown => {
                if write_application_exception(
                    &mut stream,
                    server_config(),
                    &message.method,
                    message.seqid,
                    ApplicationExceptionKind::UnknownMethod,
                    "unknown test method",
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            Action::Drop => break,
            Action::Hang => std::future::pending::<()>().await,
        }

        if close_after_reply(&mut stream, &state).await {
            break;
        }
    }
}

async fn dispatch(method: &str, args: &TestArgs, state: &ServerState) -> Action {
    match method {
        "echo" => {
            state.echo_calls.fetch_add(1, Ordering::SeqCst);
            if state.drop_echo.load(Ordering::SeqCst) {
                return Action::Drop;
            }
            sleep_millis(state.echo_delay.load(Ordering::SeqCst)).await;
            Action::Echo(args.text.clone())
        }
        "get_catalogs" => {
            state.catalogs_calls.fetch_add(1, Ordering::SeqCst);
            if state.drop_catalogs.load(Ordering::SeqCst) {
                return Action::Drop;
            }
            if state.catalog_support.load(Ordering::SeqCst) {
                Action::Catalogs
            } else {
                Action::Unknown
            }
        }
        "get_all_databases" => Action::Databases(
            (0..100)
                .map(|index| format!("db-{index:03}"))
                .collect::<Vec<_>>(),
        ),
        "write_once" => {
            state.write_calls.fetch_add(1, Ordering::SeqCst);
            sleep_millis(state.write_delay.load(Ordering::SeqCst)).await;
            Action::Void
        } // A lock that is executed and whose reply is lost after the write.
        "lock" => {
            state.write_calls.fetch_add(1, Ordering::SeqCst);
            Action::Drop
        }
        "fail" => Action::Drop,
        "hang" => {
            state.hang_seen.notify_one();
            Action::Hang
        }
        "set_ugi" => {
            let groups = args.groups.clone().unwrap_or_default();
            state
                .set_ugi_calls
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push((args.text.clone(), groups.clone()));
            if state.reject_ugi.load(Ordering::SeqCst) {
                Action::DeclaredUgi(TestMetaException {
                    message: "set_ugi rejected by the test server".to_owned(),
                    unknown_fields: Default::default(),
                })
            } else {
                Action::Ugi(groups)
            }
        }
        _ => Action::Unknown,
    }
}

/// Closes the connection after a reply when the test configured it, then
/// reports the close so the test can wait for the peer to see the FIN.
async fn close_after_reply(stream: &mut TcpStream, state: &ServerState) -> bool {
    if !state.close_after_reply.load(Ordering::SeqCst) {
        return false;
    }
    let _ = stream.shutdown().await;
    state.closed_connections.fetch_add(1, Ordering::SeqCst);
    state.closed.notify_one();
    true
}

async fn sleep_millis(millis: u64) {
    if millis > 0 {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

async fn send_echo(
    stream: &mut TcpStream,
    framed: bool,
    method: &str,
    seqid: i32,
    text: &str,
) -> io::Result<()> {
    let result = EchoResult::success(text.to_owned());
    send_result(stream, framed, method, seqid, &result).await
}

async fn send_void(
    stream: &mut TcpStream,
    framed: bool,
    method: &str,
    seqid: i32,
) -> io::Result<()> {
    send_result(stream, framed, method, seqid, &VoidResult::empty()).await
}

async fn send_catalogs(
    stream: &mut TcpStream,
    framed: bool,
    method: &str,
    seqid: i32,
) -> io::Result<()> {
    let result = GetCatalogsResult::success(GetCatalogsResponse {
        names: vec!["hive".to_owned()],
        unknown_fields: Default::default(),
    });
    send_result(stream, framed, method, seqid, &result).await
}

async fn send_ugi(
    stream: &mut TcpStream,
    framed: bool,
    method: &str,
    seqid: i32,
    groups: &[String],
) -> io::Result<()> {
    let result = UgiResult::success(groups.to_vec());
    send_result(stream, framed, method, seqid, &result).await
}

async fn send_result<T>(
    stream: &mut TcpStream,
    framed: bool,
    method: &str,
    seqid: i32,
    result: &T,
) -> io::Result<()>
where
    T: ThriftValue,
{
    if framed {
        let payload = encode_message(server_config(), method, MessageType::Reply, seqid, result)
            .map_err(io::Error::other)?;
        let len = i32::try_from(payload.len())
            .map_err(|_| io::Error::other("test reply is too large to frame"))?;
        stream.write_all(&len.to_be_bytes()).await?;
        stream.write_all(&payload).await?;
    } else {
        write_response(stream, server_config(), method, seqid, result)
            .await
            .map_err(io::Error::other)?;
    }
    stream.flush().await
}
