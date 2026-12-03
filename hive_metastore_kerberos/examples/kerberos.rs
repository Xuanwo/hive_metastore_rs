//! Kerberos/GSSAPI authentication against a live Hive Metastore.
//!
//! ```bash
//! HIVE_METASTORE_URI=thrift://hms.example.com:9083 \
//! HIVE_KERBEROS_KEYTAB=/etc/security/keytabs/client.keytab \
//! HIVE_KERBEROS_PRINCIPAL=client@EXAMPLE.COM \
//! HIVE_KERBEROS_SERVICE=hive/_HOST@EXAMPLE.COM \
//!     cargo run -p hive_metastore_kerberos --example kerberos
//! ```
//!
//! The keytab and principal are optional; without them the example uses the
//! ambient credential cache created by `kinit`. The service principal must
//! match the server's `hive.metastore.kerberos.principal`.
//!
//! This example builds on macOS and Windows, but the companion crate's GSSAPI
//! implementation is Linux-only in 0.4; a connection reports
//! `AuthErrorKind::UnsupportedMechanism` on other platforms.

use std::env;

use hive_metastore::Client;
use hive_metastore::sasl::{Qop, QopPolicy, SaslConfig};
use hive_metastore_kerberos::{KerberosCredential, KerberosMechanism};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let uri =
        env::var("HIVE_METASTORE_URI").unwrap_or_else(|_| "thrift://127.0.0.1:9083".to_owned());
    let service = env::var("HIVE_KERBEROS_SERVICE").unwrap_or_else(|_| "hive/_HOST".to_owned());

    let mut mechanism = KerberosMechanism::new()
        .with_service_principal(service)
        .with_qop_policy(QopPolicy::AtLeast(Qop::Auth));

    if let (Ok(keytab), Ok(principal)) = (
        env::var("HIVE_KERBEROS_KEYTAB"),
        env::var("HIVE_KERBEROS_PRINCIPAL"),
    ) {
        mechanism = mechanism.with_credential(KerberosCredential::keytab(keytab, principal));
    }

    let client = Client::builder()
        .uri(uri)
        .sasl(SaslConfig::new(mechanism))
        .build()?;

    let databases = client.get_all_databases().await?;
    println!(
        "Kerberos connection established; {} databases visible",
        databases.len()
    );
    Ok(())
}
