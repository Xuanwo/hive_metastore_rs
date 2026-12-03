#!/usr/bin/env bash
#
# Offline tests for .github/scripts/release.sh. External registry and GitHub
# calls are replaced with fixtures; no network access is required.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=../release.sh
source "$root/.github/scripts/release.sh"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

assert_eq() {
    [ "$1" = "$2" ] || fail "expected [$2], got [$1]"
}

assert_contains() {
    case "$1" in
        *"$2"*) ;;
        *) fail "expected [$1] to contain [$2]" ;;
    esac
}

# Keep retry tests fast.
poll_attempts=3
poll_interval=0
download_attempts=3
retry_interval=0

mkdir -p "$work/bin"
cat >"$work/bin/curl" <<'EOF'
#!/usr/bin/env bash
out=""
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift 2 ;;
        -H|-w|--max-time) shift 2 ;;
        -*) shift ;;
        *) url=$1; shift ;;
    esac
done
case "$url" in
    *index.crates.io*)
        count_file="${FAKE_INDEX_COUNTER:-/dev/null}"
        count=0
        [ -f "$count_file" ] && count="$(cat "$count_file")"
        count=$((count + 1))
        [ "$count_file" != /dev/null ] && printf '%s' "$count" >"$count_file"
        if [ "$count" -le "${FAKE_INDEX_FAILS:-0}" ]; then
            printf '404'
            exit 0
        fi
        status="${FAKE_INDEX_STATUS:-200}"
        printf '%s' "$status"
        if [ "$status" = 200 ]; then
            cp "${FAKE_INDEX_BODY:?}" "$out"
        fi
        ;;
    *download*)
        count_file="${FAKE_DOWNLOAD_COUNTER:-/dev/null}"
        count=0
        [ -f "$count_file" ] && count="$(cat "$count_file")"
        count=$((count + 1))
        [ "$count_file" != /dev/null ] && printf '%s' "$count" >"$count_file"
        if [ "$count" -le "${FAKE_DOWNLOAD_FAILS:-0}" ]; then
            printf '503'
            exit 0
        fi
        status="${FAKE_DOWNLOAD_STATUS:-200}"
        printf '%s' "$status"
        if [ "$status" = 200 ]; then
            cp "${FAKE_ARCHIVE:?}" "$out"
        fi
        ;;
    *)
        printf '500'
        exit 1
        ;;
esac
EOF
chmod +x "$work/bin/curl"

cat >"$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = api ]; then
    shift
    url=$1
    shift || true
    case "$url" in
        */commits/*)
            if [[ "$url" == */commits/v* ]]; then
                printf '%s\n' "${FAKE_REMOTE_TAG_SHA:?}"
            else
                printf '%s\n' "${FAKE_COMMIT_SHA:?}"
            fi
            ;;
        */releases/tags/*)
            case "${FAKE_RELEASE_MODE:-existing}" in
                missing)
                    printf 'gh: Not Found (HTTP 404)\n' >&2
                    exit 1
                    ;;
                transient)
                    printf 'gh: Service Unavailable (HTTP 503)\n' >&2
                    exit 1
                    ;;
                existing)
                    printf '%s\n' "${FAKE_RELEASE_JSON:?}"
                    ;;
                *)
                    printf 'unexpected release mode\n' >&2
                    exit 1
                    ;;
            esac
            ;;
        *)
            printf 'unexpected api url %s\n' "$url" >&2
            exit 1
            ;;
    esac
elif [ "${1:-}" = release ]; then
    printf '%s\n' "$*" >>"${FAKE_GH_LOG:?}"
else
    printf 'unexpected gh arguments: %s\n' "$*" >&2
    exit 1
fi
EOF
chmod +x "$work/bin/gh"

export PATH="$work/bin:$PATH"
export GH="$work/bin/gh"
export CURL="$work/bin/curl"

tag_sha="$(git -C "$root" rev-parse HEAD)"
version="0.4.0"
name="hive_metastore"

# Builds a real tar archive with Cargo's generated-file shape. Cargo.lock is
# intentionally variable: Cargo may resolve a different valid lockfile when the
# same source is packaged again.
make_archive() {
    local path=$1 sha=$2 dirty=$3 lock=${4:-"lock one"} readme=${5:-}
    local dir="$work/archive-work/${name}-${version}"
    rm -rf "$work/archive-work"
    mkdir -p "$dir"
    printf '{"git":{"sha1":"%s","dirty":%s},"pkg":{"name":"%s"},"path_in_vcs":""}\n' \
        "$sha" "$dirty" "$name" >"$dir/.cargo_vcs_info.json"
    printf '[package]\nname = "%s"\nversion = "%s"\n' "$name" "$version" \
        >"$dir/Cargo.toml"
    cp "$root/Cargo.toml" "$dir/Cargo.toml.orig"
    printf '%s\n' "$lock" >"$dir/Cargo.lock"
    if [ -n "$readme" ]; then
        printf '%s\n' "$readme" >"$dir/README.md"
    else
        cp "$root/README.md" "$dir/README.md"
    fi
    tar -czf "$path" -C "$work/archive-work" "${name}-${version}"
}

local_archive="$work/${name}-${version}.crate"
make_archive "$local_archive" "$tag_sha" false
local_sha="$(sha256sum "$local_archive" | awk '{print $1}')"

companion="hive_metastore_kerberos"
companion_archive="$work/${companion}-${version}.crate"
make_companion_archive() {
    local path=$1 sha=$2 dirty=$3 lock=${4:-"companion lock"}
    local dir="$work/companion-work/${companion}-${version}"
    rm -rf "$work/companion-work"
    mkdir -p "$dir/src"
    printf '{"git":{"sha1":"%s","dirty":%s},"pkg":{"name":"%s"},"path_in_vcs":""}\n' \
        "$sha" "$dirty" "$companion" >"$dir/.cargo_vcs_info.json"
    printf '[package]\nname = "%s"\nversion = "%s"\n' "$companion" "$version" \
        >"$dir/Cargo.toml"
    cp "$root/hive_metastore_kerberos/Cargo.toml" "$dir/Cargo.toml.orig"
    cp "$root/hive_metastore_kerberos/README.md" "$dir/README.md"
    cp "$root/hive_metastore_kerberos/src/lib.rs" "$dir/src/lib.rs"
    printf '%s\n' "$lock" >"$dir/Cargo.lock"
    tar -czf "$path" -C "$work/companion-work" "${companion}-${version}"
}
make_companion_archive "$companion_archive" "$tag_sha" false
companion_sha="$(sha256sum "$companion_archive" | awk '{print $1}')"
companion_index_published="$work/companion-index-published"
printf '{"name":"%s","vers":"%s","deps":[],"cksum":"%s","features":{},"yanked":false}\n' \
    "$companion" "$version" "$companion_sha" >"$companion_index_published"
companion_index_other="$work/companion-index-other"
printf '{"name":"%s","vers":"0.3.0","deps":[],"cksum":"00","features":{},"yanked":false}\n' \
    "$companion" >"$companion_index_other"

index_published="$work/index-published"
printf '{"name":"%s","vers":"%s","deps":[],"cksum":"%s","features":{},"yanked":false}\n' \
    "$name" "$version" "$local_sha" >"$index_published"
index_absent="$work/index-absent"
printf '{"name":"%s","vers":"0.3.0","deps":[],"cksum":"00","features":{},"yanked":false}\n' \
    "$name" >"$index_absent"
index_yanked="$work/index-yanked"
printf '{"name":"%s","vers":"%s","deps":[],"cksum":"%s","features":{},"yanked":true}\n' \
    "$name" "$version" "$local_sha" >"$index_yanked"
index_invalid="$work/index-invalid"
printf 'invalid JSON\n' >"$index_invalid"
index_incomplete="$work/index-incomplete"
printf '{"name":"%s","vers":"%s"}\n' "$name" "$version" >"$index_incomplete"

export FAKE_INDEX_BODY="$index_published"
export FAKE_ARCHIVE="$local_archive"

test_version_state() {
    local state rc
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_absent" \
        state="$(version_state "$name" "$version")"
    assert_eq "$state" absent

    FAKE_INDEX_STATUS=404 \
        state="$(version_state "$name" "$version")"
    assert_eq "$state" absent

    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" \
        state="$(version_state "$name" "$version")"
    assert_eq "$state" published

    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_yanked" \
        state="$(version_state "$name" "$version")"
    assert_eq "$state" yanked

    rc=0
    set +e
    ( FAKE_INDEX_STATUS=503 version_state "$name" "$version" ) >/dev/null
    rc=$?
    set -e
    [ "$rc" -eq 2 ] || fail "transient version_state returned $rc, expected 2"

    for body in "$index_invalid" "$index_incomplete"; do
        rc=0
        set +e
        ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$body" \
            version_state "$name" "$version" ) >/dev/null
        rc=$?
        set -e
        [ "$rc" -eq 2 ] || fail "unusable index $body returned $rc, expected 2"
    done
}

test_require_crate() {
    local rc=0
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" require_crate "$name"

    set +e
    FAKE_INDEX_STATUS=404 require_crate "$name"
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "missing crate returned $rc, expected 1"

    for body in "$index_invalid" "$index_incomplete"; do
        rc=0
        set +e
        ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$body" require_crate "$name" )
        rc=$?
        set -e
        [ "$rc" -eq 2 ] || fail "unusable index $body returned $rc, expected 2"
    done
}

test_preflight_companion() {
    local rc=0
    set +e
    ( FAKE_INDEX_STATUS=404 preflight_companion "$version" ) 2>"$work/preflight.err"
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "missing companion preflight returned $rc, expected 1"
    assert_contains "$(cat "$work/preflight.err")" "hive_metastore ${version} is published"
    assert_contains "$(cat "$work/preflight.err")" "stopping before companion OIDC"
    assert_contains "$(cat "$work/preflight.err")" "outside this workflow"

    rc=0
    set +e
    ( FAKE_INDEX_STATUS=503 preflight_companion "$version" ) 2>"$work/preflight-transient.err"
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "transient companion preflight returned $rc, expected 1"
    assert_contains "$(cat "$work/preflight-transient.err")" "refusing to continue to companion OIDC"

    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" preflight_companion "$version" )
}

test_decide() {
    local state rc
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" \
        state="$(decide_version "$name" "$version" "$tag_sha")"
    assert_eq "$state" published

    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_absent" \
        state="$(decide_version "$name" "$version" "$tag_sha")"
    assert_eq "$state" absent

    rc=0
    set +e
    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_yanked" \
        decide_version "$name" "$version" "$tag_sha" ) >/dev/null
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "yanked decide returned $rc, expected 1"

    for body in "$index_invalid" "$index_incomplete"; do
        rc=0
        set +e
        ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$body" \
            decide_version "$name" "$version" "$tag_sha" ) >/dev/null
        rc=$?
        set -e
        [ "$rc" -eq 1 ] || fail "unusable index $body decided with $rc, expected 1"
    done
}

test_repackage_with_different_lock() {
    local archive_b="$work/${name}-${version}-b.crate"
    local archive_c="$work/${name}-${version}-c.crate"
    make_archive "$archive_b" "$tag_sha" false "lock two"
    make_archive "$archive_c" "$tag_sha" false "lock three"
    verify_local_archive "$name" "$version" "$tag_sha" "$local_archive" >/dev/null
    verify_local_archive "$name" "$version" "$tag_sha" "$archive_b" >/dev/null
    verify_local_archive "$name" "$version" "$tag_sha" "$archive_c" >/dev/null

    # The published archive is the stable identity; a local repackage with a
    # different valid lockfile must not be compared to the registry checksum.
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" \
        FAKE_ARCHIVE="$local_archive" \
        verify_published "$name" "$version" "$tag_sha" >/dev/null
}

test_published_mismatch() {
    local rc=0 bad_index bad_archive bad_sha bad_vcs_index dirty_archive dirty_sha dirty_index
    local wrong_source wrong_source_sha wrong_source_index

    bad_index="$work/index-bad-checksum"
    printf '{"name":"%s","vers":"%s","deps":[],"cksum":"deadbeef","features":{},"yanked":false}\n' \
        "$name" "$version" >"$bad_index"
    set +e
    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$bad_index" \
        verify_published "$name" "$version" "$tag_sha" ) >/dev/null
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "checksum mismatch returned $rc, expected 1"

    for body in "$index_invalid" "$index_incomplete"; do
        rc=0
        set +e
        ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$body" \
            verify_published "$name" "$version" "$tag_sha" ) >/dev/null
        rc=$?
        set -e
        [ "$rc" -eq 1 ] || fail "verify-published unreadable index $body returned $rc, expected 1"
    done

    bad_archive="$work/bad-vcs.crate"
    make_archive "$bad_archive" "fedcba9876543210fedcba9876543210fedcba98" false
    bad_sha="$(sha256sum "$bad_archive" | awk '{print $1}')"
    bad_vcs_index="$work/index-bad-vcs"
    printf '{"name":"%s","vers":"%s","deps":[],"cksum":"%s","features":{},"yanked":false}\n' \
        "$name" "$version" "$bad_sha" >"$bad_vcs_index"
    rc=0
    set +e
    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$bad_vcs_index" FAKE_ARCHIVE="$bad_archive" \
        verify_published "$name" "$version" "$tag_sha" ) >/dev/null
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "VCS mismatch returned $rc, expected 1"

    dirty_archive="$work/dirty.crate"
    make_archive "$dirty_archive" "$tag_sha" true
    dirty_sha="$(sha256sum "$dirty_archive" | awk '{print $1}')"
    dirty_index="$work/index-dirty"
    printf '{"name":"%s","vers":"%s","deps":[],"cksum":"%s","features":{},"yanked":false}\n' \
        "$name" "$version" "$dirty_sha" >"$dirty_index"
    rc=0
    set +e
    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$dirty_index" FAKE_ARCHIVE="$dirty_archive" \
        verify_published "$name" "$version" "$tag_sha" ) >/dev/null
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "dirty archive returned $rc, expected 1"

    wrong_source="$work/wrong-source.crate"
    make_archive "$wrong_source" "$tag_sha" false "lock one" "tampered payload"
    wrong_source_sha="$(sha256sum "$wrong_source" | awk '{print $1}')"
    wrong_source_index="$work/index-wrong-source"
    printf '{"name":"%s","vers":"%s","deps":[],"cksum":"%s","features":{},"yanked":false}\n' \
        "$name" "$version" "$wrong_source_sha" >"$wrong_source_index"
    rc=0
    set +e
    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$wrong_source_index" FAKE_ARCHIVE="$wrong_source" \
        verify_published "$name" "$version" "$tag_sha" ) >/dev/null
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "wrong source returned $rc, expected 1"
}

test_download_retry() {
    local rc=0
    export FAKE_DOWNLOAD_COUNTER="$work/download-counter"
    export FAKE_DOWNLOAD_FAILS=2
    rm -f "$FAKE_DOWNLOAD_COUNTER"
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" \
        verify_published "$name" "$version" "$tag_sha" >/dev/null
    unset FAKE_DOWNLOAD_COUNTER FAKE_DOWNLOAD_FAILS

    # An indexed core whose archive keeps returning 503 must fail before the
    # workflow can reach the missing-companion instruction.
    export FAKE_DOWNLOAD_COUNTER="$work/download-failure-counter"
    export FAKE_DOWNLOAD_FAILS=3
    rm -f "$FAKE_DOWNLOAD_COUNTER"
    set +e
    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" \
        verify_published "$name" "$version" "$tag_sha" ) >/dev/null
    rc=$?
    set -e
    unset FAKE_DOWNLOAD_COUNTER FAKE_DOWNLOAD_FAILS
    [ "$rc" -eq 1 ] || fail "exhausted core download returned $rc, expected 1"
}

test_await_index() {
    local rc=0
    export FAKE_INDEX_COUNTER="$work/index-counter"
    export FAKE_INDEX_FAILS=2
    rm -f "$FAKE_INDEX_COUNTER"
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" \
        await_index "$name" "$version"
    unset FAKE_INDEX_COUNTER FAKE_INDEX_FAILS

    set +e
    ( FAKE_INDEX_STATUS=404 await_index "$name" "$version" ) 2>"$work/await.err"
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "await timeout returned $rc, expected 1"

    rc=0
    set +e
    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_yanked" \
        await_index "$name" "$version" ) 2>"$work/await-yanked.err"
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "await yanked returned $rc, expected 1"

    for body in "$index_invalid" "$index_incomplete"; do
        rc=0
        set +e
        ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$body" \
            await_index "$name" "$version" ) 2>"$work/await-unreadable.err"
        rc=$?
        set -e
        [ "$rc" -eq 1 ] || fail "await unreadable index $body returned $rc, expected 1"
        assert_contains "$(cat "$work/await-unreadable.err")" "unreadable"
    done
}

test_workflow_order() {
    local block wait_line core_verify_line guard_line publish_line
    local release_core release_companion release_publish
    block="$(awk '
        /^  publish-core:/ { inside=1; next }
        /^  [A-Za-z0-9_-]+:/ { if (inside) exit }
        inside { print }
    ' "$root/.github/workflows/publish.yml")"
    ! grep -q 'preflight-companion' <<<"$block" || \
        fail "core job still blocks on the companion before core upload"
    grep -q "if: steps.core.outputs.state == 'absent'" <<<"$block" || \
        fail "core publish is not gated on the absent state"

    block="$(awk '
        /^  publish-kerberos:/ { inside=1; next }
        /^  [A-Za-z0-9_-]+:/ { if (inside) exit }
        inside { print }
    ' "$root/.github/workflows/publish.yml")"
    wait_line="$(grep -n 'Wait for the exact core version' <<<"$block" | cut -d: -f1 || true)"
    core_verify_line="$(grep -nF 'verify-published hive_metastore "$VERSION" "$SHA"' \
        <<<"$block" | cut -d: -f1 || true)"
    guard_line="$(grep -n 'Require the companion to be bootstrapped before companion OIDC' \
        <<<"$block" | cut -d: -f1 || true)"
    publish_line="$(grep -n 'Publish hive_metastore_kerberos' <<<"$block" | cut -d: -f1 || true)"
    [ -n "$wait_line" ] && [ -n "$core_verify_line" ] && [ -n "$guard_line" ] && \
        [ -n "$publish_line" ] && [ "$wait_line" -lt "$core_verify_line" ] && \
        [ "$core_verify_line" -lt "$guard_line" ] && [ "$guard_line" -lt "$publish_line" ] || \
        fail "core archive verification is not between the index wait and companion guard"
    grep -q "if: steps.companion.outputs.state == 'absent'" <<<"$block" || \
        fail "companion publish is not gated on the absent state"

    block="$(awk '
        /^  github-release:/ { inside=1; next }
        /^  [A-Za-z0-9_-]+:/ { if (inside) exit }
        inside { print }
    ' "$root/.github/workflows/publish.yml")"
    release_core="$(grep -nF 'verify-published hive_metastore "$version" "$sha"' \
        <<<"$block" | cut -d: -f1 || true)"
    release_companion="$(grep -nF 'verify-published hive_metastore_kerberos "$version" "$sha"' \
        <<<"$block" | cut -d: -f1 || true)"
    release_publish="$(grep -n 'Verify or publish the GitHub release' <<<"$block" | cut -d: -f1 || true)"
    [ -n "$release_core" ] && [ -n "$release_companion" ] && [ -n "$release_publish" ] && \
        [ "$release_core" -lt "$release_publish" ] && [ "$release_companion" -lt "$release_publish" ] || \
        fail "GitHub release is not gated on both exact published archives"

    grep -q 'cargo test --doc --workspace --all-features' "$root/.github/workflows/ci.yml" || \
        fail "CI does not run README doctests"
    grep -q 'cargo package --workspace' "$root/RELEASING.md" || \
        fail "RELEASING does not document cargo package --workspace"
    grep -q 'Verify package provenance' "$root/.github/workflows/ci.yml" || \
        fail "CI does not verify package provenance"
}

test_first_publish_sequence() {
    local state rc=0

    # First tag run: core is absent and is published once. After the index
    # sees it, the exact core archive must verify before the companion guard.
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_absent" \
        state="$(version_state "$name" "$version")"
    assert_eq "$state" absent
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" \
        FAKE_ARCHIVE="$local_archive" \
        verify_published "$name" "$version" "$tag_sha" >/dev/null
    set +e
    ( FAKE_INDEX_STATUS=404 preflight_companion "$version" ) 2>"$work/first-stop.err"
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "first publish controlled stop returned $rc, expected 1"
    assert_contains "$(cat "$work/first-stop.err")" "stopping before companion OIDC"

    # Same tag after the external first companion publication: both archives
    # verify, so a re-run skips both uploads.
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_published" \
        state="$(decide_version "$name" "$version" "$tag_sha")"
    assert_eq "$state" published
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$companion_index_published" \
        FAKE_ARCHIVE="$companion_archive" \
        state="$(decide_version "$companion" "$version" "$tag_sha")"
    assert_eq "$state" published

    # Subsequent release path: both versions are absent, the companion crate
    # record exists, and the companion guard passes for normal OIDC publish.
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$index_absent" \
        state="$(decide_version "$name" "$version" "$tag_sha")"
    assert_eq "$state" absent
    ( FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$companion_index_other" \
        preflight_companion "$version" )
    FAKE_INDEX_STATUS=200 FAKE_INDEX_BODY="$companion_index_other" \
        state="$(decide_version "$companion" "$version" "$tag_sha")"
    assert_eq "$state" absent
}

test_github_release() {
    local repo="$work/repo" head rc=0
    mkdir -p "$repo"
    (
        cd "$repo"
        git init -q
        git config user.email test@example.com
        git config user.name test
        git config commit.gpgsign false
        git config tag.gpgsign false
        printf 'x\n' >file
        git add file
        git commit -qm first
        git tag v0.4.0
    )
    head="$(git -C "$repo" rev-parse HEAD)"
    export FAKE_REMOTE_TAG_SHA="$head"
    export FAKE_GH_LOG="$work/gh.log"
    : >"$FAKE_GH_LOG"

    ( cd "$repo" && FAKE_RELEASE_MODE=existing \
        FAKE_RELEASE_JSON='{"tag_name":"v0.4.0","draft":false,"prerelease":false,"target_commitish":"main"}' \
        release_github v0.4.0 owner/repo )
    [ ! -s "$FAKE_GH_LOG" ] || fail "existing release was recreated"

    set +e
    ( cd "$repo" && FAKE_RELEASE_MODE=existing \
        FAKE_RELEASE_JSON='{"tag_name":"v9.9.9","draft":false,"prerelease":false,"target_commitish":"main"}' \
        release_github v0.4.0 owner/repo ) >/dev/null 2>&1
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "wrong release tag returned $rc, expected 1"

    rc=0
    set +e
    ( cd "$repo" && FAKE_RELEASE_MODE=existing \
        FAKE_RELEASE_JSON='{"tag_name":"v0.4.0","draft":false,"prerelease":false,"target_commitish":"1111111111111111111111111111111111111111"}' \
        release_github v0.4.0 owner/repo ) >/dev/null 2>&1
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "wrong release target returned $rc, expected 1"

    ( cd "$repo" && FAKE_RELEASE_MODE=missing release_github v0.4.0 owner/repo )
    grep -q 'release create v0.4.0 --repo owner/repo --verify-tag' "$FAKE_GH_LOG" || \
        fail "missing release was not created with --verify-tag"

    rc=0
    set +e
    ( cd "$repo" && FAKE_RELEASE_MODE=transient release_github v0.4.0 owner/repo ) \
        >/dev/null 2>&1
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "transient release lookup returned $rc, expected 1"

    ( cd "$repo" && git commit -q --allow-empty -m second )
    rc=0
    set +e
    ( cd "$repo" && FAKE_RELEASE_MODE=existing \
        FAKE_RELEASE_JSON='{"tag_name":"v0.4.0","draft":false,"prerelease":false,"target_commitish":"main"}' \
        release_github v0.4.0 owner/repo ) >/dev/null 2>&1
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "tag not at HEAD returned $rc, expected 1"
}

test_check_tag() {
    local version
    version="$(GITHUB_REF_NAME=v0.4.0 check_tag)"
    assert_eq "$version" "0.4.0"
}

test_version_state
test_require_crate
test_preflight_companion
test_decide
test_repackage_with_different_lock
test_published_mismatch
test_download_retry
test_await_index
test_workflow_order
test_first_publish_sequence
test_github_release
test_check_tag

printf 'release preflight tests passed\n'
