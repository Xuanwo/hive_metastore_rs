# Releasing

Both workspace crates are released from one stable `vX.Y.Z` tag. The tag push
runs `.github/workflows/publish.yml`:

1. the full CI workflow,
2. `hive_metastore`,
3. `hive_metastore_kerberos`,
4. the GitHub release.

## Versions and tag

The tag must be stable (`v0.4.0`, not `v0.4.0-alpha.1`) and must equal the
`version` in both `Cargo.toml` files. The publish workflow rejects a mismatch
before it requests a crates.io token.

Update both versions and the companion's `hive_metastore` requirement in the
same commit. `0.4.0` is the current release line.

## crates.io trusted publisher identities

The workflow uses crates.io trusted publishing through the `release`
environment. The repository-side identity is:

| Crate | Repository | Workflow | Environment |
| --- | --- | --- | --- |
| `hive_metastore` | `Xuanwo/hive_metastore_rs` | `publish.yml` | `release` |
| `hive_metastore_kerberos` | `Xuanwo/hive_metastore_rs` | `publish.yml` | `release` |

Verify the `hive_metastore` entry under the crate's
**Settings → Trusted Publishing** page before tagging. The
`hive_metastore_kerberos` entry is added during its first-publish bootstrap
below. The `release` environment exists in the GitHub repository; the
environment name is part of the token exchange check.

## First publish of a new crate

crates.io requires a crate to exist before trusted publishing can be configured
for it. The first publish of `hive_metastore_kerberos` therefore cannot use the
normal tag workflow. It needs a one-time crates.io API token:

1. Publish `hive_metastore` first, or wait for the tag workflow to publish it.
2. From a trusted checkout, run `cargo publish --package hive_metastore_kerberos`
   with the API token in `CARGO_REGISTRY_TOKEN`.
3. Add the `Xuanwo/hive_metastore_rs` / `publish.yml` / `release` trusted
   publisher to `hive_metastore_kerberos` on crates.io.
4. Revoke the one-time token and remove it from the local environment.

Do not commit a token, add a long-lived token secret to the repository, or
assume a local token exists on a build host. After step 3, the tag workflow can
publish both crates with its short-lived OIDC token.

## Publication order and registry propagation

`hive_metastore_kerberos` depends on `hive_metastore = "0.4.0"` from the
registry. The workflow publishes the core crate first and waits until
`cargo info hive_metastore@<version>` resolves before publishing the companion.
Starting the companion first, or immediately after the core upload, fails with
an unavailable dependency version while crates.io propagates the new release.

For local validation before core is published, check the companion file list with
`cargo package -p hive_metastore_kerberos --list`, then build the companion
source against the extracted `hive_metastore` package in a temporary consumer
with a path override. A plain package or publish of the companion cannot resolve
an unpublished core version; that is a registry staging limit, not a package
defect.

## Pre-release checks

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-targets --all-features
cargo test --doc --workspace --all-features
cargo doc -p hive_metastore --all-features --no-deps
cargo package -p hive_metastore
cargo package -p hive_metastore_kerberos --list
```

The core package must stay free of native Kerberos crates:

```bash
cargo tree -p hive_metastore -e normal,build --all-features --prefix none \
  | grep -E '^(gssapi|gssapi-sys|krb5|krb5-sys)$' && exit 1 || true
```

`cargo package -p hive_metastore_kerberos` cannot create a tarball until the
matching core version is on crates.io, even with `--no-verify`: Cargo resolves
the companion's registry dependency before it assembles the package. Use
`--list` to check the included files; the tag workflow waits for the core
version before publishing the companion.

## After the tag

Confirm that both crates show the new version on crates.io and docs.rs, and
that the GitHub release points at the tag. If the core publish succeeded but
the companion publish failed, fix the companion issue and rerun the failed
workflow; the workflow skips a crate version that is already published.
