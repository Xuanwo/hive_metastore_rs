#!/usr/bin/env bash
#
# Prints the latest stable, non-yanked version of a crate from the crates.io
# sparse index. An empty output with exit status 0 means the crate has no
# published stable release. Registry, transport, and index-format failures exit
# with status 2 so callers cannot treat them as an unpublished crate.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=release.sh
source "$root/.github/scripts/release.sh"

crate="${1:?crate name}"
index_file="$(mktemp)"
trap 'rm -f "$index_file"' EXIT

status="$(fetch_index "$crate" "$index_file")"
case "$status" in
    200)
        if ! validate_index_file "$index_file"; then
            printf 'unreadable crates.io index document for %s\n' "$crate" >&2
            exit 2
        fi
        version="$(jq -sr '
            map(select(.yanked == false and (.vers | test("^[0-9]+\\.[0-9]+\\.[0-9]+$"))))
            | .[].vers
        ' "$index_file" | sort -V | tail -n 1)"
        if [ -n "$version" ]; then
            printf '%s\n' "$version"
        else
            printf '%s has no published stable, non-yanked release\n' "$crate" >&2
        fi
        ;;
    404)
        printf '%s is not published on crates.io\n' "$crate" >&2
        ;;
    *)
        printf 'transient registry response %s for %s\n' "$status" "$crate" >&2
        exit 2
        ;;
esac
