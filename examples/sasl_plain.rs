//! SASL `PLAIN` authentication with an explicit plaintext decision.
//!
//! ```bash
//! HIVE_METASTORE_URI=thrift://127.0.0.1:9083 \
//! HIVE_SASL_USER=alice \
//! HIVE_SASL_PASSWORD=secret \
//! HIVE_ALLOW_PLAINTEXT=1 \
//!     cargo run --example sasl_plain
//! ```
//!
//! `PLAIN` sends credentials that the peer can read. Production connections
//! must use TLS. This example enables TLS when `HIVE_TLS_CA` is set, and
//! otherwise requires the exact value `HIVE_ALLOW_PLAINTEXT=1` so the unsafe
//! choice is explicit. Values such as `0`, `true`, or an empty string do not
//! opt in. The TLS branch is compiled only with the `tls` feature.

use std::env;
use std::error::Error;

use hive_metastore::Client;
use hive_metastore::sasl::{PlainMechanism, SaslConfig};
use hive_metastore::transport::TransportConfig;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let uri =
        env::var("HIVE_METASTORE_URI").unwrap_or_else(|_| "thrift://127.0.0.1:9083".to_owned());
    let user = env::var("HIVE_SASL_USER").unwrap_or_else(|_| "alice".to_owned());
    let password = env::var("HIVE_SASL_PASSWORD").unwrap_or_else(|_| "secret".to_owned());

    let plain = PlainMechanism::new(user, password);

    #[cfg(feature = "tls")]
    let (plain, transport) = {
        use std::sync::Arc;

        use hive_metastore::transport::TlsConfig;
        use rustls::crypto::ring;
        use rustls::pki_types::CertificateDer;

        let mut plain = plain;
        let mut transport = TransportConfig::builder();
        if let Some(ca) = env::var_os("HIVE_TLS_CA").filter(|value| !value.is_empty()) {
            let ca = CertificateDer::from(std::fs::read(ca)?);
            #[allow(deprecated)] // *ring* has no post-quantum key exchange.
            let provider = Arc::new(ring::default_provider());
            let tls = TlsConfig::new()
                .with_root_certificate(ca)
                .with_crypto_provider(provider);
            transport = transport.tls(tls);
        } else if !plaintext_opt_in() {
            return Err(
                "PLAIN without TLS requires HIVE_ALLOW_PLAINTEXT=1 exactly; \
                        set HIVE_TLS_CA to use TLS instead"
                    .into(),
            );
        } else {
            plain = plain.with_allow_plaintext_credentials(true);
        }
        (plain, transport)
    };

    #[cfg(not(feature = "tls"))]
    let (plain, transport) = {
        let mut plain = plain;
        if !plaintext_opt_in() {
            return Err(
                "PLAIN without TLS requires HIVE_ALLOW_PLAINTEXT=1 exactly; \
                        rebuild with --features tls to use TLS"
                    .into(),
            );
        }
        plain = plain.with_allow_plaintext_credentials(true);
        (plain, TransportConfig::builder())
    };

    let client = Client::builder()
        .uri(uri)
        .transport(transport.build()?)
        .sasl(SaslConfig::new(plain))
        .build()?;

    let databases = client.get_all_databases().await?;
    println!(
        "SASL PLAIN connection established; {} databases visible",
        databases.len()
    );
    Ok(())
}

fn plaintext_opt_in() -> bool {
    env::var("HIVE_ALLOW_PLAINTEXT").as_deref() == Ok("1")
}
