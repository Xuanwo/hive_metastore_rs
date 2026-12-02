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
normal tag workflow. Because the workflow stops before any core upload when the
companion is missing, finish the bootstrap before the first release tag:

1. From a clean checkout at the release commit, publish `hive_metastore` with a
   one-time crates.io API token.
2. Publish `hive_metastore_kerberos` with the same token.
3. Add the `Xuanwo/hive_metastore_rs` / `publish.yml` / `release` trusted
   publisher to `hive_metastore_kerberos` on crates.io.
4. Revoke the one-time token and remove it from the local environment.
5. Push the release tag. The tag workflow verifies both published archives and
   creates the GitHub release without uploading a crate.

Do not commit a token, add a long-lived token secret to the repository, or
assume a local token exists on a build host. Later releases use the tag
workflow and its short-lived OIDC token for both crates.

## Publication order and registry propagation

`hive_metastore_kerberos` depends on `hive_metastore = "0.4.0"` from the
registry. The workflow publishes the core crate first, then polls the actual
crates.io sparse index until the exact version is present and unyanked before
publishing the companion. Do not use a workspace `cargo info` result as proof:
a local path package can satisfy that lookup before the registry has the
version.

The publish job also stops before any core upload when
`hive_metastore_kerberos` has no crates.io record. That is the first-publication
bootstrap case above; the workflow does not add a token fallback or choose a
bootstrap policy.

## Package and rerun checks

`cargo package --workspace` assembles and verifies both crates in one command.
Cargo uses a temporary local registry for the workspace dependency, so this
works before `hive_metastore 0.4.0` is on crates.io. Use it for local package
validation; a companion-only `cargo package -p hive_metastore_kerberos` still
resolves its registry dependency and fails until the core version is published.

When a version is already published, the workflow does not skip it blindly.
It verifies:

- the exact version is present and unyanked in the crates.io sparse index;
- the sparse-index checksum equals the locally packaged archive checksum;
- the downloaded crates.io archive checksum equals the same value;
- the archive's `.cargo_vcs_info.json` revision equals the approved tag commit
  and the archive was not built from a dirty tree.

A mismatch fails the job instead of reusing an unknown publication. The GitHub
release step verifies an existing release's tag and target, and uses
`--verify-tag` when creating a release so it cannot create a new tag.

## Pre-release checks

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-targets --all-features
cargo test --doc --workspace --all-features
cargo doc -p hive_metastore --all-features --no-deps
cargo package --workspace
.github/scripts/test-release.sh
```

The core package must stay free of native Kerberos crates:

```bash
cargo tree -p hive_metastore -e normal,build --all-features --prefix none \
  | grep -E '^(gssapi|gssapi-sys|krb5|krb5-sys)$' && exit 1 || true
```

The tag workflow runs the same package assembly and release-helper tests. It
then checks the real crates.io sparse index, not a workspace `cargo info` path.

## After the tag

Confirm that both crates show the new version on crates.io and docs.rs, and
that the GitHub release points at the tag. If the core publish succeeded but
the companion publish failed, fix the companion issue and rerun the failed
workflow. A rerun verifies an already published version's checksum and VCS
revision before skipping it; it does not assume that any existing upload came
from this tag.
