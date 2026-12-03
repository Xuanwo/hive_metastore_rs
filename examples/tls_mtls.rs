//! TLS and optional mTLS against a live Hive Metastore.
//!
//! The `tls` feature is required:
//!
//! ```bash
//! HIVE_METASTORE_URI=thrift://hms.example.com:9083 \
//! HIVE_TLS_CA=ca.der \
//! HIVE_TLS_CERT=client.der \
//! HIVE_TLS_KEY=client-key.der \
//!     cargo run --example tls_mtls --features tls
//! ```
//!
//! `HIVE_TLS_CERT` and `HIVE_TLS_KEY` are optional. When both are set, the
//! example configures mTLS. All inputs are DER-encoded; the key must be
//! PKCS#8. The example uses the `ring` provider, which is a dev-dependency of
//! this repository. rustls deprecated that provider in 0.23.48 because *ring*
//! has no post-quantum key exchange; the example accepts that classical-only
//! limit. Applications should choose the provider they already ship.

use std::env;
use std::sync::Arc;

use hive_metastore::Client;
use hive_metastore::transport::{ClientIdentity, TlsConfig, TransportConfig};
use rustls::crypto::ring;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

fn read_der(name: &str) -> Result<CertificateDer<'static>, Box<dyn std::error::Error>> {
    let path = env::var(name).map_err(|_| format!("set {name} to a DER certificate path"))?;
    Ok(CertificateDer::from(std::fs::read(path)?))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let uri =
        env::var("HIVE_METASTORE_URI").unwrap_or_else(|_| "thrift://127.0.0.1:9083".to_owned());

    // rustls deprecated the `ring` provider in 0.23.48 because *ring* has no
    // post-quantum key exchange. The example keeps `ring` as its explicit,
    // classical-only application choice.
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let mut tls = TlsConfig::new()
        .with_root_certificate(read_der("HIVE_TLS_CA")?)
        .with_crypto_provider(provider);

    if env::var_os("HIVE_TLS_CERT").is_some() || env::var_os("HIVE_TLS_KEY").is_some() {
        let chain = read_der("HIVE_TLS_CERT")?;
        let key_path =
            env::var("HIVE_TLS_KEY").map_err(|_| "set HIVE_TLS_KEY to a PKCS#8 key path")?;
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(std::fs::read(key_path)?));
        tls = tls.with_client_identity(ClientIdentity::new(vec![chain], key));
    }

    let transport = TransportConfig::builder().tls(tls).build()?;
    let client = Client::builder().uri(uri).transport(transport).build()?;

    let databases = client.get_all_databases().await?;
    println!(
        "TLS connection established; {} databases visible",
        databases.len()
    );
    Ok(())
}
