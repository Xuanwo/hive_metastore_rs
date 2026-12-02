# hive_metastore_kerberos

Kerberos/GSSAPI authentication for the
[`hive_metastore`](https://crates.io/crates/hive_metastore) client.

`hive_metastore_kerberos` implements the SASL `GSSAPI` mechanism (RFC 4752) on
top of the core crate's `SaslMechanismFactory` / `SaslSession` extension
points. The dependency is one-way, so applications that do not need Kerberos
never inherit a C or system Kerberos library through Cargo feature unification.

API documentation is on [docs.rs](https://docs.rs/hive_metastore_kerberos). The
crate requires Rust 1.85.

## Platform requirements

Linux with the system MIT Kerberos GSSAPI library is supported in 0.4.

```bash
# Debian/Ubuntu build dependency
sudo apt-get install libkrb5-dev
```

The realm and KDC must be configured through the normal Kerberos
configuration file or `KRB5_CONFIG`. macOS `GSS.framework` and Windows SSPI are
not implemented in 0.4: the crate builds on those platforms but connection
creation fails with `AuthErrorKind::UnsupportedMechanism`.

## Credentials and service principals

| Setting | Supported form |
| --- | --- |
| Client credentials | ambient credential cache (`KRB5CCNAME` or the MIT default), an explicit file credential cache, or a keytab plus client principal |
| Service principal | `hive/_HOST@REALM`, `hive/_HOST` (completed with the Kerberos default realm), or a fixed `service/host@REALM` |
| Per-endpoint `_HOST` | every `_HOST` is replaced with that connection's endpoint host |
| Negotiated QOP | `auth`, `auth-int`, or `auth-conf`; the strongest layer both sides support is selected |
| Minimum QOP | `QopPolicy::AtLeast` fails the handshake before any business message |

A keytab credential uses a private in-memory credential cache for each
connection, so a stale ambient cache for the same principal is not reused and
concurrent connections do not share ticket state.

## Example

```rust,no_run
use hive_metastore::Client;
use hive_metastore::sasl::{Qop, QopPolicy, SaslConfig};
use hive_metastore::transport::{AuthMode, TransportConfig};
use hive_metastore_kerberos::{KerberosCredential, KerberosMechanism};

# fn main() -> Result<(), hive_metastore::Error> {
let kerberos = KerberosMechanism::new()
    .with_service_principal("hive/_HOST@EXAMPLE.COM")
    .with_credential(KerberosCredential::keytab(
        "/etc/security/keytabs/client.keytab",
        "client@EXAMPLE.COM",
    ))
    .with_qop_policy(QopPolicy::AtLeast(Qop::AuthInt));

let client = Client::builder()
    .uri("thrift://hms.example.com:9083")
    .transport(TransportConfig::builder().auth(AuthMode::Sasl).build()?)
    .sasl(SaslConfig::new(kerberos))
    .build()?;
# Ok(())
# }
```

## Protection limits

RFC 4752 encodes the maximum protected record size in three bytes. The client
advertises `max_buffer_size` (16,777,215 bytes by default) and honors the
server's advertised limit. A message that would exceed either limit fails
before any bytes are written.

## Testing

The L4 suite in `tests/kerberos/` starts a disposable MIT KDC and
SASL-enabled Hive Metastore with Docker Compose and covers `auth`, `auth-int`,
`auth-conf`, minimum-QOP rejection, and invalid credentials:

```bash
tests/kerberos/run.sh
```
