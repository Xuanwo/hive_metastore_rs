# Releasing

Both workspace crates are released from one stable `vX.Y.Z` tag. The tag push
runs `.github/workflows/publish.yml`:

1. the full CI workflow,
2. `hive_metastore`,
3. `hive_metastore_kerberos`,
4. the GitHub release.

## Versions and tag

The tag must be stable (`v0.4.0`, not `v0.4.0-alpha.1`) and must equal
`[workspace.package].version` in the root `Cargo.toml`. The publish workflow
rejects a mismatch before it requests a crates.io token.

Update the workspace version and the companion's `hive_metastore` requirement in
the same commit. `0.4.0` is the current release line.

All archive-affecting edits — including the changelog's release date and
compare link — happen before the pre-release checks run and before the release
decision is requested. The checks below run on the exact commit that will be
tagged, so the approved commit is tagged unchanged and the tag archive ships
`CHANGELOG.md` as written.

## crates.io trusted publisher identities

The workflow uses crates.io trusted publishing through the `release`
environment. The repository-side identity is:

| Crate | Repository | Workflow | Environment |
| --- | --- | --- | --- |
| `hive_metastore` | `Xuanwo/hive_metastore_rs` | `publish.yml` | `release` |
| `hive_metastore_kerberos` | `Xuanwo/hive_metastore_rs` | `publish.yml` | `release` |

Verify the `hive_metastore` entry under the crate's
**Settings → Trusted Publishing** page before tagging. The
`hive_metastore_kerberos` entry can be added only after its first publication
is completed. The `release` environment exists in the
GitHub repository; the environment name is part of the token exchange check.

## First 0.4.0 publication sequence

The approved first-release sequence is:

1. Push the `v0.4.0` tag. The tag workflow verifies both packages and
   publishes `hive_metastore` with its existing trusted publisher.
2. After the core version is visible in the crates.io index and its exact
   archive checksum and tag payload are verified, the workflow stops before
   companion OIDC when `hive_metastore_kerberos` has no crates.io record.
3. Publish the first `hive_metastore_kerberos 0.4.0` from the same tag outside
   this workflow. crates.io requires this initial publication with an API
   token before trusted publishing can be configured for the companion.
4. Configure the companion trusted publisher for
   `Xuanwo/hive_metastore_rs` / `publish.yml` / `release`.
5. Re-run the same tag workflow. Both versions are already published; the
   workflow verifies their archive identities and creates the GitHub release.

Subsequent releases use the tag workflow with OIDC for both crates. No token
fallback, repository secret, or local credential is added to the workflow; the
first companion publication happens outside it.

## Publication order and registry propagation

`hive_metastore_kerberos` depends on `hive_metastore = "0.4.0"` from the
registry. The workflow publishes the core crate first, then polls the actual
crates.io sparse index until the exact version is present and unyanked before
publishing the companion. Do not use a workspace `cargo info` result as proof:
a local path package can satisfy that lookup before the registry has the
version.

When the companion has no crates.io record, the workflow stops after the core
upload, index wait, and core archive verification, before any companion OIDC
request. That is the controlled stop for step 3 above. A true 404 produces the
controlled stop; a transient, unreadable, or incomplete index response fails
the run instead. If the core archive cannot be downloaded or fails checksum or
tag-payload verification, the companion job fails without giving the
first-publication instruction.

## Package and rerun checks

`cargo package --workspace` assembles and verifies both crates in one command.
Cargo uses a temporary local registry for the workspace dependency, so this
works before `hive_metastore 0.4.0` is on crates.io. Use it for local package
validation; a companion-only `cargo package -p hive_metastore_kerberos` still
resolves its registry dependency and fails until the core version is published.

When a version is already published, the workflow does not compare a fresh
local package's checksum: a clean repackage can resolve a different lockfile or
use a different toolchain. The stable identity is the published archive plus
the tag payload. It verifies:

- the exact version is present and unyanked in the crates.io sparse index;
- the downloaded crates.io archive checksum equals the index checksum;
- the package name and version match the requested crate;
- the archive's `.cargo_vcs_info.json` revision equals the approved tag commit
  and the archive was not built from a dirty tree;
- every committed payload file in the archive equals the tag content.
  Generated `Cargo.lock`, normalized `Cargo.toml`, and
  `.cargo_vcs_info.json` are not part of the stable payload identity.

A mismatch fails the job instead of reusing an unknown publication. A 200
response with an unreadable or incomplete index is an error, never an absent
version; only a true 404 or a valid parsed index without the target version
authorizes that outcome. The GitHub release step verifies an existing release's
tag and target, and uses `--verify-tag` when creating a release so it cannot
create a new tag.

## Pre-release checks

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-targets --all-features
cargo test --doc --workspace --all-features
cargo doc -p hive_metastore --all-features --no-deps
cargo package --workspace
.github/scripts/test-package.sh
.github/scripts/test-release.sh
.github/scripts/test-semver-baseline.sh
cargo deny --all-features check
cargo +nightly miri test -p hive_metastore --lib "wire::"
cargo +nightly update -Z minimal-versions
cargo +stable check --workspace --all-targets --all-features
```

The package check also verifies that the core archive contains no `tests/` or
`thrift_idl/` payload and that both unpacked archives build outside the
checkout.

The core package must stay free of native Kerberos crates:

```bash
cargo tree -p hive_metastore -e normal,build --all-features --prefix none \
  | grep -E '^(gssapi|gssapi-sys|krb5|krb5-sys)$' && exit 1 || true
```

The tag workflow runs the same package assembly and release-helper tests. It
then checks the real crates.io sparse index, not a workspace `cargo info` path.

CI checks each crate against the latest non-yanked stable version in the
crates.io sparse index. A crate with no published stable release is reported
and skipped; it is checked automatically once such a release exists. Registry
errors fail the job. When the current version equals the baseline, the promised
patch policy is enforced; otherwise `cargo-semver-checks` derives the actual
version transition. The planned `0.3.0 -> 0.4.0` change is accepted as the
`0.x` breaking bump.

## After the tag

Confirm that both crates show the new version on crates.io and docs.rs, and
that the GitHub release points at the tag. If the core publish succeeded but
the companion publish failed, fix the companion issue and rerun the failed
workflow. A rerun verifies an already published version's checksum and VCS
revision before skipping it; it does not assume that any existing upload came
from this tag.
