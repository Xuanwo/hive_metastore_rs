//! Partition RPC wire mapping against a one-shot HMS peer.
//!
//! These cases pin the partition-specific half of the catalog routing
//! contract: which field carries the catalog name for each legacy RPC.

use tokio::io::BufReader;
use tokio::net::TcpListener;

use crate::client::rpc::catalog::{GetCatalogsArgs, GetCatalogsResponse, GetCatalogsResult};
use crate::client::rpc::{
    AddPartitionArgs, AddPartitionResult, AlterPartitionsArgs, AlterPartitionsResult,
    DropPartitionArgs, DropPartitionResult, GetPartitionArgs, GetPartitionNamesArgs,
    GetPartitionNamesResult, GetPartitionResult, GetPartitionsByFilterArgs,
    GetPartitionsByFilterResult,
};
use crate::error::Error;
use crate::model::Partition;
use crate::wire::{
    ApplicationExceptionKind, ThriftValue, WireConfig, read_request, write_application_exception,
    write_response,
};

use super::builder;

fn config() -> WireConfig {
    WireConfig::default()
}

fn partition(db_name: &str, table_name: &str, value: &str) -> Partition {
    Partition::builder(db_name, table_name, vec![value.to_owned()]).build()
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

/// Serves the one-time `get_catalogs` probe and then the requested RPC on the
/// same pooled connection.
async fn serve_after_catalog_probe<Args, Res>(
    listener: TcpListener,
    method: &'static str,
    result: Res,
) -> Args
where
    Args: ThriftValue,
    Res: ThriftValue,
{
    let (stream, _) = listener.accept().await.expect("accept one connection");
    let mut reader = BufReader::new(stream);

    let (probe, _) = read_request::<_, GetCatalogsArgs>(&mut reader, config())
        .await
        .expect("decode catalog probe");
    assert_eq!(probe.method, "get_catalogs");
    write_response(
        reader.get_mut(),
        config(),
        "get_catalogs",
        probe.seqid,
        &GetCatalogsResult::success(GetCatalogsResponse {
            names: vec!["catalog".to_owned()],
            unknown_fields: Default::default(),
        }),
    )
    .await
    .expect("write catalog probe reply");

    let (header, request) = read_request::<_, Args>(&mut reader, config())
        .await
        .expect("decode request");
    assert_eq!(header.method, method);
    write_response(reader.get_mut(), config(), method, header.seqid, &result)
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
async fn add_partition_in_sets_the_catalog_on_the_partition() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partition = partition("analytics", "events", "2026-12-02");

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AddPartitionArgs, _>(
            listener,
            "add_partition",
            AddPartitionResult::success(partition.clone()),
        ),
        client.add_partition_in("catalog", &partition),
    );
    result.expect("add partition");
    assert_eq!(args.new_part.db_name, "analytics");
    assert_eq!(args.new_part.table_name, "events");
    assert_eq!(args.new_part.values, vec!["2026-12-02".to_owned()]);
    assert_eq!(args.new_part.cat_name.as_deref(), Some("catalog"));
}

#[tokio::test]
async fn get_partition_in_qualifies_the_database() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partition = partition("analytics", "events", "2026-12-02");
    let values = vec!["2026-12-02".to_owned()];

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionArgs, _>(
            listener,
            "get_partition",
            GetPartitionResult::success(partition),
        ),
        client.get_partition_in("catalog", "analytics", "events", &values),
    );
    result.expect("get partition");
    assert_eq!(args.db_name, "@catalog#analytics");
    assert_eq!(args.table_name, "events");
}

#[tokio::test]
async fn get_partitions_by_filter_in_qualifies_the_database() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionsByFilterArgs, _>(
            listener,
            "get_partitions_by_filter",
            GetPartitionsByFilterResult::success(Vec::new()),
        ),
        client.get_partitions_by_filter_in(
            "catalog",
            "analytics",
            "events",
            "dt = '2026-12-02'",
            7,
        ),
    );
    result.expect("get partitions by filter");
    assert_eq!(args.db_name, "@catalog#analytics");
    assert_eq!(args.table_name, "events");
    assert_eq!(args.filter, "dt = '2026-12-02'");
    assert_eq!(args.max_parts, 7);
}

#[tokio::test]
async fn alter_partitions_in_qualifies_the_database_and_sets_the_catalog() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partitions = vec![partition("analytics", "events", "2026-12-02")];

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AlterPartitionsArgs, _>(
            listener,
            "alter_partitions",
            AlterPartitionsResult::empty(),
        ),
        client.alter_partitions_in("catalog", "analytics", "events", &partitions),
    );
    result.expect("alter partitions");
    assert_eq!(args.db_name, "@catalog#analytics");
    assert_eq!(args.table_name, "events");
    assert_eq!(args.new_parts.len(), 1);
    assert_eq!(args.new_parts[0].cat_name.as_deref(), Some("catalog"));
}

#[tokio::test]
async fn drop_partition_in_qualifies_the_database() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let values = vec!["2026-12-02".to_owned()];

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<DropPartitionArgs, _>(
            listener,
            "drop_partition",
            DropPartitionResult::success(true),
        ),
        client.drop_partition_in("catalog", "analytics", "events", &values, false),
    );
    assert!(result.expect("drop partition"));
    assert_eq!(args.db_name, "@catalog#analytics");
    assert_eq!(args.table_name, "events");
    assert!(!args.delete_data);
}

#[tokio::test]
async fn default_partition_calls_keep_the_unqualified_database() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partition = partition("analytics", "events", "2026-12-02");

    let (args, result) = tokio::join!(
        serve::<AddPartitionArgs, _>(
            listener,
            "add_partition",
            AddPartitionResult::success(partition.clone()),
        ),
        client.add_partition(&partition),
    );
    result.expect("add partition");
    assert_eq!(args.new_part.db_name, "analytics");
    assert_eq!(args.new_part.cat_name, None);
}

#[tokio::test]
async fn non_default_partition_calls_probe_catalogs_first() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let values = vec!["2026-12-02".to_owned()];

    let (_args, error) = tokio::join!(
        serve_unknown_method::<GetCatalogsArgs>(listener, "get_catalogs"),
        client.get_partition_in("catalog", "analytics", "events", &values),
    );
    assert!(
        matches!(
            error.expect_err("Hive 2.3 must reject the catalog"),
            Error::Unsupported(_)
        ),
        "a non-default partition read must not skip the catalog capability probe"
    );
}

#[tokio::test]
async fn explicit_hive_catalog_is_qualified_on_a_modern_hms() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            GetPartitionNamesResult::success(Vec::new()),
        ),
        client.get_partition_names_in("hive", "analytics", "events", -1),
    );
    result.expect("get partition names");
    assert_eq!(
        args.db_name, "@hive#analytics",
        "an explicitly named hive catalog must keep its identity even when the server's default differs"
    );
}

#[tokio::test]
async fn explicit_hive_add_sets_the_catalog_on_the_partition() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partition = partition("analytics", "events", "2026-12-02");

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AddPartitionArgs, _>(
            listener,
            "add_partition",
            AddPartitionResult::success(partition.clone()),
        ),
        client.add_partition_in("hive", &partition),
    );
    result.expect("add partition");
    assert_eq!(args.new_part.cat_name.as_deref(), Some("hive"));
    assert_eq!(args.new_part.db_name, "analytics");
}
