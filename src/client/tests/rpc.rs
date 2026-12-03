//! Typed Database/Table RPC tests against a one-shot HMS peer.

use tokio::io::BufReader;
use tokio::net::TcpListener;

use crate::client::DropDatabaseOptions;
use crate::client::rpc::{
    AlterTableArgs, AlterTableReqArgs, AlterTableReqResult, AlterTableResult, CreateTableArgs,
    CreateTableResult, DeletePartitionColumnStatisticsArgs, DeletePartitionColumnStatisticsResult,
    DeleteTableColumnStatisticsArgs, DeleteTableColumnStatisticsResult, DropDatabaseArgs,
    DropDatabaseResult, DropTableArgs, DropTableError, DropTableResult, GetDatabaseProbeArgs,
    GetDatabaseProbeError, GetDatabaseProbeResult, GetTableColumnStatisticsArgs,
    GetTableColumnStatisticsResult, GetTableObjectsByNameArgs, GetTableObjectsByNameResult,
    GetTableReqArgs, GetTableReqResult, GetTableResult, GetTableStatisticsArgs,
    GetTableStatisticsResult, UpdatePartitionColumnStatisticsReqArgs,
    UpdateTableColumnStatisticsReqArgs, UpdateTableColumnStatisticsReqResult,
};
use crate::error::{ConfigError, ServerError};
use crate::model::{
    AlterTableRequest, AlterTableResponse, ColumnStatistics, ColumnStatisticsData,
    ColumnStatisticsDesc, ColumnStatisticsObj, LongColumnStatsData, MetaException,
    NoSuchObjectException, SetPartitionsStatsRequest, SetPartitionsStatsResponse, Table,
    TableStatsRequest, TableStatsResult,
};
use crate::wire::{
    ApplicationExceptionKind, TBinaryEncoder, ThriftValue, WireConfig, WireType, read_request,
    write_application_exception, write_response,
};

use super::{builder, serve_after_catalog_probe};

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

/// Serves the Hive 4 statistics capability probe, then the business request.
async fn serve_hive4<Args, Res>(listener: TcpListener, method: &'static str, result: Res) -> Args
where
    Args: ThriftValue,
    Res: ThriftValue,
{
    let (stream, _) = listener.accept().await.expect("accept one request");
    let mut reader = BufReader::new(stream);
    let (probe, _): (_, GetDatabaseProbeArgs) = read_request(&mut reader, config())
        .await
        .expect("decode capability probe");
    assert_eq!(probe.method, "get_database_req");
    let probe_result = GetDatabaseProbeResult::declared(GetDatabaseProbeError::NoSuchObject(
        NoSuchObjectException {
            message: "probe database absent".to_owned(),
            unknown_fields: Default::default(),
        },
    ));
    write_response(
        reader.get_mut(),
        config(),
        "get_database_req",
        probe.seqid,
        &probe_result,
    )
    .await
    .expect("write capability probe reply");

    let (header, request) = read_request::<_, Args>(&mut reader, config())
        .await
        .expect("decode business request");
    assert_eq!(header.method, method);
    write_response(reader.get_mut(), config(), method, header.seqid, &result)
        .await
        .expect("write business reply");
    request
}

/// Serves only a `UNKNOWN_METHOD` capability probe, as a Hive 3 endpoint does.
async fn serve_hive4_probe_unsupported(listener: TcpListener) {
    let (stream, _) = listener.accept().await.expect("accept one probe");
    let mut reader = BufReader::new(stream);
    let (probe, _): (_, GetDatabaseProbeArgs) = read_request(&mut reader, config())
        .await
        .expect("decode capability probe");
    assert_eq!(probe.method, "get_database_req");
    write_application_exception(
        reader.get_mut(),
        config(),
        "get_database_req",
        probe.seqid,
        ApplicationExceptionKind::UnknownMethod,
        "unknown method",
    )
    .await
    .expect("write probe rejection");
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
    let error = error.expect_err("declared exception");
    let Some(ServerError::NoSuchObjectException { message }) = error.server_error() else {
        panic!("unexpected error: {error}");
    };
    assert_eq!(message, "table not found");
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
    assert!(error.is_unsupported(), "got {error}");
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
        error.config_error(),
        Some(ConfigError::InvalidAlterTableCondition { .. })
    ));

    request.expected_parameter_key = None;
    request.expected_parameter_value = Some("old-value".to_owned());
    let error = client
        .alter_table_req(&request)
        .await
        .expect_err("value-only condition must be rejected");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidAlterTableCondition { .. })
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
async fn drop_database_options_map_independently_to_wire_flags() {
    for (delete_data, cascade) in [(false, false), (true, false), (false, true), (true, true)] {
        let (listener, uri) = bind().await;
        let client = builder(&[&uri]).build().expect("client");
        let options = DropDatabaseOptions::new()
            .delete_data(delete_data)
            .cascade(cascade);

        let (args, result) = tokio::join!(
            serve::<DropDatabaseArgs, _>(listener, "drop_database", DropDatabaseResult::empty(),),
            client.drop_database("analytics", options),
        );
        result.expect("drop database");
        assert_eq!(args.name, "analytics");
        assert_eq!(args.delete_data, delete_data);
        assert_eq!(args.cascade, cascade);
    }
}

#[tokio::test]
async fn scoped_drop_database_preserves_catalog_route_and_flags() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let spark = client.catalog("spark").expect("catalog handle");
    let options = DropDatabaseOptions::new().delete_data(true).cascade(true);

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<DropDatabaseArgs, _>(
            listener,
            "drop_database",
            DropDatabaseResult::empty(),
        ),
        spark.drop_database("analytics", options),
    );
    result.expect("drop database in catalog");
    assert_eq!(args.name, "@spark#analytics");
    assert!(args.delete_data);
    assert!(args.cascade);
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
    let error = result.expect_err("declared no-such-object");
    let Some(ServerError::NoSuchObjectException { message }) = error.server_error() else {
        panic!("unexpected error: {error}");
    };
    assert_eq!(message, "table not found");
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
    let error = result.expect_err("declared meta exception");
    let Some(ServerError::MetaException { message }) = error.server_error() else {
        panic!("unexpected error: {error}");
    };
    assert_eq!(message, "drop failed");
}

fn column_statistics() -> ColumnStatistics {
    ColumnStatistics::builder(ColumnStatisticsDesc::table("analytics", "events"))
        .stat(ColumnStatisticsObj::new(
            "id",
            "bigint",
            ColumnStatisticsData::long(LongColumnStatsData::new(0, 1)),
        ))
        .build()
}

#[tokio::test]
async fn update_table_column_statistics_req_refuses_unknown_method_instead_of_downgrading() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let request = SetPartitionsStatsRequest::new(column_statistics())
        .write_id(7)
        .valid_write_id_list("1:1:")
        .engine("spark");

    let (args, result) = tokio::join!(
        serve_unknown_method::<UpdateTableColumnStatisticsReqArgs>(
            listener,
            "update_table_column_statistics_req",
        ),
        client.update_table_column_statistics_req(&request),
    );
    let error = result.expect_err("unknown method");
    assert!(error.is_unsupported(), "got {error}");
    assert_eq!(args.req.col_stats.len(), 1);
    assert_eq!(args.req.write_id, Some(7));
    assert_eq!(args.req.valid_write_id_list.as_deref(), Some("1:1:"));
    assert_eq!(args.req.engine.as_deref(), Some("spark"));
    assert_eq!(
        args.req.col_stats[0].engine.as_deref(),
        Some("spark"),
        "the request builder engine must govern the inner statistics row"
    );
}

#[tokio::test]
async fn update_partition_column_statistics_req_refuses_unknown_method_instead_of_downgrading() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let request = SetPartitionsStatsRequest::new(column_statistics())
        .write_id(7)
        .valid_write_id_list("1:1:")
        .engine("spark");

    let (_args, result) = tokio::join!(
        serve_unknown_method::<UpdatePartitionColumnStatisticsReqArgs>(
            listener,
            "update_partition_column_statistics_req",
        ),
        client.update_partition_column_statistics_req(&request),
    );
    let error = result.expect_err("unknown method");
    assert!(error.is_unsupported(), "got {error}");
}

#[tokio::test]
async fn update_column_statistics_req_sends_hive4_preconditions() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let request = SetPartitionsStatsRequest::new(column_statistics())
        .write_id(7)
        .valid_write_id_list("1:1:")
        .engine("spark");

    let (args, result) = tokio::join!(
        serve::<UpdateTableColumnStatisticsReqArgs, _>(
            listener,
            "update_table_column_statistics_req",
            UpdateTableColumnStatisticsReqResult::success(SetPartitionsStatsResponse::new(true)),
        ),
        client.update_table_column_statistics_req(&request),
    );
    assert!(result.expect("update stats"));
    assert_eq!(args.req.write_id, Some(7));
    assert_eq!(args.req.valid_write_id_list.as_deref(), Some("1:1:"));
    assert_eq!(args.req.engine.as_deref(), Some("spark"));
}

#[tokio::test]
async fn update_column_statistics_req_rejects_incomplete_preconditions_before_connecting() {
    let client = builder(&["thrift://127.0.0.1:1"]).build().expect("client");

    let no_stats = SetPartitionsStatsRequest::default();
    let error = client
        .update_table_column_statistics_req(&no_stats)
        .await
        .expect_err("empty request");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidColumnStatisticsRequest { .. })
    ));

    let two_stats =
        SetPartitionsStatsRequest::from_stats(vec![column_statistics(), column_statistics()]);
    let error = client
        .update_table_column_statistics_req(&two_stats)
        .await
        .expect_err("two stats objects");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidColumnStatisticsRequest { .. })
    ));

    let merge = SetPartitionsStatsRequest::new(column_statistics()).need_merge(true);
    let error = client
        .update_table_column_statistics_req(&merge)
        .await
        .expect_err("merge");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidColumnStatisticsRequest { .. })
    ));

    let write_id_only = SetPartitionsStatsRequest::new(column_statistics()).write_id(7);
    let error = client
        .update_table_column_statistics_req(&write_id_only)
        .await
        .expect_err("write id without valid list");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidColumnStatisticsRequest { .. })
    ));

    let list_only = SetPartitionsStatsRequest::new(column_statistics()).valid_write_id_list("1:1:");
    let error = client
        .update_table_column_statistics_req(&list_only)
        .await
        .expect_err("valid list without write id");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidColumnStatisticsRequest { .. })
    ));

    let zero_write_id = SetPartitionsStatsRequest::new(column_statistics())
        .write_id(0)
        .valid_write_id_list("1:1:");
    let error = client
        .update_table_column_statistics_req(&zero_write_id)
        .await
        .expect_err("non-positive write id");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidColumnStatisticsRequest { .. })
    ));
}

#[tokio::test]
async fn get_table_statistics_sends_engine_and_write_id() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let request = TableStatsRequest::new(
        "analytics",
        "events",
        vec!["id".to_owned(), "data".to_owned()],
    )
    .valid_write_id_list("1:1:")
    .engine("spark")
    .id(42);

    let (args, result) = tokio::join!(
        serve_hive4::<GetTableStatisticsArgs, _>(
            listener,
            "get_table_statistics_req",
            GetTableStatisticsResult::success(TableStatsResult::new(Vec::new())),
        ),
        client.get_table_statistics(&request),
    );
    assert!(result.expect("get table stats").table_stats.is_empty());
    assert_eq!(args.request.as_ref(), &request);
}

#[tokio::test]
async fn delete_column_statistics_sends_hive4_engine_positions() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (args, result) = tokio::join!(
        serve_hive4::<DeleteTableColumnStatisticsArgs, _>(
            listener,
            "delete_table_column_statistics",
            DeleteTableColumnStatisticsResult::success(true),
        ),
        client.delete_table_column_statistics("analytics", "events", "id", Some("spark")),
    );
    assert!(result.expect("delete table stats"));
    assert_eq!(args.db_name, "analytics");
    assert_eq!(args.tbl_name, "events");
    assert_eq!(args.col_name, "id");
    assert_eq!(args.engine.as_deref(), Some("spark"));
}

#[tokio::test]
async fn delete_partition_column_statistics_sends_hive4_engine_positions() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (args, result) = tokio::join!(
        serve_hive4::<DeletePartitionColumnStatisticsArgs, _>(
            listener,
            "delete_partition_column_statistics",
            DeletePartitionColumnStatisticsResult::success(true),
        ),
        client.delete_partition_column_statistics(
            "analytics",
            "events",
            "dt=2026-12-02",
            "id",
            Some("hive"),
        ),
    );
    assert!(result.expect("delete partition stats"));
    assert_eq!(args.part_name, "dt=2026-12-02");
    assert_eq!(args.col_name, "id");
    assert_eq!(args.engine.as_deref(), Some("hive"));
}

#[tokio::test]
async fn legacy_statistics_read_maps_null_success_to_no_such_object() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (_args, result) = tokio::join!(
        serve::<GetTableColumnStatisticsArgs, _>(
            listener,
            "get_table_column_statistics",
            GetTableColumnStatisticsResult::empty(),
        ),
        client.get_table_column_statistics("analytics", "events", "id"),
    );
    let error = result.expect_err("missing stats");
    assert!(
        matches!(
            error.server_error(),
            Some(ServerError::NoSuchObjectException { .. })
        ),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn update_column_statistics_req_rejects_outer_inner_engine_mismatch() {
    let client = builder(&["thrift://127.0.0.1:1"]).build().expect("client");
    let mut stats = column_statistics();
    stats.engine = Some("hive".to_owned());
    let request = SetPartitionsStatsRequest::new(stats).engine("spark");

    let error = client
        .update_table_column_statistics_req(&request)
        .await
        .expect_err("outer/inner engine mismatch must fail before connecting");
    assert!(matches!(
        error.config_error(),
        Some(ConfigError::InvalidColumnStatisticsRequest { .. })
    ));
}

#[tokio::test]
async fn legacy_statistics_read_does_not_treat_unknown_only_reply_as_missing() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let mut body = TBinaryEncoder::new(config());
    body.write_string("future").expect("encode unknown string");
    let mut result = GetTableColumnStatisticsResult::empty();
    result
        .unknown_fields
        .insert(99, WireType::String, body.into_bytes())
        .expect("retain unknown result field");

    let (_args, result) = tokio::join!(
        serve::<GetTableColumnStatisticsArgs, _>(listener, "get_table_column_statistics", result,),
        client.get_table_column_statistics("analytics", "events", "id"),
    );
    let error = result.expect_err("unknown-only reply");
    let protocol = error
        .protocol_error()
        .unwrap_or_else(|| panic!("unexpected error: {error}"));
    assert_eq!(protocol.kind(), crate::error::ProtocolErrorKind::Malformed);
}

#[tokio::test]
async fn scoped_statistics_read_rejects_hive3_before_sending_the_business_request() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let request =
        TableStatsRequest::new("analytics", "events", vec!["id".to_owned()]).engine("spark");

    let (_server, result) = tokio::join!(
        serve_hive4_probe_unsupported(listener),
        client.get_table_statistics(&request),
    );
    let error = result.expect_err("Hive 3 must not serve a scoped read");
    assert!(error.is_unsupported(), "got {error}");
}

#[tokio::test]
async fn scoped_statistics_delete_rejects_hive3_before_sending_the_business_request() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (_server, result) = tokio::join!(
        serve_hive4_probe_unsupported(listener),
        client.delete_table_column_statistics("analytics", "events", "id", Some("spark")),
    );
    let error = result.expect_err("Hive 3 must not serve a scoped delete");
    assert!(error.is_unsupported(), "got {error}");
}

#[tokio::test]
async fn scoped_statistics_read_fails_over_from_hive3_to_hive4() {
    let (hive3, hive3_uri) = bind().await;
    let (hive4, hive4_uri) = bind().await;
    let client = builder(&[&hive3_uri, &hive4_uri]).build().expect("client");
    let request =
        TableStatsRequest::new("analytics", "events", vec!["id".to_owned()]).engine("spark");

    let (_, _, result) = tokio::join!(
        serve_hive4_probe_unsupported(hive3),
        serve_hive4::<GetTableStatisticsArgs, _>(
            hive4,
            "get_table_statistics_req",
            GetTableStatisticsResult::success(TableStatsResult::new(Vec::new())),
        ),
        client.get_table_statistics(&request),
    );
    let result = result.expect("the Hive 4 endpoint must serve the probe and request");
    assert!(result.table_stats.is_empty());
}

#[tokio::test]
async fn scoped_get_table_sends_the_catalog_in_the_request() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let spark = client.catalog("spark").expect("catalog handle");

    let (args, table) = tokio::join!(
        serve_after_catalog_probe::<GetTableReqArgs, _>(
            listener,
            "get_table_req",
            GetTableReqResult::success(GetTableResult {
                table: table(),
                unknown_fields: Default::default(),
            }),
        ),
        spark.get_table("analytics", "events"),
    );
    assert_eq!(table.expect("table").table_name, "events");
    assert_eq!(
        args.req.cat_name.as_deref(),
        Some("spark"),
        "the cross-version request form carries the catalog in catName, not in dbName"
    );
    assert_eq!(args.req.db_name, "analytics");
}

#[tokio::test]
async fn scoped_create_table_fills_an_omitted_catalog() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let spark = client.catalog("spark").expect("catalog handle");
    let table = table();

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<CreateTableArgs, _>(
            listener,
            "create_table",
            CreateTableResult::empty(),
        ),
        spark.create_table(&table),
    );
    result.expect("create table");
    assert_eq!(args.table.cat_name.as_deref(), Some("spark"));
    assert_eq!(args.table.db_name, "analytics");
}

#[tokio::test]
async fn scoped_create_table_keeps_the_catalog_the_caller_named() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let spark = client.catalog("spark").expect("catalog handle");
    let mut table = table();
    table.cat_name = Some("spark".to_owned());

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<CreateTableArgs, _>(
            listener,
            "create_table",
            CreateTableResult::empty(),
        ),
        spark.create_table(&table),
    );
    result.expect("create table");
    assert_eq!(args.table.as_ref(), &table);
}

#[tokio::test]
async fn scoped_create_table_rejects_a_mismatched_catalog_before_connecting() {
    let client = builder(&["thrift://127.0.0.1:19083"])
        .build()
        .expect("client");
    let mut table = table();
    table.cat_name = Some("hive".to_owned());

    let error = client
        .catalog("spark")
        .expect("catalog handle")
        .create_table(&table)
        .await
        .expect_err("a table that names another catalog must be rejected");
    assert!(
        matches!(
            error.config_error(),
            Some(ConfigError::InvalidCatalogRoute { .. })
        ),
        "got {error}"
    );
}

#[tokio::test]
async fn scoped_table_objects_accept_literal_names() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let spark = client.catalog("spark").expect("catalog handle");

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetTableObjectsByNameArgs, _>(
            listener,
            "get_table_objects_by_name",
            GetTableObjectsByNameResult::success(Vec::new()),
        ),
        spark.get_table_objects_by_name("analytics", ["events", "users"]),
    );
    assert!(result.expect("table objects").is_empty());
    assert_eq!(args.db_name, "@spark#analytics");
    assert_eq!(
        args.table_names,
        vec!["events".to_owned(), "users".to_owned()]
    );
}

#[tokio::test]
async fn scoped_table_statistics_fills_an_omitted_catalog() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let spark = client.catalog("spark").expect("catalog handle");
    let request = TableStatsRequest::new("analytics", "events", vec!["id".to_owned()]);

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetTableStatisticsArgs, _>(
            listener,
            "get_table_statistics_req",
            GetTableStatisticsResult::success(TableStatsResult::new(Vec::new())),
        ),
        spark.get_table_statistics(&request),
    );
    assert!(result.expect("table statistics").table_stats.is_empty());
    assert_eq!(args.request.cat_name.as_deref(), Some("spark"));
    assert_eq!(args.request.db_name, "analytics");
}

#[tokio::test]
async fn scoped_statistics_update_fills_each_nested_catalog() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let spark = client.catalog("spark").expect("catalog handle");
    let request = SetPartitionsStatsRequest::new(column_statistics());

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<UpdateTableColumnStatisticsReqArgs, _>(
            listener,
            "update_table_column_statistics_req",
            UpdateTableColumnStatisticsReqResult::success(SetPartitionsStatsResponse {
                result: true,
                unknown_fields: Default::default(),
            }),
        ),
        spark.update_table_column_statistics_req(&request),
    );
    assert!(result.expect("statistics update"));
    assert_eq!(
        args.req.col_stats[0].stats_desc.cat_name.as_deref(),
        Some("spark"),
        "the Hive 4 update carries the catalog on the nested statistics descriptor"
    );
}

#[tokio::test]
async fn scoped_statistics_update_rejects_a_mismatched_nested_catalog() {
    let client = builder(&["thrift://127.0.0.1:19083"])
        .build()
        .expect("client");
    let mut stats = column_statistics();
    stats.stats_desc.cat_name = Some("hive".to_owned());
    let request = SetPartitionsStatsRequest::new(stats);

    let error = client
        .catalog("spark")
        .expect("catalog handle")
        .update_table_column_statistics_req(&request)
        .await
        .expect_err("a statistics object that names another catalog must be rejected");
    assert!(
        matches!(
            error.config_error(),
            Some(ConfigError::InvalidCatalogRoute { .. })
        ),
        "got {error}"
    );
}
