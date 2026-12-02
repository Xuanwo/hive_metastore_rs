#!/usr/bin/env bash
#
# Release helpers for the crate publication workflow.
#
# The functions in this file deliberately keep registry reads separate from
# package assembly. A transient network failure must never look like "this
# version is not published", because that would start an upload.

set -euo pipefail

index_base="${CRATES_IO_INDEX_BASE:-https://index.crates.io}"
api_base="${CRATES_IO_API_BASE:-https://crates.io/api/v1}"
user_agent="${RELEASE_USER_AGENT:-hive_metastore_rs-release}"
curl_bin="${CURL:-curl}"
gh_bin="${GH:-gh}"
poll_attempts="${RELEASE_POLL_ATTEMPTS:-60}"
poll_interval="${RELEASE_POLL_INTERVAL:-10}"
download_attempts="${RELEASE_DOWNLOAD_ATTEMPTS:-5}"
retry_interval="${RELEASE_RETRY_INTERVAL:-5}"

log() {
    printf '%s\n' "$*" >&2
}

die() {
    log "error: $*"
    exit 1
}

# Returns the crates.io sparse-index path for a crate name.
index_path() {
    local name="${1,,}" length=${#1}
    case "$length" in
        1) printf '1/%s' "$name" ;;
        2) printf '2/%s' "$name" ;;
        3) printf '3/%s/%s' "${name:0:1}" "$name" ;;
        *) printf '%s/%s/%s' "${name:0:2}" "${name:2:2}" "$name" ;;
    esac
}

# Fetches url into out and prints the HTTP status. A transport failure prints
# 000 so callers cannot confuse it with a 404.
http_get() {
    local url=$1 out=$2 status
    if ! status="$("$curl_bin" -sS -L --max-time 30 \
        -H "User-Agent: $user_agent" -o "$out" -w '%{http_code}' "$url")"; then
        printf '000'
        return 0
    fi
    printf '%s' "${status:-000}"
}

# Prints the HTTP status of the crate's sparse-index file.
fetch_index() {
    local name=$1 out=$2
    http_get "$index_base/$(index_path "$name")" "$out"
}

# Prints the index JSON entry for an exact version, or nothing.
index_entry() {
    local index_file=$1 version=$2
    jq -c --arg version "$version" 'select(.vers == $version)' "$index_file" \
        | head -n 1
}

# Prints published, absent, or yanked. Returns 2 for a transient response so
# the caller can fail instead of treating it as an absent version.
version_state() {
    local name=$1 version=$2 tmp status entry state
    tmp="$(mktemp)"
    status="$(fetch_index "$name" "$tmp")"
    if [ "$status" != 200 ]; then
        rm -f "$tmp"
        case "$status" in
            404)
                printf 'absent\n'
                return 0
                ;;
            *)
                log "transient registry response ${status} for ${name}"
                return 2
                ;;
        esac
    fi

    entry="$(index_entry "$tmp" "$version")"
    rm -f "$tmp"
    if [ -z "$entry" ]; then
        printf 'absent\n'
    elif [ "$(jq -r '.yanked' <<<"$entry")" = true ]; then
        printf 'yanked\n'
    else
        printf 'published\n'
    fi
}

# Returns 0 when the crate exists in the index, 1 when it does not, and 2 for
# a transient registry failure.
require_crate() {
    local name=$1 tmp status
    tmp="$(mktemp)"
    status="$(fetch_index "$name" "$tmp")"
    rm -f "$tmp"
    case "$status" in
        200) return 0 ;;
        404) return 1 ;;
        *)
            log "transient registry response ${status} for ${name}"
            return 2
            ;;
    esac
}

# Waits for an exact, unyanked version in the actual crates.io sparse index.
await_index() {
    local name=$1 version=$2 attempt tmp status entry
    for attempt in $(seq 1 "$poll_attempts"); do
        tmp="$(mktemp)"
        status="$(fetch_index "$name" "$tmp")"
        if [ "$status" = 200 ]; then
            entry="$(index_entry "$tmp" "$version")"
            rm -f "$tmp"
            if [ -n "$entry" ]; then
                if [ "$(jq -r '.yanked' <<<"$entry")" = true ]; then
                    die "${name} ${version} is published as yanked"
                fi
                log "${name} ${version} is visible and unyanked in the crates.io index"
                return 0
            fi
        else
            rm -f "$tmp"
            if [ "$status" != 404 ]; then
                log "transient registry response ${status} for ${name}; retrying"
            fi
        fi
        log "waiting for ${name} ${version} in the crates.io index (${attempt}/${poll_attempts})"
        if [ "$attempt" -lt "$poll_attempts" ]; then
            sleep "$poll_interval"
        fi
    done
    die "${name} ${version} did not become visible and unyanked in the crates.io index"
}

# Verifies that a locally packaged archive has clean VCS metadata for the
# approved tag commit, then prints its SHA-256.
verify_local_archive() {
    local name=$1 version=$2 tag_sha=$3 archive=$4 vcs sha dirty
    [ -f "$archive" ] || die "local package is missing: ${archive}"
    vcs="$(mktemp)"
    if ! tar -xOf "$archive" "${name}-${version}/.cargo_vcs_info.json" >"$vcs"; then
        rm -f "$vcs"
        die "${archive} has no .cargo_vcs_info.json"
    fi
    sha="$(jq -r '.git.sha1 // .sha1 // empty' "$vcs")"
    dirty="$(jq -r '.git.dirty // .dirty // false' "$vcs")"
    rm -f "$vcs"
    [ "$sha" = "$tag_sha" ] || die "${archive} VCS revision ${sha} is not ${tag_sha}"
    [ "$dirty" = false ] || die "${archive} was packaged from a dirty tree"
    sha256sum "$archive" | awk '{print $1}'
}

# Downloads one published archive with bounded retries. A 404 is retried
# because the index can become visible before the download endpoint.
download_archive() {
    local name=$1 version=$2 archive=$3 attempt status
    for attempt in $(seq 1 "$download_attempts"); do
        status="$(http_get "$api_base/crates/$name/$version/download" "$archive")"
        if [ "$status" = 200 ]; then
            return 0
        fi
        log "download of ${name} ${version} returned ${status} (${attempt}/${download_attempts})"
        if [ "$attempt" -lt "$download_attempts" ]; then
            sleep "$retry_interval"
        fi
    done
    return 1
}

# Verifies an already published version against the local package before a
# rerun may skip it. Checks the index checksum, the downloaded archive
# checksum, and the archive's VCS revision.
verify_published() {
    local name=$1 version=$2 tag_sha=$3 local_archive=$4
    local index_file expected local_sha archive archive_sha vcs download_sha dirty status
    index_file="$(mktemp)"
    status="$(fetch_index "$name" "$index_file")"
    [ "$status" = 200 ] || {
        rm -f "$index_file"
        die "cannot read the ${name} index while verifying ${version} (HTTP ${status})"
    }
    expected="$(jq -r --arg version "$version" \
        'select(.vers == $version) | .cksum' "$index_file")"
    [ -n "$expected" ] && [ "$expected" != null ] || {
        rm -f "$index_file"
        die "${name} ${version} is not in the crates.io index"
    }
    if [ "$(jq -r --arg version "$version" \
        'select(.vers == $version) | .yanked' "$index_file")" = true ]; then
        rm -f "$index_file"
        die "${name} ${version} is yanked; refusing to skip it"
    fi
    rm -f "$index_file"

    if ! local_sha="$(verify_local_archive "$name" "$version" "$tag_sha" "$local_archive")"; then
        die "local ${name} ${version} archive verification failed"
    fi
    [ "$local_sha" = "$expected" ] || die \
        "local ${name} ${version} checksum ${local_sha} does not match index ${expected}"

    archive="$(mktemp)"
    if ! download_archive "$name" "$version" "$archive"; then
        rm -f "$archive"
        die "could not download published ${name} ${version}"
    fi
    archive_sha="$(sha256sum "$archive" | awk '{print $1}')"
    [ "$archive_sha" = "$expected" ] || {
        rm -f "$archive"
        die "downloaded ${name} ${version} checksum ${archive_sha} does not match index ${expected}"
    }
    [ "$archive_sha" = "$local_sha" ] || {
        rm -f "$archive"
        die "published ${name} ${version} is not the locally packaged archive"
    }

    vcs="$(mktemp)"
    if ! tar -xOf "$archive" "${name}-${version}/.cargo_vcs_info.json" >"$vcs"; then
        rm -f "$archive" "$vcs"
        die "published ${name} ${version} has no .cargo_vcs_info.json"
    fi
    download_sha="$(jq -r '.git.sha1 // .sha1 // empty' "$vcs")"
    dirty="$(jq -r '.git.dirty // .dirty // false' "$vcs")"
    rm -f "$archive" "$vcs"
    [ "$download_sha" = "$tag_sha" ] || die \
        "published ${name} ${version} VCS revision ${download_sha} is not ${tag_sha}"
    [ "$dirty" = false ] || die \
        "published ${name} ${version} was packaged from a dirty tree"

    log "published ${name} ${version} matches the local archive and tag ${tag_sha}"
}

# Prints published after verifying provenance, or absent when a publish is
# needed. A yanked, inconsistent, or transient state is fatal.
decide_version() {
    local name=$1 version=$2 local_archive=$3 tag_sha=$4 state
    state="$(version_state "$name" "$version")" || die \
        "could not determine whether ${name} ${version} is published"
    case "$state" in
        published)
            verify_published "$name" "$version" "$tag_sha" "$local_archive"
            printf 'published\n'
            ;;
        absent)
            printf 'absent\n'
            ;;
        yanked)
            die "${name} ${version} is yanked"
            ;;
        *)
            die "unexpected registry state ${state} for ${name} ${version}"
            ;;
    esac
}

# Validates the stable tag and both crate versions. Prints the bare version.
check_tag() {
    local tag="${GITHUB_REF_NAME:-}" version metadata core companion
    if ! [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        die "refusing non-stable tag: ${tag:-<unset>}"
    fi
    version="${tag#v}"
    metadata="$(cargo metadata --no-deps --format-version 1)"
    core="$(jq -r '.packages[] | select(.name == "hive_metastore") | .version' <<<"$metadata")"
    companion="$(jq -r '.packages[] | select(.name == "hive_metastore_kerberos") | .version' <<<"$metadata")"
    if [ "$core" != "$version" ] || [ "$companion" != "$version" ]; then
        die "tag ${version} does not match hive_metastore ${core} and hive_metastore_kerberos ${companion}"
    fi
    printf '%s\n' "$version"
}

# Stops before any core upload when the companion has no crates.io record.
# The first publication is an explicit maintainer bootstrap; this script does
# not implement a token path.
preflight_companion() {
    local status=0
    require_crate hive_metastore_kerberos || status=$?
    if [ "$status" -eq 1 ]; then
        die "hive_metastore_kerberos is not bootstrapped on crates.io; stopping before any core upload. Publish it once with an API token and configure its trusted publisher, then rerun. See RELEASING.md."
    elif [ "$status" -ne 0 ]; then
        die "could not determine whether hive_metastore_kerberos exists; refusing to publish the core crate"
    fi
}

# Verifies an existing GitHub release or creates one only for an existing,
# approved tag.
release_github() {
    local tag=$1 repo=$2 head tag_sha remote_sha response err rc tag_name target
    head="$(git rev-parse HEAD)"
    tag_sha="$(git rev-parse "refs/tags/${tag}^{commit}" 2>/dev/null)" || die \
        "tag ${tag} does not exist locally"
    [ "$tag_sha" = "$head" ] || die "tag ${tag} points to ${tag_sha}, not HEAD ${head}"
    remote_sha="$("$gh_bin" api "repos/${repo}/commits/${tag}" --jq .sha)" || die \
        "could not read remote tag ${tag}"
    [ "$remote_sha" = "$head" ] || die \
        "remote tag ${tag} points to ${remote_sha}, not HEAD ${head}"

    err="$(mktemp)"
    set +e
    response="$("$gh_bin" api "repos/${repo}/releases/tags/${tag}" 2>"$err")"
    rc=$?
    set -e
    if [ "$rc" -ne 0 ]; then
        if grep -qE 'HTTP 404|Not Found' "$err"; then
            rm -f "$err"
            "$gh_bin" release create "$tag" --repo "$repo" --verify-tag \
                --title "$tag" --generate-notes
            return 0
        fi
        local detail
        detail="$(cat "$err")"
        rm -f "$err"
        die "could not read GitHub release ${tag}: ${detail}"
    fi
    rm -f "$err"

    tag_name="$(jq -r '.tag_name // empty' <<<"$response")"
    [ "$tag_name" = "$tag" ] || die \
        "GitHub release tag is ${tag_name}, expected ${tag}"
    [ "$(jq -r '.draft // false' <<<"$response")" = false ] || die \
        "GitHub release ${tag} is a draft"
    [ "$(jq -r '.prerelease // false' <<<"$response")" = false ] || die \
        "GitHub release ${tag} is a prerelease"
    target="$(jq -r '.target_commitish // empty' <<<"$response")"
    [ -n "$target" ] || die "GitHub release ${tag} has no target"
    if [[ "$target" =~ ^[0-9a-f]{40}$ ]]; then
        [ "$target" = "$head" ] || die \
            "GitHub release ${tag} target ${target} is not the tag commit ${head}"
    fi
    # For a release created from an existing tag, target_commitish can be a
    # branch name; the release target is the tag ref verified above.
    log "GitHub release ${tag} already exists (target ${target}); tag ${head} verified"
}

main() {
    local command="${1:-}"
    shift || true
    case "$command" in
        check-tag)
            check_tag
            ;;
        preflight-companion)
            preflight_companion
            ;;
        state)
            version_state "${1:?crate name}" "${2:?version}"
            ;;
        decide)
            decide_version "${1:?crate name}" "${2:?version}" "${3:?local archive}" "${4:?tag commit}"
            ;;
        await-index)
            await_index "${1:?crate name}" "${2:?version}"
            ;;
        verify-local)
            verify_local_archive "${1:?crate name}" "${2:?version}" "${3:?tag commit}" "${4:?local archive}"
            ;;
        verify-published)
            verify_published "${1:?crate name}" "${2:?version}" "${3:?tag commit}" "${4:?local archive}"
            ;;
        release)
            release_github "${1:?tag}" "${2:?repository}"
            ;;
        *)
            die "usage: $0 {check-tag|preflight-companion|state|decide|await-index|verify-local|verify-published|release} ..."
            ;;
    esac
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    main "$@"
fi
