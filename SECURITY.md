# Security policy

## Reporting a vulnerability

Report a suspected vulnerability through GitHub's private vulnerability
reporting on the repository's **Security** tab. If the repository does not
offer that form, send a private email to the maintainer address in the
`authors` field of the workspace `Cargo.toml`. Do not open a public issue,
discussion, or pull request for an unfixed issue.

Include the affected crate and version, the Hive version and transport in use,
a minimal reproduction, and the impact you believe is possible. If the issue
involves credentials, a keytab, a credential cache, or a private key, do not
paste the secret; describe how it is stored and used.

You can expect an initial acknowledgement and a triage decision. A confirmed
issue is fixed on `main` and, when it affects 0.3, on `release/0.3`. Release
notes state the affected versions and the required upgrade when a security fix
is published.

## Supported versions

| Version | Status |
| --- | --- |
| `0.4.x` | Current line; security fixes on `main` |
| `0.3.x` | Frozen on `release/0.3`; critical fixes only |
| Earlier | Unsupported |

## Security boundaries

- **TLS.** The `tls` feature uses rustls. It deliberately enables no crypto
  provider; the application must supply a vetted provider or install a rustls
  process default. The client verifies the configured roots and the endpoint
  host (or the explicit `ServerName` override). Do not disable verification or
  use a provider you do not trust.
- **SASL PLAIN.** `PLAIN` sends credentials the peer can read. It requires TLS
  by default. `with_allow_plaintext_credentials(true)` is an explicit opt-in
  for a test endpoint; it is not a production setting.
- **Kerberos.** The companion crate delegates credential acquisition and the
  GSSAPI exchange to the system MIT Kerberos library. It does not read keytabs
  or credential caches itself, and it does not log credentials. The operating
  system, Kerberos configuration, and KDC trust are part of the application's
  security boundary. macOS `GSS.framework` and Windows SSPI are not
  implemented in 0.4; the companion fails closed instead of falling back.
- **Observability.** The `tracing` feature records stable event names and
  diagnostic categories. It never records request payloads, identities,
  credentials, SASL tokens, TLS key material, or server-supplied error text.
  `Debug` implementations redact PLAIN credentials and private keys.
- **Resource limits.** Every request and reply is decoded under configured
  message, field, container, depth, allocation, and unknown-byte budgets. A
  smaller configured limit is enforced rather than replaced with a default.
  Raise a limit only for a known workload.
- **Retry behavior.** Read-only RPCs may fail over. Mutating RPCs are never
  retried after bytes may have reached the server; the caller receives
  `UncertainOutcome` and must reconcile server state. Do not wrap mutating
  calls in an automatic replay loop.
- **Unknown fields.** Fields this release does not model are retained as raw
  wire bytes for a read/modify/write cycle. They are not interpreted as
  application data, and the `serde` representation deliberately excludes them.
- **Server messages.** A declared HMS exception keeps its typed variant and the
  server-provided message. Treat that text as untrusted input; do not format it
  into a shell command, SQL statement, or log field without escaping.
