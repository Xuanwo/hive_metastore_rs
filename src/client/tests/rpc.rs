//! Typed Database/Table RPC tests against a one-shot HMS peer.

use tokio::io::BufReader;
use tokio::net::TcpListener;

use crate::client::rpc::{
    AlterTableArgs, AlterTableReqArgs, AlterTableReqResult, AlterTableResult, DropTableArgs,
    DropTableError, DropTableResult, GetTableReqArgs, GetTableReqResult, GetTableResult,
};
use crate::error::{ConfigError, Error, ServerError};
use crate::model::{
    AlterTableRequest, AlterTableResponse, MetaException, NoSuchObjectException, Table,
};
use crate::wire::{
    ApplicationExceptionKind, ThriftValue, WireConfig, read_request, write_application_exception,
    write_response,
};

use super::builder;

fn config() -> WireConfig {
    WireConfig::default()
}

fn table() -> Table {
    Table::builder("analytics", "events").build()
}

async fn bind() -> (TcpListener, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind one-shot peer");
    let addr = listener.local_addr().expect("one-shot peer address");
    (listener, format!("thrift://127.0.0.1:{}", addr.port()))
}

async fn serve<Args, Res>(listener: TcpListener, method: &'static str, result: Res) -> Args
where
    Args: ThriftValue,
    Res: ThriftValue,
{
    let (stream, _) = listener.accept().await.expect("accept one request");
    let mut reader = BufReader::new(stream);
    let (header, request) = read_request::<_, Args>(&mut reader, config())
        .await
        .expect("decode request");
    assert_eq!(header.method, method);
    let mut stream = reader.into_inner();
    write_response(&mut stream, config(), method, header.seqid, &result)
        .await
        .expect("write reply");
    request
}

async fn serve_unknown_method<Args>(listener: TcpListener, method: &'static str) -> Args
where
    Args: ThriftValue,
{
    let (stream, _) = listener.accept().await.expect("accept one request");
    let mut reader = BufReader::new(stream);
    let (header, request) = read_request::<_, Args>(&mut reader, config())
        .await
        .expect("decode request");
    assert_eq!(header.method, method);
    let mut stream = reader.into_inner();
    write_application_exception(
        &mut stream,
        config(),
        method,
        header.seqid,
        ApplicationExceptionKind::UnknownMethod,
        "unknown method",
    )
    .await
    .expect("write exception");
    request
}

#[tokio::test]
async fn get_table_uses_get_table_req() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (args, table) = tokio::join!(
        serve::<GetTableReqArgs, _>(
            listener,
            "get_table_req",
            GetTableReqResult::success(GetTableResult {
                table: table(),
                unknown_fields: Default::default(),
            }),
        ),
        client.get_table("analytics", "events"),
    );
    assert_eq!(table.expect("table").table_name, "events");
    assert_eq!(args.req.db_name, "analytics");
    assert_eq!(args.req.tbl_name, "events");
}

#[tokio::test]
async fn get_table_maps_declared_no_such_object() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (_args, error) = tokio::join!(
        serve::<GetTableReqArgs, _>(
            listener,
            "get_table_req",
            GetTableReqResult::declared(crate::client::rpc::GetTableReqError::NoSuchObject(
                NoSuchObjectException {
                    message: "table not found".to_owned(),
                    unknown_fields: Default::default(),
                },
            )),
        ),
        client.get_table("analytics", "missing"),
    );
    match error.expect_err("declared exception") {
        Error::Server(ServerError::NoSuchObjectException { message }) => {
            assert_eq!(message, "table not found");
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn alter_table_req_sends_expected_parameter() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let request = AlterTableRequest::builder("analytics", "events", table())
        .expected_parameter("table.param", "old-value")
        .build();

    let (args, result) = tokio::join!(
        serve::<AlterTableReqArgs, _>(
            listener,
            "alter_table_req",
            AlterTableReqResult::success(AlterTableResponse::default()),
        ),
        client.alter_table_req(&request),
    );
    result.expect("alter");
    assert_eq!(
        args.req.expected_parameter_key.as_deref(),
        Some("table.param")
    );
    assert_eq!(
        args.req.expected_parameter_value.as_deref(),
        Some("old-value")
    );
    assert_eq!(args.req.table.table_name, "events");
}

#[tokio::test]
async fn alter_table_req_refuses_unknown_method_instead_of_downgrading() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let request = AlterTableRequest::builder("analytics", "events", table())
        .expected_parameter("table.param", "old-value")
        .build();

    let (_args, error) = tokio::join!(
        serve_unknown_method::<AlterTableReqArgs>(listener, "alter_table_req"),
        client.alter_table_req(&request),
    );
    let error = error.expect_err("unknown method");
    assert!(matches!(error, Error::Unsupported(_)), "got {error}");
}

#[tokio::test]
async fn legacy_alter_table_uses_alter_table() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let table = table();

    let (args, result) = tokio::join!(
        serve::<AlterTableArgs, _>(listener, "alter_table", AlterTableResult::empty()),
        client.alter_table("analytics", "events", &table),
    );
    result.expect("alter");
    assert_eq!(args.db_name, "analytics");
    assert_eq!(args.table_name, "events");
}

#[tokio::test]
async fn alter_table_req_rejects_incomplete_condition_before_connecting() {
    let client = builder(&["thrift://127.0.0.1:1"]).build().expect("client");
    let mut request = AlterTableRequest::builder("analytics", "events", table()).build();
    request.expected_parameter_key = Some("table.param".to_owned());

    let error = client
        .alter_table_req(&request)
        .await
        .expect_err("key-only condition must be rejected");
    assert!(matches!(
        error,
        Error::Config(ConfigError::InvalidAlterTableCondition { .. })
    ));

    request.expected_parameter_key = None;
    request.expected_parameter_value = Some("old-value".to_owned());
    let error = client
        .alter_table_req(&request)
        .await
        .expect_err("value-only condition must be rejected");
    assert!(matches!(
        error,
        Error::Config(ConfigError::InvalidAlterTableCondition { .. })
    ));
}

#[tokio::test]
async fn alter_table_req_sends_an_unconditional_request_when_both_are_absent() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let request = AlterTableRequest::builder("analytics", "events", table()).build();

    let (args, result) = tokio::join!(
        serve::<AlterTableReqArgs, _>(
            listener,
            "alter_table_req",
            AlterTableReqResult::success(AlterTableResponse::default()),
        ),
        client.alter_table_req(&request),
    );
    result.expect("unconditional alter");
    assert!(args.req.expected_parameter_key.is_none());
    assert!(args.req.expected_parameter_value.is_none());
}

#[tokio::test]
async fn drop_table_maps_no_such_object() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (_args, result) = tokio::join!(
        serve::<DropTableArgs, _>(
            listener,
            "drop_table",
            DropTableResult::declared(DropTableError::NoSuchObject(NoSuchObjectException {
                message: "table not found".to_owned(),
                unknown_fields: Default::default(),
            })),
        ),
        client.drop_table("analytics", "missing", false),
    );
    match result.expect_err("declared no-such-object") {
        Error::Server(ServerError::NoSuchObjectException { message }) => {
            assert_eq!(message, "table not found");
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn drop_table_maps_meta_exception() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (_args, result) = tokio::join!(
        serve::<DropTableArgs, _>(
            listener,
            "drop_table",
            DropTableResult::declared(DropTableError::Meta(MetaException {
                message: "drop failed".to_owned(),
                unknown_fields: Default::default(),
            })),
        ),
        client.drop_table("analytics", "events", false),
    );
    match result.expect_err("declared meta exception") {
        Error::Server(ServerError::MetaException { message }) => {
            assert_eq!(message, "drop failed");
        }
        other => panic!("unexpected error: {other}"),
    }
}
