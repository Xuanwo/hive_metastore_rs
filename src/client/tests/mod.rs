//! Client execution-core tests.

#![allow(dead_code)]

mod cancel;
mod catalog_probe_review;
mod config;
mod contract;
mod deadline;
mod failover;
mod fake;
mod lifecycle;
mod models;
mod partition_rpc;
#[cfg(not(miri))]
mod property;
mod rpc;
mod sasl_combined;
mod sasl_stub;
mod send_stage;
mod wire_limits;

use std::time::Duration;

use crate::client::rpc::catalog::{
    CatalogRoute, GetCatalogsArgs, GetCatalogsResponse, GetCatalogsResult,
};
use crate::client::{Client, ClientBuilder, RpcSemantics};
use crate::error::Error;
use crate::transport::{Framing, TransportConfig};
use crate::wire::{Reply, ThriftValue, WireConfig, read_request, write_response};

use models::{EchoResult, TestArgs, VoidResult, args};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Serves the one-time `get_catalogs` probe and then the requested RPC on the
/// same pooled connection.
///
/// Every explicit-catalog RPC first proves catalog support on the connection
/// that serves it; these cases use this helper instead of a live Hive.
pub(crate) async fn serve_after_catalog_probe<Args, Res>(
    listener: tokio::net::TcpListener,
    method: &'static str,
    result: Res,
) -> Args
where
    Args: ThriftValue,
    Res: ThriftValue,
{
    use tokio::io::BufReader;

    let (stream, _) = listener.accept().await.expect("accept one connection");
    let mut reader = BufReader::new(stream);

    let (probe, _) = read_request::<_, GetCatalogsArgs>(&mut reader, WireConfig::default())
        .await
        .expect("decode catalog probe");
    assert_eq!(probe.method, "get_catalogs");
    write_response(
        reader.get_mut(),
        WireConfig::default(),
        "get_catalogs",
        probe.seqid,
        &GetCatalogsResult::success(GetCatalogsResponse {
            names: vec!["catalog".to_owned()],
            unknown_fields: Default::default(),
        }),
    )
    .await
    .expect("write catalog probe reply");

    let (header, request) = read_request::<_, Args>(&mut reader, WireConfig::default())
        .await
        .expect("decode request");
    assert_eq!(header.method, method);
    write_response(
        reader.get_mut(),
        WireConfig::default(),
        method,
        header.seqid,
        &result,
    )
    .await
    .expect("write reply");
    request
}

pub(crate) fn builder(uris: &[&str]) -> ClientBuilder {
    let mut builder = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .attempt_timeout(ATTEMPT_TIMEOUT)
        .request_timeout(REQUEST_TIMEOUT);
    for uri in uris {
        builder = builder.uri(*uri);
    }
    builder
}

pub(crate) fn framed_transport() -> TransportConfig {
    TransportConfig::builder()
        .framing(Framing::Framed)
        .build()
        .expect("framed transport")
}

pub(crate) async fn echo(client: &Client, text: &str) -> Result<String, Error> {
    let reply = client
        .execute::<TestArgs, EchoResult>("echo", &args(text), RpcSemantics::ReadOnly)
        .await?;
    match reply {
        Reply::Success(text) => Ok(text),
        Reply::Declared(_) => panic!("echo returned an unexpected declared exception"),
    }
}

pub(crate) async fn echo_routed(
    client: &Client,
    catalog: &str,
    text: &str,
) -> Result<String, Error> {
    let reply = client
        .execute_routed::<TestArgs, EchoResult>(
            CatalogRoute::Explicit(catalog),
            "test routed echo",
            "echo",
            &args(text),
            RpcSemantics::ReadOnly,
        )
        .await?;
    match reply {
        Reply::Success(text) => Ok(text),
        Reply::Declared(_) => panic!("echo returned an unexpected declared exception"),
    }
}

pub(crate) async fn write_routed(
    client: &Client,
    catalog: &str,
    method: &str,
    text: &str,
) -> Result<(), Error> {
    let reply = client
        .execute_routed::<TestArgs, VoidResult>(
            CatalogRoute::Explicit(catalog),
            "test routed write",
            method,
            &args(text),
            RpcSemantics::Mutating,
        )
        .await?;
    match reply {
        Reply::Success(()) => Ok(()),
        Reply::Declared(_) => panic!("{method} returned an unexpected declared exception"),
    }
}

pub(crate) async fn write_once(client: &Client, text: &str) -> Result<(), Error> {
    write_method(client, "write_once", text).await
}

pub(crate) async fn lock(client: &Client, text: &str) -> Result<(), Error> {
    write_method(client, "lock", text).await
}

async fn write_method(client: &Client, method: &str, text: &str) -> Result<(), Error> {
    let reply = client
        .execute::<TestArgs, VoidResult>(method, &args(text), RpcSemantics::Mutating)
        .await?;
    match reply {
        Reply::Success(()) => Ok(()),
        Reply::Declared(_) => panic!("{method} returned an unexpected declared exception"),
    }
}
