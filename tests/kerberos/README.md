# L4 Kerberos suite

This directory starts a disposable MIT KDC and a SASL-enabled Hive Metastore
with Docker Compose, then runs `hive_metastore_kerberos` against every RFC 4752
security layer.

## Run

```bash
# Debian/Ubuntu host build dependency
sudo apt-get install libkrb5-dev

tests/kerberos/run.sh
```

The runner builds the KDC image, creates the fixture principals and keytabs,
creates a file credential cache with `kinit`, and then starts one metastore per
security layer on its fixed host port:

| Service | `hadoop.rpc.protection` | Host port |
| --- | --- | --- |
| `hms-auth` | `authentication` | 19083 |
| `hms-auth-int` | `integrity` | 19084 |
| `hms-auth-conf` | `privacy` | 19085 |

The KDC is published on `127.0.0.1:10088`. All resources are removed when the
script exits, including on failure; the last 120 HMS log lines are printed to
stderr for a failed layer.

Environment:

| Variable | Meaning |
| --- | --- |
| `HMS_KERBEROS_IMAGE` | Hive image to test; default `apache/hive:3.1.3`. The CI matrix runs both `apache/hive:3.1.3` and `apache/hive:4.0.0` across all three layers. |
| `HMS_KERBEROS_QOPS` | Space-separated layers to test; default `auth auth-int auth-conf`. |
| `HMS_KERBEROS_SKIP_CORE` | Set to `1` to skip the no-krb5 core build check. |

`run.sh` also checks that `hive_metastore`'s normal and build dependency graph
contains no GSSAPI/Kerberos crate, then builds the core in a `rust:1.85-slim`
image. Before building it verifies that the image has no `krb5-config`, no
GSSAPI/Kerberos headers, and no `libgssapi_krb5.so`/`libkrb5.so` development
link names, so the check cannot pass because of preinstalled Kerberos
development packages.

## Fixtures

The KDC creates one disposable realm, `EXAMPLE.COM`, with:

- `hive/localhost@EXAMPLE.COM`, the metastore service principal, exported to
  `work/keytabs/hive.keytab`.
- `cacheclient@EXAMPLE.COM`, a client principal with a random key in
  `work/keytabs/client.keytab`. The test uses it through the crate's keytab
  credential path.
- `cacheclient@EXAMPLE.COM`, a password-authenticated client used only to
  create `work/keytabs/krb5cc_cacheclient` with `kinit`. The test uses that
  file through the crate's explicit ccache path.

The `work/` directory is generated, git-ignored, and removed after the run.

## Coverage

`hive_metastore_kerberos/tests/kerberos_e2e.rs` runs once per started layer:

- Keytab credential with `QopPolicy::AtLeast(server layer)`, then create,
  read, list, and drop a database and table.
- The same round trip with an explicit file credential cache.
- The default `hive/_HOST` service principal completed with the configured
  default realm.
- A direct `SaslTransport` handshake asserting the negotiated QOP equals the
  server's configured `hadoop.rpc.protection`.
- For the `auth` server, a client requiring `auth-int` fails with
  `AuthErrorKind::QualityOfProtection` before any RPC.
- An unknown keytab principal and a missing ccache fail with
  `AuthErrorKind::Identity`.

## Why a dedicated KDC

Hadoop's SASL server advertises only its configured protection layer, and the
client must select exactly one of the server's layers. Testing all three
therefore needs a KDC plus three server configurations. GSSAPI itself needs a
real KDC to issue tickets; a mock cannot exercise the Java server's acceptor
or the per-endpoint `hive/_HOST` service ticket request.
