#!/usr/bin/env bash
#
# Verifies the exact workspace archives Cargo assembled for publication. The
# crates are unpacked outside the repository, so the check catches an include
# list that omits a source file or leaks a dev-only directory. The companion is
# checked against the unpacked core archive, not the checkout.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
version="$(cargo metadata --manifest-path "$root/Cargo.toml" --no-deps --format-version 1 \
    | jq -r '.packages[] | select(.name == "hive_metastore") | .version')"

target_dir="${CARGO_TARGET_DIR:-$root/target}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

for package in hive_metastore hive_metastore_kerberos; do
    archive="$target_dir/package/${package}-${version}.crate"
    [ -f "$archive" ] || {
        printf 'missing %s; run `cargo package --workspace` first\n' "$archive" >&2
        exit 1
    }
    tar -xzf "$archive" -C "$work"
done

package_list="$(cargo package --manifest-path "$root/Cargo.toml" --list -p hive_metastore)"
if grep -Eq '^(tests|thrift_idl)/' <<<"$package_list"; then
    printf 'dev-only files leaked into the hive_metastore archive:\n' >&2
    grep -E '^(tests|thrift_idl)/' <<<"$package_list" >&2
    exit 1
fi

# The core archive must build on its own, including the TLS feature.
(
    cd "$work/hive_metastore-$version"
    cargo check --locked --all-features
)

# Resolve the companion's registry requirement to the unpacked core archive.
# This is only a temporary workspace for the archive check; it is not shipped.
cat >"$work/Cargo.toml" <<EOF
[workspace]
members = ["hive_metastore-$version", "hive_metastore_kerberos-$version"]
resolver = "3"

[patch.crates-io]
hive_metastore = { path = "hive_metastore-$version" }
EOF
(
    cd "$work"
    cargo check -p hive_metastore_kerberos
)
