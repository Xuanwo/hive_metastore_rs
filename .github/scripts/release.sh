#!/usr/bin/env bash
#
# Release helpers for the crate publication workflow.
#
# The functions in this file deliberately keep registry reads separate from
# package assembly. A transient network failure or an unreadable index document
# must never look like "this version is not published", because that would
# start an upload.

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

# A 200 response is usable only when every line is a complete index entry.
# Parse errors and schema mismatches are registry failures, not an absent
# version.
validate_index_file() {
    local index_file=$1
    jq -s -e '
        length > 0 and
        all(.[];
            type == "object" and
            (.name | type == "string") and
            (.vers | type == "string") and
            (.cksum | type == "string") and
            (.yanked | type == "boolean")
        )
    ' "$index_file" >/dev/null 2>&1
}

# Prints the index JSON entry for an exact version, or nothing. The caller must
# validate the file first.
index_entry() {
    local index_file=$1 version=$2
    jq -c --arg version "$version" 'select(.vers == $version)' "$index_file" \
        | head -n 1
}

# Prints published, absent, or yanked. Returns 2 for a transient response or an
# unreadable index document so the caller can fail instead of treating it as an
# absent version.
version_state() {
    local name=$1 version=$2 tmp status entry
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

    if ! validate_index_file "$tmp"; then
        rm -f "$tmp"
        log "unreadable crates.io index document for ${name}"
        return 2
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
# a transient or unreadable index.
require_crate() {
    local name=$1 tmp status
    tmp="$(mktemp)"
    status="$(fetch_index "$name" "$tmp")"
    if [ "$status" = 200 ] && ! validate_index_file "$tmp"; then
        rm -f "$tmp"
        log "unreadable crates.io index document for ${name}"
        return 2
    fi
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
            if ! validate_index_file "$tmp"; then
                rm -f "$tmp"
                die "crates.io index document for ${name} is unreadable"
            fi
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

# Returns the repository-relative manifest path for a workspace package.
package_manifest_path() {
    local name=$1 metadata manifest root
    metadata="$(cargo metadata --no-deps --format-version 1)"
    manifest="$(jq -r --arg name "$name" \
        '.packages[] | select(.name == $name) | .manifest_path' <<<"$metadata" \
        | head -n 1)"
    [ -n "$manifest" ] || die "cannot locate the ${name} package manifest"
    root="$(git rev-parse --show-toplevel)"
    case "$manifest" in
        "$root"/*) printf '%s\n' "${manifest#"$root"/}" ;;
        *) die "package manifest ${manifest} is outside ${root}" ;;
    esac
}

# Verifies the stable identity of a crate archive:
# - package name and version from the normalized manifest;
# - a clean VCS revision matching the approved tag;
# - every committed payload entry matching the tag content.
#
# Cargo.lock, the normalized Cargo.toml, and .cargo_vcs_info.json are generated
# per invocation and are therefore not part of the stable payload identity. A
# clean repackage may resolve a different lockfile or use a different
# toolchain while still representing the same source.
verify_archive_payload() {
    local name=$1 version=$2 tag_sha=$3 archive=$4
    local prefix="${name}-${version}/" manifest pkg_name pkg_version
    local vcs sha dirty manifest_rel package_dir count=0 entry rel archive_hash git_hash

    [ -f "$archive" ] || die "package archive is missing: ${archive}"

    manifest="$(tar -xOf "$archive" "${prefix}Cargo.toml")" || \
        die "${archive} has no ${prefix}Cargo.toml"
    pkg_name="$(awk -F' = ' '
        /^\[package\]/ { in_package = 1; next }
        /^\[/ { in_package = 0 }
        in_package && $1 == "name" { gsub(/"/, "", $2); print $2; exit }
    ' <<<"$manifest")"
    pkg_version="$(awk -F' = ' '
        /^\[package\]/ { in_package = 1; next }
        /^\[/ { in_package = 0 }
        in_package && $1 == "version" { gsub(/"/, "", $2); print $2; exit }
    ' <<<"$manifest")"
    [ "$pkg_name" = "$name" ] || die "${archive} package name is ${pkg_name}, expected ${name}"
    [ "$pkg_version" = "$version" ] || die "${archive} package version is ${pkg_version}, expected ${version}"

    vcs="$(mktemp)"
    if ! tar -xOf "$archive" "${prefix}.cargo_vcs_info.json" >"$vcs"; then
        rm -f "$vcs"
        die "${archive} has no .cargo_vcs_info.json"
    fi
    sha="$(jq -r '.git.sha1 // .sha1 // empty' "$vcs")"
    dirty="$(jq -r '.git.dirty // .dirty // false' "$vcs")"
    rm -f "$vcs"
    [ "$sha" = "$tag_sha" ] || die "${archive} VCS revision ${sha} is not ${tag_sha}"
    [ "$dirty" = false ] || die "${archive} was packaged from a dirty tree"

    manifest_rel="$(package_manifest_path "$name")"
    package_dir="$(dirname "$manifest_rel")"
    if [ "$package_dir" = "." ]; then
        package_dir=""
    else
        package_dir="${package_dir}/"
    fi
    if ! tar -tzf "$archive" | grep -x "${prefix}Cargo.toml.orig" >/dev/null; then
        die "${archive} has no ${prefix}Cargo.toml.orig"
    fi
    while IFS= read -r entry; do
        case "$entry" in
            */) continue ;;
            "${prefix}.cargo_vcs_info.json" | "${prefix}Cargo.lock" | "${prefix}Cargo.toml")
                continue
                ;;
            "${prefix}Cargo.toml.orig")
                archive_hash="$(tar -xOf "$archive" "$entry" | sha256sum | awk '{print $1}')"
                git_hash="$(git show "${tag_sha}:${manifest_rel}" | sha256sum | awk '{print $1}')"
                [ "$archive_hash" = "$git_hash" ] || \
                    die "${archive} Cargo.toml.orig differs from ${tag_sha}:${manifest_rel}"
                count=$((count + 1))
                continue
                ;;
        esac
        case "$entry" in
            "$prefix"*) ;;
            *) die "${archive} contains an unexpected path: ${entry}" ;;
        esac
        rel="${entry#"$prefix"}"
        git cat-file -e "${tag_sha}:${package_dir}${rel}" 2>/dev/null || \
            die "${archive} entry ${package_dir}${rel} is not tracked at ${tag_sha}"
        archive_hash="$(tar -xOf "$archive" "$entry" | sha256sum | awk '{print $1}')"
        git_hash="$(git show "${tag_sha}:${package_dir}${rel}" | sha256sum | awk '{print $1}')"
        [ "$archive_hash" = "$git_hash" ] || \
            die "${archive} entry ${package_dir}${rel} differs from ${tag_sha}"
        count=$((count + 1))
    done < <(tar -tzf "$archive")
    [ "$count" -gt 0 ] || die "${archive} has no committed payload"
}

# Verifies that a locally packaged archive represents the approved tag and
# prints its SHA-256 for diagnostics. The checksum is not used as the identity
# of a previous publication.
verify_local_archive() {
    local name=$1 version=$2 tag_sha=$3 archive=$4
    verify_archive_payload "$name" "$version" "$tag_sha" "$archive"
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

# Verifies an already published version before a rerun may skip it. The
# registry identity is the exact index checksum and downloaded archive. The
# source identity is the tag revision plus committed payload; a regenerated
# lockfile or toolchain does not change it.
verify_published() {
    local name=$1 version=$2 tag_sha=$3
    local index_file status expected archive archive_sha
    index_file="$(mktemp)"
    status="$(fetch_index "$name" "$index_file")"
    [ "$status" = 200 ] || {
        rm -f "$index_file"
        die "cannot read the ${name} index while verifying ${version} (HTTP ${status})"
    }
    if ! validate_index_file "$index_file"; then
        rm -f "$index_file"
        die "crates.io index document for ${name} is unreadable"
    fi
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

    verify_archive_payload "$name" "$version" "$tag_sha" "$archive"
    rm -f "$archive"
    log "published ${name} ${version} matches the registry checksum and tag ${tag_sha} payload"
}

# Prints published after verifying provenance, or absent when a publish is
# needed. A yanked, unreadable, inconsistent, or transient state is fatal.
decide_version() {
    local name=$1 version=$2 tag_sha=$3 state
    state="$(version_state "$name" "$version")" || die \
        "could not determine whether ${name} ${version} is published"
    case "$state" in
        published)
            verify_published "$name" "$version" "$tag_sha"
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

# Controlled stop before companion OIDC when the companion has no crates.io
# record. The core version is already published and visible in the index at
# this point. The first companion publication runs from the same tag outside
# this workflow; this script does not implement a token path.
preflight_companion() {
    local version="${1:-}" status=0
    require_crate hive_metastore_kerberos || status=$?
    if [ "$status" -eq 1 ]; then
        if [ -n "$version" ]; then
            die "hive_metastore ${version} is published, but hive_metastore_kerberos has no crates.io record; stopping before companion OIDC. Publish the first hive_metastore_kerberos version from this tag outside this workflow, configure its trusted publisher, and re-run this tag workflow. See RELEASING.md."
        else
            die "hive_metastore_kerberos has no crates.io record; stopping before companion OIDC. Publish the first hive_metastore_kerberos version from this tag outside this workflow, configure its trusted publisher, and re-run this tag workflow. See RELEASING.md."
        fi
    elif [ "$status" -ne 0 ]; then
        die "could not determine whether hive_metastore_kerberos exists; refusing to continue to companion OIDC"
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
            preflight_companion "${1:-}"
            ;;
        state)
            version_state "${1:?crate name}" "${2:?version}"
            ;;
        decide)
            decide_version "${1:?crate name}" "${2:?version}" "${3:?tag commit}"
            ;;
        await-index)
            await_index "${1:?crate name}" "${2:?version}"
            ;;
        verify-local)
            verify_local_archive "${1:?crate name}" "${2:?version}" "${3:?tag commit}" "${4:?local archive}"
            ;;
        verify-published)
            verify_published "${1:?crate name}" "${2:?version}" "${3:?tag commit}"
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
