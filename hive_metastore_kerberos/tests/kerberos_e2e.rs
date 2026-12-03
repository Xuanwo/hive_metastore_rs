//! L4 end-to-end tests against a real MIT KDC and SASL-enabled HMS.
//!
//! `tests/kerberos/run.sh` starts the Compose stack and sets:
//!
//! - `HMS_KERBEROS_URI`: the metastore endpoint under test
//! - `HMS_KERBEROS_QOP`: the server's configured protection (`auth`,
//!   `auth-int`, or `auth-conf`)
//! - `HMS_KERBEROS_KEYTAB` and `HMS_KERBEROS_KEYTAB_PRINCIPAL`: a disposable
//!   client keytab
//! - `HMS_KERBEROS_CCACHE`: a file ccache created with `kinit`
//! - `KRB5_CONFIG`: the Kerberos client configuration
//! - `HMS_KERBEROS_REQUIRE=1` in CI: missing configuration is a failure, not
//!   a skip
//!
//! The tests run once per security layer. The server advertises exactly the
//! layer from `hadoop.rpc.protection`, so a successful round trip proves the
//! negotiated layer, and the direct `SaslTransport` assertion checks which
//! layer the client selected.

use std::env;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hive_metastore::error::AuthErrorKind;
use hive_metastore::model::{Database, FieldSchema, SerDeInfo, StorageDescriptor, Table};
use hive_metastore::sasl::{Qop, QopPolicy, SaslConfig, SaslTransport};
use hive_metastore::transport::{AuthMode, TransportConfig};
use hive_metastore::{Client, DropDatabaseOptions, Error};
use hive_metastore_kerberos::{KerberosCredential, KerberosMechanism};

struct Config {
    uri: String,
    expected: Qop,
    keytab: Option<String>,
    keytab_principal: Option<String>,
    ccache: Option<String>,
}

impl Config {
    fn from_env() -> Option<Self> {
        let uri = env::var("HMS_KERBEROS_URI").ok().filter(|v| !v.is_empty());
        let Some(uri) = uri else {
            assert!(
                !env_bool("HMS_KERBEROS_REQUIRE"),
                "HMS_KERBEROS_REQUIRE is set but HMS_KERBEROS_URI is missing"
            );
            eprintln!("skipping L4 Kerberos tests: HMS_KERBEROS_URI is not set");
            return None;
        };
        let expected = match env::var("HMS_KERBEROS_QOP").as_deref() {
            Ok("auth") => Qop::Auth,
            Ok("auth-int") => Qop::AuthInt,
            Ok("auth-conf") => Qop::AuthConf,
            other => panic!("HMS_KERBEROS_QOP must be auth, auth-int, or auth-conf, got {other:?}"),
        };
        let keytab = env::var("HMS_KERBEROS_KEYTAB")
            .ok()
            .filter(|v| !v.is_empty());
        let keytab_principal = env::var("HMS_KERBEROS_KEYTAB_PRINCIPAL")
            .ok()
            .filter(|v| !v.is_empty());
        assert_eq!(
            keytab.is_some(),
            keytab_principal.is_some(),
            "HMS_KERBEROS_KEYTAB and HMS_KERBEROS_KEYTAB_PRINCIPAL must be set together"
        );
        let ccache = env::var("HMS_KERBEROS_CCACHE")
            .ok()
            .filter(|v| !v.is_empty());
        if env_bool("HMS_KERBEROS_REQUIRE") {
            assert!(keytab.is_some(), "the required run needs a client keytab");
            assert!(ccache.is_some(), "the required run needs a file ccache");
        }
        Some(Self {
            uri,
            expected,
            keytab,
            keytab_principal,
            ccache,
        })
    }

    fn keytab_mechanism(&self) -> Option<KerberosMechanism> {
        let (path, principal) = match (&self.keytab, &self.keytab_principal) {
            (Some(path), Some(principal)) => (path, principal),
            _ => return None,
        };
        Some(
            KerberosMechanism::new()
                .with_service_principal("hive/_HOST@EXAMPLE.COM")
                .with_credential(KerberosCredential::keytab(path, principal)),
        )
    }

    fn ccache_mechanism(&self) -> Option<KerberosMechanism> {
        let ccache = self.ccache.as_ref()?;
        Some(
            KerberosMechanism::new()
                .with_service_principal("hive/_HOST@EXAMPLE.COM")
                .with_credential(KerberosCredential::cache_file(ccache)),
        )
    }

    fn tls_free_transport(&self) -> TransportConfig {
        TransportConfig::builder()
            .auth(AuthMode::Sasl)
            .build()
            .expect("SASL transport configuration")
    }

    fn client(&self, mechanism: KerberosMechanism) -> Client {
        self.client_with_qop(mechanism, QopPolicy::AtLeast(self.expected))
    }

    fn client_with_qop(&self, mechanism: KerberosMechanism, qop_policy: QopPolicy) -> Client {
        Client::builder()
            .uri(&self.uri)
            .sasl(SaslConfig::new(mechanism).with_qop_policy(qop_policy))
            .connect_timeout(Duration::from_secs(30))
            .attempt_timeout(Duration::from_secs(30))
            .request_timeout(Duration::from_secs(60))
            .build()
            .expect("client")
    }
}

fn env_bool(name: &str) -> bool {
    matches!(env::var(name).as_deref(), Ok("1" | "true" | "TRUE"))
}

fn endpoint(uri: &str) -> (&str, u16) {
    let authority = uri
        .strip_prefix("thrift://")
        .expect("HMS_KERBEROS_URI must use thrift://");
    let (host, port) = authority
        .rsplit_once(':')
        .expect("HMS_KERBEROS_URI must include a port");
    (host, port.parse().expect("valid port"))
}

static NAME_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let counter = NAME_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{}_{nanos}_{counter}", std::process::id())
}

fn simple_table(db: &str, table: &str) -> Table {
    Table::builder(db, table)
        .owner("hive_metastore_kerberos")
        .sd(StorageDescriptor::builder()
            .columns(vec![
                FieldSchema::new("id", "bigint"),
                FieldSchema::new("data", "string"),
            ])
            .location(format!("file:/tmp/hive_metastore_kerberos/{db}/{table}"))
            .input_format("org.apache.hadoop.mapred.TextInputFormat")
            .output_format("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat")
            .serde_info(SerDeInfo::new(
                "hive_metastore_kerberos",
                "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
            ))
            .build())
        .table_type("EXTERNAL_TABLE")
        .build()
}

async fn assert_round_trip(config: &Config, mechanism: KerberosMechanism, suffix: &str) {
    let client = config.client(mechanism);
    // Hive 3 opens its listener only after the metastore handler is ready; a
    // small retry still makes the suite robust on a loaded CI runner.
    let mut last_error = None;
    for _ in 0..30 {
        match client.get_all_databases().await {
            Ok(_) => {
                last_error = None;
                break;
            }
            Err(error) if retryable(&error) => {
                last_error = Some(error);
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(error) => panic!("{suffix}: first RPC failed: {error}"),
        }
    }
    if let Some(error) = last_error {
        panic!("{suffix}: metastore did not become ready: {error}");
    }

    let database_name = unique_name(&format!("hmrs_krb_{suffix}"));
    let table_name = "events";
    client
        .create_database(
            &Database::builder(&database_name)
                .location_uri(format!("file:/tmp/hive_metastore_kerberos/{database_name}"))
                .build(),
        )
        .await
        .unwrap_or_else(|error| panic!("{suffix}: create database: {error}"));
    client
        .create_table(&simple_table(&database_name, table_name))
        .await
        .unwrap_or_else(|error| panic!("{suffix}: create table: {error}"));

    let database = client
        .get_database(&database_name)
        .await
        .unwrap_or_else(|error| panic!("{suffix}: get database: {error}"));
    assert_eq!(database.name, database_name);

    let table = client
        .get_table(&database_name, table_name)
        .await
        .unwrap_or_else(|error| panic!("{suffix}: get table: {error}"));
    assert_eq!(table.table_name, table_name);
    assert_eq!(table.sd.columns.len(), 2);

    let tables = client
        .get_all_tables(&database_name)
        .await
        .unwrap_or_else(|error| panic!("{suffix}: list tables: {error}"));
    assert_eq!(tables, vec![table_name.to_owned()]);

    client
        .drop_table(&database_name, table_name, true)
        .await
        .unwrap_or_else(|error| panic!("{suffix}: drop table: {error}"));
    client
        .drop_database(
            &database_name,
            DropDatabaseOptions::new().delete_data(true).cascade(true),
        )
        .await
        .unwrap_or_else(|error| panic!("{suffix}: drop database: {error}"));
}

fn retryable(error: &Error) -> bool {
    error.is_transport() || error.is_timeout()
}

/// Runs one RPC, retrying while the freshly started server is not ready yet.
async fn loop_rpc(client: &Client) -> Error {
    for _ in 0..30 {
        match client.get_all_databases().await {
            Ok(_) => panic!("the RPC was expected to fail"),
            Err(error) if retryable(&error) => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(error) => return error,
        }
    }
    panic!("the metastore did not become ready");
}

/// Performs the SASL handshake, retrying transport-level startup failures.
async fn loop_handshake(
    config: &Config,
    host: &str,
    port: u16,
    mechanism: KerberosMechanism,
) -> SaslTransport {
    let mut attempts = 0;
    loop {
        attempts += 1;
        let sasl =
            SaslConfig::new(mechanism.clone()).with_qop_policy(QopPolicy::AtLeast(config.expected));
        match SaslTransport::connect(&config.tls_free_transport(), host, port, &sasl).await {
            Ok(transport) => return transport,
            Err(error) if retryable(&error) && attempts < 30 => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(error) => panic!("SASL handshake: {error}"),
        }
    }
}

#[tokio::test]
async fn keytab_negotiates_the_configured_layer_and_runs_rpcs() {
    let Some(config) = Config::from_env() else {
        return;
    };
    let Some(mechanism) = config.keytab_mechanism() else {
        return;
    };
    assert_round_trip(&config, mechanism, "keytab").await;
}

#[tokio::test]
async fn explicit_ccache_negotiates_the_configured_layer_and_runs_rpcs() {
    let Some(config) = Config::from_env() else {
        return;
    };
    let Some(mechanism) = config.ccache_mechanism() else {
        return;
    };
    assert_round_trip(&config, mechanism, "ccache").await;
}

#[tokio::test]
async fn default_service_principal_uses_the_configured_realm() {
    let Some(config) = Config::from_env() else {
        return;
    };
    let Some(ccache) = config.ccache.as_ref() else {
        return;
    };
    // No explicit realm: `hive/_HOST` is completed with the default realm
    // from the Kerberos configuration.
    let mechanism =
        KerberosMechanism::new().with_credential(KerberosCredential::cache_file(ccache));
    assert_round_trip(&config, mechanism, "default_realm").await;
}

#[tokio::test]
async fn sasl_transport_reports_the_servers_layer() {
    let Some(config) = Config::from_env() else {
        return;
    };
    let Some(mechanism) = config
        .keytab_mechanism()
        .or_else(|| config.ccache_mechanism())
    else {
        return;
    };
    let (host, port) = endpoint(&config.uri);
    let transport = loop_handshake(&config, host, port, mechanism).await;
    assert_eq!(transport.mechanism_name(), "GSSAPI");
    assert_eq!(
        transport.qop(),
        config.expected,
        "the server advertises only its configured hadoop.rpc.protection layer"
    );
}

#[tokio::test]
async fn protected_application_records_respect_the_advertised_boundary() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.expected == Qop::Auth {
        // Authentication-only connections do not wrap records; the
        // config-level message limits apply instead.
        return;
    }
    let Some(mechanism) = config
        .keytab_mechanism()
        .or_else(|| config.ccache_mechanism())
    else {
        return;
    };
    let (host, port) = endpoint(&config.uri);
    let mut transport = loop_handshake(&config, host, port, mechanism).await;
    let limit = transport.limits().max_outgoing_plaintext();
    assert!(
        limit > 1024,
        "the negotiated application record limit {limit} is implausibly small"
    );

    // The payload is intentionally not a valid Thrift message: only the
    // record-protection boundary is under test, not the RPC handler. A record
    // at the negotiated plaintext limit must wrap to at most the server's
    // advertised protected buffer; encryption overhead for auth-conf makes
    // this strictly tighter than the integrity-only negotiation limit.
    let at_boundary = vec![0u8; limit];
    transport
        .send_message(&at_boundary)
        .await
        .expect("an at-boundary protected record must be sent");

    let over_boundary = vec![0u8; limit + 1];
    let error = transport
        .send_message(&over_boundary)
        .await
        .expect_err("an over-boundary protected record must be rejected");
    assert!(
        !error.may_have_sent(),
        "the over-boundary rejection must happen before any byte is written"
    );
}

#[tokio::test]
async fn a_stronger_minimum_qop_is_rejected_before_any_rpc() {
    let Some(config) = Config::from_env() else {
        return;
    };
    if config.expected != Qop::Auth {
        return;
    }
    let Some(ccache) = config.ccache.as_ref() else {
        return;
    };
    let mechanism = KerberosMechanism::new()
        .with_service_principal("hive/_HOST@EXAMPLE.COM")
        .with_credential(KerberosCredential::cache_file(ccache));
    let client = config.client_with_qop(mechanism, QopPolicy::AtLeast(Qop::AuthInt));
    let error = loop_rpc(&client).await;
    assert!(
        matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::QualityOfProtection
        ),
        "expected a minimum-QOP rejection, got {error}"
    );
}

#[tokio::test]
async fn invalid_keytab_principal_is_rejected() {
    let Some(config) = Config::from_env() else {
        return;
    };
    let Some(keytab) = config.keytab.as_ref() else {
        return;
    };
    let mechanism = KerberosMechanism::new()
        .with_service_principal("hive/_HOST@EXAMPLE.COM")
        .with_credential(KerberosCredential::keytab(
            keytab,
            "missing-client@EXAMPLE.COM",
        ));
    let client = config.client(mechanism);
    let error = client.get_all_databases().await.unwrap_err();
    assert!(
        matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Identity
        ),
        "expected a credential rejection, got {error}"
    );
}

#[tokio::test]
async fn missing_ccache_is_rejected() {
    let Some(config) = Config::from_env() else {
        return;
    };
    let mechanism = KerberosMechanism::new()
        .with_service_principal("hive/_HOST@EXAMPLE.COM")
        .with_credential(KerberosCredential::cache_file(
            "/nonexistent/hive_metastore_kerberos/ccache",
        ));
    let client = config.client(mechanism);
    let error = client.get_all_databases().await.unwrap_err();
    assert!(
        matches!(
            error.auth_error(),
            Some(auth) if auth.kind() == AuthErrorKind::Identity
        ),
        "expected a credential rejection, got {error}"
    );
}
