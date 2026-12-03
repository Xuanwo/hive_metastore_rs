//! Partition RPC wire mapping against a one-shot HMS peer.
//!
//! These cases pin the partition-specific half of the catalog routing
//! contract: which field carries the catalog name for each legacy RPC.

use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::TcpListener;

use crate::client::rpc::catalog::{GetCatalogsArgs, GetCatalogsResponse, GetCatalogsResult};
use crate::client::rpc::{
    AddPartitionArgs, AddPartitionResult, AddPartitionsArgs, AddPartitionsResult,
    AlterPartitionArgs, AlterPartitionResult, AlterPartitionsArgs, AlterPartitionsResult,
    DropPartitionArgs, DropPartitionResult, GetPartitionArgs, GetPartitionNamesArgs,
    GetPartitionNamesResult, GetPartitionResult, GetPartitionsByFilterArgs,
    GetPartitionsByFilterResult,
};
use crate::error::{ConfigError, Error};
use crate::model::{MetaException, NoSuchObjectException, Partition};
use crate::wire::{
    ApplicationExceptionKind, ThriftValue, WireConfig, WireType, read_request,
    write_application_exception, write_response,
};

use super::{builder, serve_after_catalog_probe};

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

#[derive(Clone, Copy)]
enum ProbeReply {
    Success,
    UnknownMethod,
}

/// Serves a business RPC, then the post-reply catalog classification probe on
/// the same connection.
async fn serve_business_then_probe<Args, Res>(
    listener: TcpListener,
    method: &'static str,
    result: Res,
    probe_reply: ProbeReply,
) -> Args
where
    Args: ThriftValue,
    Res: ThriftValue,
{
    let (stream, _) = listener.accept().await.expect("accept one connection");
    let mut reader = BufReader::new(stream);
    let (header, request) = read_request::<_, Args>(&mut reader, config())
        .await
        .expect("decode business request");
    assert_eq!(header.method, method);
    write_response(reader.get_mut(), config(), method, header.seqid, &result)
        .await
        .expect("write business reply");

    let (probe, _) = read_request::<_, GetCatalogsArgs>(&mut reader, config())
        .await
        .expect("decode post-reply catalog probe");
    assert_eq!(probe.method, "get_catalogs");
    match probe_reply {
        ProbeReply::Success => {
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
        }
        ProbeReply::UnknownMethod => {
            write_application_exception(
                reader.get_mut(),
                config(),
                "get_catalogs",
                probe.seqid,
                ApplicationExceptionKind::UnknownMethod,
                "unknown method",
            )
            .await
            .expect("write unknown-method probe reply");
        }
    }
    request
}

/// Serves a business RPC, reads the post-reply probe, and withholds every
/// reply so the client's remaining deadline expires.
async fn serve_business_then_stall_probe<Args, Res>(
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
    let (header, request) = read_request::<_, Args>(&mut reader, config())
        .await
        .expect("decode business request");
    assert_eq!(header.method, method);
    write_response(reader.get_mut(), config(), method, header.seqid, &result)
        .await
        .expect("write business reply");

    let (probe, _) = read_request::<_, GetCatalogsArgs>(&mut reader, config())
        .await
        .expect("decode post-reply catalog probe");
    assert_eq!(probe.method, "get_catalogs");
    // Do not reply. The client must keep the already-decoded business result
    // and finish within its remaining request budget.
    let mut byte = [0u8; 1];
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), reader.read(&mut byte)).await;
    request
}

/// Serves one business RPC and verifies that no post-reply probe is sent.
async fn serve_business_without_probe<Args, Res>(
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
    let (header, request) = read_request::<_, Args>(&mut reader, config())
        .await
        .expect("decode business request");
    assert_eq!(header.method, method);
    write_response(reader.get_mut(), config(), method, header.seqid, &result)
        .await
        .expect("write business reply");

    let mut byte = [0u8; 1];
    match tokio::time::timeout(
        std::time::Duration::from_millis(300),
        reader.read(&mut byte),
    )
    .await
    {
        Err(_) | Ok(Ok(0)) => {}
        Ok(Ok(_)) => panic!("client sent an unnecessary post-reply probe"),
        Ok(Err(error)) => panic!("unexpected read error while checking for a probe: {error}"),
    }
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
async fn scoped_add_partition_sets_the_catalog_on_the_partition() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partition = partition("analytics", "events", "2026-12-02");

    let catalog = client.catalog("catalog").expect("catalog handle");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AddPartitionArgs, _>(
            listener,
            "add_partition",
            AddPartitionResult::success(partition.clone()),
        ),
        catalog.add_partition(&partition),
    );
    result.expect("add partition");
    assert_eq!(args.new_part.db_name, "analytics");
    assert_eq!(args.new_part.table_name, "events");
    assert_eq!(args.new_part.values, vec!["2026-12-02".to_owned()]);
    assert_eq!(args.new_part.cat_name.as_deref(), Some("catalog"));
}

#[tokio::test]
async fn scoped_get_partition_qualifies_the_database() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partition = partition("analytics", "events", "2026-12-02");
    let values = vec!["2026-12-02".to_owned()];

    let catalog = client.catalog("catalog").expect("catalog handle");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionArgs, _>(
            listener,
            "get_partition",
            GetPartitionResult::success(partition),
        ),
        catalog.get_partition("analytics", "events", &values),
    );
    result.expect("get partition");
    assert_eq!(args.db_name, "@catalog#analytics");
    assert_eq!(args.table_name, "events");
}

#[tokio::test]
async fn scoped_get_partitions_by_filter_qualifies_the_database() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let catalog = client.catalog("catalog").expect("catalog handle");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionsByFilterArgs, _>(
            listener,
            "get_partitions_by_filter",
            GetPartitionsByFilterResult::success(Vec::new()),
        ),
        catalog.get_partitions_by_filter("analytics", "events", "dt = '2026-12-02'", 7),
    );
    result.expect("get partitions by filter");
    assert_eq!(args.db_name, "@catalog#analytics");
    assert_eq!(args.table_name, "events");
    assert_eq!(args.filter, "dt = '2026-12-02'");
    assert_eq!(args.max_parts, 7);
}

#[tokio::test]
async fn scoped_alter_partitions_qualifies_the_database_and_sets_the_catalog() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partitions = vec![partition("analytics", "events", "2026-12-02")];

    let catalog = client.catalog("catalog").expect("catalog handle");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AlterPartitionsArgs, _>(
            listener,
            "alter_partitions",
            AlterPartitionsResult::empty(),
        ),
        catalog.alter_partitions("analytics", "events", &partitions),
    );
    result.expect("alter partitions");
    assert_eq!(args.db_name, "@catalog#analytics");
    assert_eq!(args.table_name, "events");
    assert_eq!(args.new_parts.len(), 1);
    assert_eq!(args.new_parts[0].cat_name.as_deref(), Some("catalog"));
}

#[tokio::test]
async fn scoped_drop_partition_qualifies_the_database() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let values = vec!["2026-12-02".to_owned()];
    let catalog = client.catalog("catalog").expect("catalog handle");

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<DropPartitionArgs, _>(
            listener,
            "drop_partition",
            DropPartitionResult::success(true),
        ),
        catalog.drop_partition("analytics", "events", &values, false),
    );
    assert!(result.expect("drop partition"));
    assert_eq!(args.db_name, "@catalog#analytics");
    assert_eq!(args.table_name, "events");
    assert!(!args.delete_data);
}

#[tokio::test]
async fn scoped_partition_values_accept_string_literals() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partition = partition("analytics", "events", "2026-12-02");

    let catalog = client.catalog("catalog").expect("catalog handle");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionArgs, _>(
            listener,
            "get_partition",
            GetPartitionResult::success(partition),
        ),
        catalog.get_partition("analytics", "events", ["2026-12-02"]),
    );
    result.expect("get partition");
    assert_eq!(args.part_vals, vec!["2026-12-02".to_owned()]);
}

#[tokio::test]
async fn scoped_add_partitions_fills_an_omitted_batch_catalog() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let partitions = vec![
        partition("analytics", "events", "2026-12-02"),
        partition("analytics", "events", "2026-12-03"),
    ];

    let catalog = client.catalog("catalog").expect("catalog handle");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AddPartitionsArgs, _>(
            listener,
            "add_partitions",
            AddPartitionsResult::success(2),
        ),
        catalog.add_partitions(&partitions),
    );
    assert_eq!(result.expect("add partitions"), 2);
    assert_eq!(args.new_parts.len(), 2);
    for partition in args.new_parts.iter() {
        assert_eq!(partition.cat_name.as_deref(), Some("catalog"));
    }
}

#[tokio::test]
async fn scoped_batch_keeps_an_embedded_catalog_it_already_has() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let mut embedded = partition("analytics", "events", "2026-12-02");
    // Hive compares catalog identifiers case-insensitively, so the route accepts
    // this partition and the caller's own spelling is what goes on the wire.
    embedded.cat_name = Some("CATALOG".to_owned());

    let catalog = client.catalog("catalog").expect("catalog handle");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AddPartitionArgs, _>(
            listener,
            "add_partition",
            AddPartitionResult::success(embedded.clone()),
        ),
        catalog.add_partition(&embedded),
    );
    result.expect("add partition");
    assert_eq!(args.new_part.cat_name.as_deref(), Some("CATALOG"));
}

#[tokio::test]
async fn scoped_route_rejects_a_mismatched_partition_before_connecting() {
    let client = builder(&["thrift://127.0.0.1:19083"])
        .build()
        .expect("client");
    let mut partition = partition("analytics", "events", "2026-12-02");
    partition.cat_name = Some("other".to_owned());

    let error = client
        .catalog("catalog")
        .expect("catalog handle")
        .add_partition(&partition)
        .await
        .expect_err("a partition that names another catalog must be rejected");
    assert!(
        matches!(
            error.config_error(),
            Some(ConfigError::InvalidCatalogRoute { .. })
        ),
        "got {error}"
    );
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
    let catalog = client.catalog("catalog").expect("catalog handle");

    let (_args, error) = tokio::join!(
        serve_unknown_method::<GetCatalogsArgs>(listener, "get_catalogs"),
        catalog.get_partition("analytics", "events", &values),
    );
    assert!(
        error
            .expect_err("Hive 2.3 must reject the catalog")
            .is_unsupported(),
        "a non-default partition read must not skip the catalog capability probe"
    );
}

#[tokio::test]
async fn explicit_hive_catalog_is_qualified_on_a_modern_hms() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");

    let hive = client.catalog("hive").expect("catalog handle");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            GetPartitionNamesResult::success(Vec::new()),
        ),
        hive.get_partition_names("analytics", "events", -1),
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
    let hive = client.catalog("hive").expect("catalog handle");

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AddPartitionArgs, _>(
            listener,
            "add_partition",
            AddPartitionResult::success(partition.clone()),
        ),
        hive.add_partition(&partition),
    );
    result.expect("add partition");
    assert_eq!(args.new_part.cat_name.as_deref(), Some("hive"));
    assert_eq!(args.new_part.db_name, "analytics");
}

// Hive 2.3.7 uses field 1 for MetaException on get_partition_names.
// Hive 3.1.3 and 4.0.0 use field 2 for MetaException.
crate::wire::thrift_result! {
    struct Hive23PartitionNamesResult {
        success: Vec<String>,
        throws Hive23PartitionNamesError {
            1: Meta(MetaException),
        }
    }
}

#[tokio::test]
async fn partition_names_maps_hive_23_meta_exception() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let result =
        Hive23PartitionNamesResult::declared(Hive23PartitionNamesError::Meta(MetaException {
            message: "test authorization failure".to_owned(),
            unknown_fields: Default::default(),
        }));

    let (_, error) = tokio::join!(
        serve_business_then_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            result,
            ProbeReply::UnknownMethod,
        ),
        client.get_partition_names("analytics", "events", -1),
    );
    assert!(
        matches!(
            &error,
            Err(error) if matches!(
                error.server_error(),
                Some(crate::error::ServerError::MetaException { .. })
            )
        ),
        "expected Hive's MetaException, got {error:?}"
    );
}

fn modern_missing() -> ModernPartitionNamesResult {
    ModernPartitionNamesResult::declared(ModernPartitionNamesError::Missing(
        NoSuchObjectException {
            message: "Table analytics.events does not exist".to_owned(),
            unknown_fields: Default::default(),
        },
    ))
}

fn assert_missing(result: Result<Vec<String>, Error>) {
    let error = result.expect_err("expected NoSuchObjectException");
    let Some(crate::error::ServerError::NoSuchObjectException { message }) = error.server_error()
    else {
        panic!("expected NoSuchObjectException, got {error:?}");
    };
    assert_eq!(message, "Table analytics.events does not exist");
}

#[tokio::test]
async fn partition_names_cold_omitted_modern_field_one_probes_same_connection() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let (args, result) = tokio::join!(
        serve_business_then_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            modern_missing(),
            ProbeReply::Success,
        ),
        client.get_partition_names("analytics", "events", -1),
    );
    assert_eq!(args.db_name, "analytics");
    assert_missing(result);
}

#[tokio::test]
async fn partition_names_cold_omitted_modern_after_transport_failover() {
    let (first, first_uri) = bind().await;
    let (second, second_uri) = bind().await;
    let (third, third_uri) = bind().await;
    let client = builder(&[&first_uri, &second_uri, &third_uri])
        .build()
        .expect("client");
    let (_, args, result) = tokio::join!(
        async {
            let (stream, _) = first.accept().await.expect("accept first");
            let mut reader = BufReader::new(stream);
            let (header, _) = read_request::<_, GetPartitionNamesArgs>(&mut reader, config())
                .await
                .expect("decode first request");
            assert_eq!(header.method, "get_partition_names");
            // Close without a reply to force failover.
        },
        serve_business_then_probe::<GetPartitionNamesArgs, _>(
            second,
            "get_partition_names",
            modern_missing(),
            ProbeReply::Success,
        ),
        async {
            tokio::select! {
                result = client.get_partition_names("analytics", "events", -1) => result,
                _ = third.accept() => panic!("complete declared reply must end the failover loop"),
            }
        },
    );
    assert_eq!(args.db_name, "analytics");
    assert_missing(result);
}

#[tokio::test]
async fn partition_names_reuses_declared_probe_error_evidence() {
    use crate::client::rpc::catalog::GetCatalogsError;
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let (_, result) = tokio::join!(
        async {
            let (stream, _) = listener.accept().await.expect("accept connection");
            let mut reader = BufReader::new(stream);
            let (probe, _) = read_request::<_, GetCatalogsArgs>(&mut reader, config())
                .await
                .expect("decode explicit probe");
            assert_eq!(probe.method, "get_catalogs");
            let denied = GetCatalogsResult::declared(GetCatalogsError::Meta(MetaException {
                message: "catalog access denied".to_owned(),
                unknown_fields: Default::default(),
            }));
            write_response(
                reader.get_mut(),
                config(),
                "get_catalogs",
                probe.seqid,
                &denied,
            )
            .await
            .expect("write declared probe error");
            let (header, args) = read_request::<_, GetPartitionNamesArgs>(&mut reader, config())
                .await
                .expect("decode omitted partition names");
            assert_eq!(header.method, "get_partition_names");
            assert_eq!(args.db_name, "analytics");
            write_response(
                reader.get_mut(),
                config(),
                "get_partition_names",
                header.seqid,
                &modern_missing(),
            )
            .await
            .expect("write business reply");
            // The declared probe error proves the method exists, so no second
            // get_catalogs may be sent.
            let mut byte = [0u8; 1];
            match tokio::time::timeout(
                std::time::Duration::from_millis(300),
                reader.read(&mut byte),
            )
            .await
            {
                Err(_) | Ok(Ok(0)) => {}
                Ok(Ok(_)) => panic!("declared probe evidence must not be probed again"),
                Ok(Err(error)) => panic!("unexpected read error: {error}"),
            }
        },
        async {
            let explicit = client
                .catalog("archive")
                .expect("catalog handle")
                .get_partition_names("analytics", "events", -1)
                .await;
            assert!(
                matches!(
                    &explicit,
                    Err(error)
                        if matches!(
                            error.server_error(),
                            Some(crate::error::ServerError::MetaException { message })
                                if message == "catalog access denied"
                        )
                ),
                "{explicit:?}"
            );
            client.get_partition_names("analytics", "events", -1).await
        },
    );
    assert_missing(result);
}

#[tokio::test]
async fn partition_names_inconclusive_probe_preserves_field_and_message() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let (_, result) = tokio::join!(
        serve::<GetPartitionNamesArgs, _>(listener, "get_partition_names", modern_missing()),
        client.get_partition_names("analytics", "events", -1),
    );
    let error = result.expect_err("inconclusive field 1 must be caller-visible");
    let Some(crate::error::ServerError::Unknown { name, message }) = error.server_error() else {
        panic!("inconclusive field 1 must be caller-visible, got {error:?}");
    };
    assert!(name.contains("get_partition_names field 1"), "{name}");
    assert_eq!(message, "Table analytics.events does not exist");
}

#[tokio::test]
async fn partition_names_field_two_does_not_probe() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let field_two =
        ModernPartitionNamesResult::declared(ModernPartitionNamesError::Meta(MetaException {
            message: "partition listing failed".to_owned(),
            unknown_fields: Default::default(),
        }));
    let (args, result) = tokio::join!(
        serve_business_without_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            field_two,
        ),
        client.get_partition_names("analytics", "events", -1),
    );
    assert_eq!(args.db_name, "analytics");
    assert!(
        matches!(
            &result,
            Err(error)
                if matches!(
                    error.server_error(),
                    Some(crate::error::ServerError::MetaException { message })
                        if message == "partition listing failed"
                )
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn partition_names_success_does_not_probe() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let (_, result) = tokio::join!(
        serve_business_without_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            GetPartitionNamesResult::success(Vec::new()),
        ),
        client.get_partition_names("analytics", "events", -1),
    );
    assert_eq!(result.expect("empty names"), Vec::<String>::new());
}

#[tokio::test]
async fn partition_names_post_reply_probe_respects_deadline_without_replay() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri])
        .request_timeout(std::time::Duration::from_millis(150))
        .build()
        .expect("client");
    let (args, result) = tokio::join!(
        serve_business_then_stall_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            modern_missing(),
        ),
        client.get_partition_names("analytics", "events", -1),
    );
    assert_eq!(args.db_name, "analytics");
    assert!(
        matches!(
            &result,
            Err(error)
                if matches!(
                    error.server_error(),
                    Some(crate::error::ServerError::Unknown { message, .. })
                        if message == "Table analytics.events does not exist"
                )
        ),
        "an already-answered business reply must survive probe deadline expiry: {result:?}"
    );
}

#[tokio::test]
async fn implicit_add_batch_rejects_mixed_catalog_order() {
    for (first, second) in [(Some("archive"), None), (None, Some("archive"))] {
        let mut first_partition = partition("analytics", "events", "old");
        first_partition.cat_name = first.map(str::to_owned);
        let mut second_partition = partition("analytics", "events", "new");
        second_partition.cat_name = second.map(str::to_owned);
        let client = builder(&["thrift://127.0.0.1:1"]).build().expect("client");
        let error = client
            .add_partitions(&[first_partition, second_partition])
            .await
            .expect_err("mixed implicit catalogs must be rejected before connecting");
        assert!(
            matches!(
                error.config_error(),
                Some(ConfigError::InvalidPartitionBatch { .. })
            ),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn implicit_alter_batch_rejects_mixed_catalog_order() {
    for (first, second) in [(Some("archive"), None), (None, Some("archive"))] {
        let mut first_partition = partition("analytics", "events", "old");
        first_partition.cat_name = first.map(str::to_owned);
        let mut second_partition = partition("analytics", "events", "new");
        second_partition.cat_name = second.map(str::to_owned);
        let client = builder(&["thrift://127.0.0.1:1"]).build().expect("client");
        let error = client
            .alter_partitions("analytics", "events", &[first_partition, second_partition])
            .await
            .expect_err("mixed implicit catalogs must be rejected before connecting");
        assert!(
            matches!(
                error.config_error(),
                Some(ConfigError::InvalidPartitionBatch { .. })
            ),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn alter_partition_rejects_conflicting_table_identity() {
    let client = builder(&["thrift://127.0.0.1:1"]).build().expect("client");
    let from_other = partition("analytics", "other_events", "2026-12-02");
    let error = client
        .alter_partition("analytics", "events", &from_other)
        .await
        .expect_err("a mismatched partition identity must be rejected before connecting");
    assert!(
        matches!(
            error.config_error(),
            Some(ConfigError::InvalidPartitionBatch { .. })
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn alter_partition_rejects_conflicting_database_identity() {
    let client = builder(&["thrift://127.0.0.1:1"]).build().expect("client");
    let from_other = partition("other_analytics", "events", "2026-12-02");
    let error = client
        .alter_partition("analytics", "events", &from_other)
        .await
        .expect_err("a mismatched partition identity must be rejected before connecting");
    assert!(
        matches!(
            error.config_error(),
            Some(ConfigError::InvalidPartitionBatch { .. })
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn hive4_partition_fields_survive_get_mutate_alter() {
    let col_stats = [
        12, 0, 1, // struct statsDesc
        2, 0, 1, 0, // bool isTblLevel = false
        11, 0, 2, 0, 0, 0, 9, b'a', b'n', b'a', b'l', b'y', b't', b'i', b'c', b's', 11, 0, 3, 0, 0,
        0, 6, b'e', b'v', b'e', b'n', b't', b's', 0, // end statsDesc
        15, 0, 2, 12, 0, 0, 0, 0, // empty list<ColumnStatisticsObj>
        0, // end ColumnStatistics
    ];
    let file_metadata = [
        3, 0, 1, 1, // byte type
        3, 0, 2, 1, // byte version
        15, 0, 3, 11, 0, 0, 0, 1, // one binary entry
        0, 0, 0, 3, 0, 255, 1, // entry value
        0, // end FileMetadata
    ];
    let mut from_hive = partition("analytics", "events", "a");
    from_hive.cat_name = Some("archive".to_owned());
    from_hive.write_id = Some(-1);
    from_hive.is_stats_compliant = Some(false);
    from_hive
        .unknown_fields
        .insert(12, WireType::Struct, col_stats.to_vec())
        .unwrap();
    from_hive
        .unknown_fields
        .insert(13, WireType::Struct, file_metadata.to_vec())
        .unwrap();

    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let values = vec!["a".to_owned()];
    let archive = client.catalog("archive").expect("catalog handle");
    let (_, result) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionArgs, _>(
            listener,
            "get_partition",
            GetPartitionResult::success(from_hive),
        ),
        archive.get_partition("analytics", "events", &values),
    );
    let mut read = result.expect("get partition");
    read.parameters
        .insert("edited".to_owned(), "yes".to_owned());

    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AlterPartitionArgs, _>(
            listener,
            "alter_partition",
            AlterPartitionResult::empty(),
        ),
        client.alter_partition("analytics", "events", &read),
    );
    result.expect("alter partition");
    assert_eq!(args.db_name, "@archive#analytics");
    assert_eq!(args.new_part.cat_name.as_deref(), Some("archive"));
    assert_eq!(args.new_part.write_id, Some(-1));
    assert_eq!(args.new_part.is_stats_compliant, Some(false));
    assert_eq!(args.new_part.parameters.get("edited").unwrap(), "yes");
    assert_eq!(
        args.new_part.unknown_fields().get(12).unwrap().bytes(),
        col_stats
    );
    assert_eq!(
        args.new_part.unknown_fields().get(13).unwrap().bytes(),
        file_metadata
    );
}

crate::wire::thrift_result! {
    struct ModernPartitionNamesResult {
        success: Vec<String>,
        throws ModernPartitionNamesError {
            1: Missing(NoSuchObjectException),
            2: Meta(MetaException),
        }
    }
}

#[tokio::test]
async fn partition_names_modern_field_one_preserves_missing_table() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let result = ModernPartitionNamesResult::declared(ModernPartitionNamesError::Missing(
        NoSuchObjectException {
            message: "archive.analytics.events table not found".to_owned(),
            unknown_fields: Default::default(),
        },
    ));

    let archive = client.catalog("archive").expect("catalog handle");
    let (args, actual) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            result,
        ),
        archive.get_partition_names("analytics", "events", -1),
    );
    assert_eq!(args.db_name, "@archive#analytics");
    let error = actual.expect_err("expected NoSuchObjectException");
    let Some(crate::error::ServerError::NoSuchObjectException { message }) = error.server_error()
    else {
        panic!("expected NoSuchObjectException, got {error:?}");
    };
    assert_eq!(message, "archive.analytics.events table not found");
}

#[tokio::test]
async fn partition_names_modern_field_two_preserves_meta_exception() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let result =
        ModernPartitionNamesResult::declared(ModernPartitionNamesError::Meta(MetaException {
            message: "catalog backend failure".to_owned(),
            unknown_fields: Default::default(),
        }));

    let archive = client.catalog("archive").expect("catalog handle");
    let (_, actual) = tokio::join!(
        serve_after_catalog_probe::<GetPartitionNamesArgs, _>(
            listener,
            "get_partition_names",
            result,
        ),
        archive.get_partition_names("analytics", "events", -1),
    );
    let error = actual.expect_err("expected MetaException");
    let Some(crate::error::ServerError::MetaException { message }) = error.server_error() else {
        panic!("expected MetaException, got {error:?}");
    };
    assert_eq!(message, "catalog backend failure");
}

#[tokio::test]
async fn single_alter_accepts_hive_identifier_case() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let stored = partition("analytics", "events", "old");

    let (args, result) = tokio::join!(
        serve::<AlterPartitionArgs, _>(listener, "alter_partition", AlterPartitionResult::empty(),),
        client.alter_partition("Analytics", "Events", &stored),
    );
    result.expect("alter partition with case variants");
    assert!(args.new_part.db_name.eq_ignore_ascii_case("analytics"));
    assert!(args.new_part.table_name.eq_ignore_ascii_case("events"));
    assert_eq!(args.new_part.values, vec!["old".to_owned()]);
}

#[tokio::test]
async fn batch_alter_accepts_hive_identifier_case() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let stored = [
        partition("analytics", "events", "old"),
        partition("analytics", "events", "new"),
    ];

    let (args, result) = tokio::join!(
        serve::<AlterPartitionsArgs, _>(
            listener,
            "alter_partitions",
            AlterPartitionsResult::empty(),
        ),
        client.alter_partitions("Analytics", "Events", &stored),
    );
    result.expect("alter partitions with case variants");
    assert_eq!(args.new_parts.len(), 2);
    assert_eq!(args.new_parts[0].values, vec!["old".to_owned()]);
    assert_eq!(args.new_parts[1].values, vec!["new".to_owned()]);
}

#[tokio::test]
async fn within_batch_accepts_hive_identifier_case() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let batch = [
        partition("Analytics", "Events", "old"),
        partition("analytics", "events", "new"),
    ];

    let (args, result) = tokio::join!(
        serve::<AddPartitionsArgs, _>(listener, "add_partitions", AddPartitionsResult::success(2),),
        client.add_partitions(&batch),
    );
    assert_eq!(result.expect("add partitions with case variants"), 2);
    assert_eq!(args.new_parts[0].values, vec!["old".to_owned()]);
    assert_eq!(args.new_parts[1].values, vec!["new".to_owned()]);
}

#[tokio::test]
async fn batch_add_preserves_an_embedded_catalog_spelling() {
    let (listener, uri) = bind().await;
    let client = builder(&[&uri]).build().expect("client");
    let mut first = partition("analytics", "events", "old");
    first.cat_name = Some("Archive".to_owned());
    let mut second = partition("analytics", "events", "new");
    second.cat_name = Some("archive".to_owned());
    let batch = [first, second];

    let (args, result) = tokio::join!(
        serve_after_catalog_probe::<AddPartitionsArgs, _>(
            listener,
            "add_partitions",
            AddPartitionsResult::success(2),
        ),
        client.add_partitions(&batch),
    );
    assert_eq!(
        result.expect("add partitions with catalog case variants"),
        2
    );
    // Hive compares catalog identifiers case-insensitively, so the batch is
    // accepted, and the client encodes each partition as the caller wrote it
    // instead of copying the batch to stamp one spelling.
    assert_eq!(args.new_parts[0].cat_name.as_deref(), Some("Archive"));
    assert_eq!(args.new_parts[1].cat_name.as_deref(), Some("archive"));
}

#[tokio::test]
async fn batch_add_rejects_genuinely_distinct_catalogs() {
    let mut first = partition("analytics", "events", "old");
    first.cat_name = Some("archive".to_owned());
    let mut second = partition("analytics", "events", "new");
    second.cat_name = Some("other".to_owned());
    let client = builder(&["thrift://127.0.0.1:1"]).build().expect("client");
    let error = client
        .add_partitions(&[first, second])
        .await
        .expect_err("distinct catalogs must be rejected before connecting");
    assert!(
        matches!(
            error.config_error(),
            Some(ConfigError::InvalidPartitionBatch { .. })
        ),
        "{error:?}"
    );
}
