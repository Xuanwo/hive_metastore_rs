#!/usr/bin/env bash
#
# Offline tests for semver-baseline.sh. The sparse-index request is replaced
# with a fixture so missing entries, registry failures, and stable-version
# selection are exercised without network access.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

mkdir -p "$work/bin"
cat >"$work/bin/curl" <<'EOF'
#!/usr/bin/env bash
out=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift 2 ;;
        -H|-w|--max-time) shift 2 ;;
        -*) shift ;;
        *) shift ;;
    esac
done
if [ "${FAKE_CURL_FAIL:-0}" = 1 ]; then
    exit 1
fi
status="${FAKE_STATUS:-200}"
printf '%s' "$status"
if [ "$status" = 200 ]; then
    cp "${FAKE_BODY:?}" "$out"
fi
EOF
chmod +x "$work/bin/curl"

run_baseline() {
    local crate="${1:-hive_metastore}"
    set +e
    output="$(CURL="$work/bin/curl" CRATES_IO_INDEX_BASE=http://fixture \
        FAKE_STATUS="${FAKE_STATUS:-200}" FAKE_BODY="${FAKE_BODY:-}" \
        FAKE_CURL_FAIL="${FAKE_CURL_FAIL:-0}" \
        "$root/.github/scripts/semver-baseline.sh" "$crate" \
        2>"$work/stderr")"
    status=$?
    set -e
    error="$(cat "$work/stderr")"
}

assert_version() {
    run_baseline "${2:-hive_metastore}"
    [ "$status" -eq 0 ] || fail "expected success, got $status: $error"
    [ "$output" = "$1" ] || fail "expected [$1], got [$output]"
}

assert_absent() {
    run_baseline "${2:-hive_metastore}"
    [ "$status" -eq 0 ] || fail "expected absent success, got $status: $error"
    [ -z "$output" ] || fail "expected empty output, got [$output]"
    case "$error" in
        *"$1"*) ;;
        *) fail "expected stderr to contain [$1], got [$error]" ;;
    esac
}

assert_registry_error() {
    run_baseline "${2:-hive_metastore}"
    [ "$status" -eq 2 ] || fail "expected registry error 2, got $status"
    [ -z "$output" ] || fail "registry error printed a version: [$output]"
    case "$error" in
        *"$1"*) ;;
        *) fail "expected stderr to contain [$1], got [$error]" ;;
    esac
}

make_index() {
    FAKE_BODY="$work/index"
    printf '%s\n' "$@" >"$FAKE_BODY"
    export FAKE_BODY
}

entry_named() {
    printf '{"name":"%s","vers":"%s","deps":[],"cksum":"%s","features":{},"yanked":%s}' \
        "$1" "$2" "$3" "$4"
}

entry() {
    entry_named hive_metastore "$@"
}

make_index \
    "$(entry 0.3.0 a false)" \
    "$(entry 0.4.0-alpha.0 b false)" \
    "$(entry 0.2.0 c true)"
assert_version 0.3.0

make_index \
    "$(entry 0.3.0 a false)" \
    "$(entry 0.10.0 b false)" \
    "$(entry 0.9.0 c false)"
assert_version 0.10.0

make_index \
    "$(entry 0.3.0 a false)" \
    "$(entry 0.4.0 b true)"
assert_version 0.3.0

make_index "$(entry 0.4.0-alpha.0 a false)"
assert_absent 'has no published stable'

make_index "$(entry_named hive_metastore_kerberos 0.4.0 d false)"
assert_version 0.4.0 hive_metastore_kerberos

FAKE_STATUS=404 assert_absent 'is not published on crates.io'

FAKE_STATUS=503 assert_registry_error 'transient registry response 503'

FAKE_CURL_FAIL=1 assert_registry_error 'transient registry response 000'

printf 'invalid JSON\n' >"$work/invalid-index"
FAKE_BODY="$work/invalid-index" assert_registry_error 'unreadable crates.io index document'

make_index '{"name":"hive_metastore","vers":"0.3.0"}'
assert_registry_error 'unreadable crates.io index document'

: >"$work/empty-index"
FAKE_BODY="$work/empty-index" assert_registry_error 'unreadable crates.io index document'

printf 'semver baseline tests passed\n'
