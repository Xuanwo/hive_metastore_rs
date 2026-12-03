//! Shared L3 behavior-test harness.
//!
//! This file is included by behavior integration-test targets with
//! `#[path = "behavior/harness.rs"] mod harness;`. It has no test functions of
//! its own.
//!
//! The harness is environment driven:
//!
//! - `HMS_TEST_URI`: HMS Thrift endpoint, for example
//!   `thrift://127.0.0.1:19083`.
//! - `HMS_TEST_HIVE_VERSION`: server version, for example `3.1.3` or `4.0.0`.
//! - `HMS_TEST_TRANSPORT`: `buffered` (default) or `framed`; must match the
//!   server's `hive.metastore.thrift.framed.transport.enabled` setting.
//! - `HMS_TEST_CAPABILITIES`: comma-separated capabilities the caller declares
//!   for this server. A declared capability the server cannot actually
//!   exercise fails immediately instead of skipping.
//! - `HMS_TEST_REQUIRE`: when set, a missing `HMS_TEST_URI` fails instead of
//!   skipping. CI sets this.
//! - `HMS_TEST_JAVA_CONTAINER`, `HMS_TEST_JAVA_URI`, and
//!   `HMS_TEST_JAVA_CLASSES`: optional Java cross-client runner inside the
//!   Hive container.

#![allow(dead_code)]

use std::env;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hive_metastore::model::Database;
use hive_metastore::transport::{Framing, TransportConfig};
use hive_metastore::{Client, DropDatabaseOptions, Error};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Behavior-test configuration read from the environment.
#[derive(Clone, Debug)]
pub struct Config {
    pub uri: String,
    pub hive_version: String,
    pub hive_major: u32,
    pub hive_minor: u32,
    pub hive_patch: u32,
    pub transport: Framing,
    pub declared_capabilities: Vec<String>,
    pub capabilities: Vec<String>,
    pub require: bool,
    /// The requested runner scope: `full`, `core`, or `default_catalog`.
    pub scope: String,
    /// The configured non-`hive` default catalog, when the fixture sets one.
    pub default_catalog: Option<String>,
    java_container: Option<String>,
    java_uri: Option<String>,
    java_classes: String,
}

impl Config {
    /// Reads the environment.
    ///
    /// Returns `None` only when no endpoint is configured and the run is not
    /// required. An endpoint without a Hive version is always an error.
    pub fn from_env() -> Option<Self> {
        let require = env_bool("HMS_TEST_REQUIRE");
        let scope = env::var("HMS_TEST_SCOPE").unwrap_or_else(|_| "full".to_owned());
        let Some(uri) = env::var("HMS_TEST_URI")
            .ok()
            .filter(|value| !value.is_empty())
        else {
            if require {
                panic!(
                    "HMS_TEST_REQUIRE is set but HMS_TEST_URI is missing; \
                     the behavior job cannot silently skip"
                );
            }
            eprintln!("skipping L3 behavior tests: HMS_TEST_URI is not set");
            return None;
        };

        let hive_version = env::var("HMS_TEST_HIVE_VERSION")
            .unwrap_or_else(|_| panic!("HMS_TEST_URI is set but HMS_TEST_HIVE_VERSION is missing"));
        let (hive_major, hive_minor, hive_patch) = parse_hive_version(&hive_version);
        let transport = match env::var("HMS_TEST_TRANSPORT").as_deref() {
            Ok("framed") => Framing::Framed,
            Ok("buffered") | Ok("") | Err(_) => Framing::Buffered,
            Ok(other) => panic!("unsupported HMS_TEST_TRANSPORT {other:?}; use buffered or framed"),
        };
        let declared_capabilities = env::var("HMS_TEST_CAPABILITIES")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();

        let java_container = env::var("HMS_TEST_JAVA_CONTAINER")
            .ok()
            .filter(|value| !value.is_empty());
        let java_uri = env::var("HMS_TEST_JAVA_URI")
            .ok()
            .filter(|value| !value.is_empty());
        let java_classes = env::var("HMS_TEST_JAVA_CLASSES")
            .unwrap_or_else(|_| "/tmp/hms-behavior-classes".to_owned());
        let default_catalog = env::var("HMS_TEST_DEFAULT_CATALOG")
            .ok()
            .filter(|value| !value.is_empty());

        let mut capabilities = vec![
            "database_crud".to_owned(),
            "table_crud".to_owned(),
            "get_table_req".to_owned(),
            "get_table_objects_by_name".to_owned(),
            "partition_crud".to_owned(),
            match transport {
                Framing::Buffered => "buffered".to_owned(),
                Framing::Framed => "framed".to_owned(),
                _ => unreachable!("behavior transport is validated above"),
            },
        ];
        if hive_major >= 4 {
            capabilities.push("conditional_alter".to_owned());
        }
        if supports_catalogs(hive_major, hive_minor, hive_patch) {
            capabilities.push("catalog_crud".to_owned());
        } else {
            capabilities.push("catalog_unsupported".to_owned());
        }
        capabilities.push("transaction_lifecycle".to_owned());
        if java_container.is_some() && java_uri.is_some() {
            capabilities.push("java_cross_client".to_owned());
        }
        if env::var("HMS_TEST_LOCK_TIMEOUT_SECS").is_ok() {
            capabilities.push("lock_heartbeat".to_owned());
        }

        for declared in &declared_capabilities {
            if !capabilities.contains(declared) {
                panic!(
                    "HMS_TEST_CAPABILITIES declares {declared:?}, but Hive {hive_version} over \
                     {transport:?} provides only {capabilities:?}; refusing to skip a declared \
                     behavior capability"
                );
            }
        }

        Some(Self {
            uri,
            hive_version,
            hive_major,
            hive_minor,
            hive_patch,
            transport,
            declared_capabilities,
            capabilities,
            require,
            scope,
            default_catalog,
            java_container,
            java_uri,
            java_classes,
        })
    }

    /// Builds a client matched to the declared server configuration.
    pub fn client(&self) -> Client {
        let transport = TransportConfig::builder()
            .framing(self.transport)
            .build()
            .expect("behavior transport configuration");
        Client::builder()
            .uri(&self.uri)
            .transport(transport)
            .connect_timeout(Duration::from_secs(10))
            .attempt_timeout(Duration::from_secs(60))
            .request_timeout(Duration::from_secs(120))
            .build()
            .expect("behavior client")
    }

    /// Returns `true` when this server exposes the named capability.
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|value| value == capability)
    }

    /// Returns `true` when the server implements catalog RPCs and
    /// catalog-qualified database names (Hive 3.1.3 and later).
    pub fn supports_catalogs(&self) -> bool {
        supports_catalogs(self.hive_major, self.hive_minor, self.hive_patch)
    }

    /// Fails when the server cannot exercise `capability`.
    ///
    /// In a required CI run this is a hard failure. A local run without
    /// `HMS_TEST_REQUIRE` returns `false` so the caller can skip one scenario.
    pub fn require_capability(&self, capability: &str) -> bool {
        if self.has_capability(capability) {
            return true;
        }
        if self.require {
            panic!(
                "behavior capability {capability:?} is unavailable on Hive {} over {:?}",
                self.hive_version, self.transport
            );
        }
        eprintln!(
            "skipping behavior capability {capability:?} on Hive {} over {:?}",
            self.hive_version, self.transport
        );
        false
    }

    fn java_container(&self) -> Option<(&str, &str, &str)> {
        let container = self.java_container.as_deref()?;
        let uri = self.java_uri.as_deref()?;
        Some((container, uri, &self.java_classes))
    }
}

fn env_bool(name: &str) -> bool {
    matches!(
        env::var(name).as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes") | Ok("YES")
    )
}

fn parse_hive_version(version: &str) -> (u32, u32, u32) {
    let mut parts = version.split('.');
    let major = parts
        .next()
        .and_then(|part| part.parse().ok())
        .unwrap_or_else(|| panic!("invalid HMS_TEST_HIVE_VERSION {version:?}"));
    let minor = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

fn supports_catalogs(major: u32, minor: u32, patch: u32) -> bool {
    (major, minor, patch) >= (3, 1, 3)
}

/// Returns a unique, Hive-safe identifier for this process and call.
pub fn unique_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("hmrs_{prefix}_{}_{nanos:x}_{counter}", std::process::id())
}

/// A unique database with best-effort cleanup.
pub struct TestDatabase {
    client: Client,
    name: String,
    cleaned: bool,
}

impl TestDatabase {
    /// Creates a unique database.
    pub async fn create(config: &Config, prefix: &str) -> Result<Self, Error> {
        let client = config.client();
        let name = unique_name(prefix);
        let database = Database::builder(name.clone())
            .description("created by hive_metastore L3 behavior tests")
            .location_uri(format!("file:/tmp/hive_metastore_rs/{name}"))
            .parameter("hmrs.behavior", "true")
            .build();
        client.create_database(&database).await?;
        Ok(Self {
            client,
            name,
            cleaned: false,
        })
    }

    /// Returns the database name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns a client connected to the same server.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Drops the database and all remaining tables.
    pub async fn cleanup(mut self) -> Result<(), Error> {
        self.cleaned = true;
        self.client
            .drop_database(&self.name, DropDatabaseOptions::new().cascade(true))
            .await
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        if self.cleaned {
            return;
        }
        let client = self.client.clone();
        let name = self.name.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = client
                    .drop_database(&name, DropDatabaseOptions::new().cascade(true))
                    .await;
            });
        }
    }
}

/// Java cross-client helper.
pub mod java {
    use std::process::Command;

    use super::Config;

    /// Runs one Java operation inside the Hive container.
    pub async fn run(
        config: &Config,
        operation: &str,
        database: &str,
        table: &str,
    ) -> Result<String, String> {
        let Some((container, uri, classes)) = config.java_container() else {
            return Err("no Java cross-client container configured".to_owned());
        };
        let container = container.to_owned();
        let uri = uri.to_owned();
        let classes = classes.to_owned();
        let operation = operation.to_owned();
        let database = database.to_owned();
        let table = table.to_owned();

        let framed = matches!(config.transport, hive_metastore::transport::Framing::Framed);
        tokio::task::spawn_blocking(move || {
            let mut command = Command::new("docker");
            command.args([
                "exec",
                &container,
                "java",
                "-cp",
                &format!(
                    "{classes}:/opt/hive/lib/*:/opt/hive/conf:/opt/hadoop/share/hadoop/common/*:/opt/hadoop/share/hadoop/common/lib/*:/opt/hadoop/share/hadoop/hdfs/*:/opt/hadoop/share/hadoop/hdfs/lib/*:/opt/hadoop/share/hadoop/mapreduce/*:/opt/hadoop/share/hadoop/mapreduce/lib/*:/opt/hadoop/share/hadoop/yarn/*:/opt/hadoop/share/hadoop/yarn/lib/*"
                ),
            ]);
            if framed {
                command.arg("-Dhive.metastore.thrift.framed.transport.enabled=true");
            }
            let output = command
                .args([
                    "HmsCrossClient",
                    &uri,
                    &operation,
                    &database,
                    &table,
                ])
                .output()
                .map_err(|error| format!("run Java cross-client helper: {error}"))?;
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            if output.status.success() {
                Ok(stdout)
            } else {
                Err(format!(
                    "Java cross-client {operation} failed with {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
                    output.status
                ))
            }
        })
        .await
        .map_err(|error| format!("Java cross-client task failed: {error}"))?
    }

    /// Java writes a populated Database and Table.
    pub async fn write(config: &Config, database: &str, table: &str) -> Result<String, String> {
        run(config, "write", database, table).await
    }

    /// Java verifies the Database and Table after a Rust mutation.
    pub async fn verify(config: &Config, database: &str, table: &str) -> Result<String, String> {
        run(config, "verify", database, table).await
    }
}
