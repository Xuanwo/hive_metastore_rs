#!/usr/bin/env bash
# Start a disposable MIT KDC and SASL-enabled Hive Metastore, run the L4
# Kerberos suite for every RFC 4752 security layer, then tear everything down.
#
# Requirements: Docker with Compose, a Rust toolchain, and libkrb5-dev (the
# `gssapi_krb5` and `krb5` development libraries) for the host-side build.
#
# Environment:
#   HMS_KERBEROS_IMAGE      Hive image (default apache/hive:3.1.3)
#   HMS_KERBEROS_SKIP_CORE  set to 1 to skip the no-krb5 core build check
#   HMS_KERBEROS_QOPS       space-separated layers (default: auth auth-int auth-conf)
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

IMAGE="${HMS_KERBEROS_IMAGE:-apache/hive:3.1.3}"
QOPS="${HMS_KERBEROS_QOPS:-auth auth-int auth-conf}"
PROJECT="hms-kerberos-$$-${RANDOM}"
ROOT="tests/kerberos"
WORK="$ROOT/work"
TMP_ROOT="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
LOG_DIR="$(mktemp -d "$TMP_ROOT/hms-kerberos.XXXXXX")"
CACHE_PASSWORD="fixture-cacheclient"

compose() {
  docker compose -p "$PROJECT" -f "$ROOT/docker-compose.yml" "$@"
}

cleanup() {
  local status=$?
  if [ "$status" -ne 0 ]; then
    for qop in $QOPS; do
      echo "=== hms-$qop logs (last 120 lines) ===" >&2
      compose logs --tail 120 "hms-$qop" >&2 2>/dev/null || true
    done
    echo "=== kdc logs (last 60 lines) ===" >&2
    compose logs --tail 60 kdc >&2 2>/dev/null || true
  fi
  compose down --remove-orphans >/dev/null 2>&1 || true
  rm -rf "$WORK" "$LOG_DIR"
  exit "$status"
}
trap cleanup EXIT

rm -rf "$WORK"
mkdir -p "$WORK/keytabs"

# HMS-side Kerberos configuration. The KDC is reachable by its Compose service
# name; `run.sh` uses the host-published port for the test process.
cat > "$WORK/krb5.hms.conf" <<'CONF'
[libdefaults]
    default_realm = EXAMPLE.COM
    dns_lookup_kdc = false
    dns_lookup_realm = false
    rdns = false
    dns_canonicalize_hostname = false
    udp_preference_limit = 1

[realms]
    EXAMPLE.COM = {
        kdc = kdc
    }
CONF

protection_for() {
  case "$1" in
    auth) echo authentication ;;
    auth-int) echo integrity ;;
    auth-conf) echo privacy ;;
    *) echo "unknown QOP: $1" >&2; exit 1 ;;
  esac
}

for qop in $QOPS; do
  protection="$(protection_for "$qop")"
  mkdir -p "$WORK/conf-$qop"
  cat > "$WORK/conf-$qop/core-site.xml" <<'XML'
<?xml version="1.0"?>
<configuration>
  <property><name>hadoop.security.authentication</name><value>kerberos</value></property>
</configuration>
XML
  cat > "$WORK/conf-$qop/hive-site.xml" <<XML
<?xml version="1.0"?>
<configuration>
  <property><name>hive.metastore.sasl.enabled</name><value>true</value></property>
  <property><name>hive.metastore.kerberos.keytab.file</name><value>/keytabs/hive.keytab</value></property>
  <property><name>hive.metastore.kerberos.principal</name><value>hive/localhost@EXAMPLE.COM</value></property>
  <property><name>hadoop.rpc.protection</name><value>${protection}</value></property>
  <property><name>hive.metastore.warehouse.dir</name><value>/tmp/hive-metastore-${qop}</value></property>
</configuration>
XML
done

echo "starting the MIT KDC"
compose build kdc
compose up -d --wait kdc

echo "creating the file credential cache with kinit"
printf '%s\n' "$CACHE_PASSWORD" | \
  compose exec -T kdc bash -c 'kinit -c /keytabs/krb5cc_cacheclient "$0" && chmod 0644 /keytabs/krb5cc_cacheclient' \
    cacheclient@EXAMPLE.COM
# The cache is written by the container's root user. The test process only
# needs to read it; it never writes to the fixture.
ls -l "$WORK/keytabs"

export KRB5_CONFIG="$PWD/$ROOT/krb5.client.conf"
export HMS_KERBEROS_KEYTAB="$PWD/$WORK/keytabs/client.keytab"
export HMS_KERBEROS_KEYTAB_PRINCIPAL="client@EXAMPLE.COM"
export HMS_KERBEROS_CCACHE="$PWD/$WORK/keytabs/krb5cc_cacheclient"
export HMS_KERBEROS_REQUIRE=1

if [ "${HMS_KERBEROS_SKIP_CORE:-0}" != "1" ]; then
  echo "checking that the core crate has no native Kerberos dependency"
  cargo tree -p hive_metastore -e normal,build --prefix none \
    | awk '{print $1}' | sort -u > "$LOG_DIR/core-deps"
  if grep -Eq '^(libgssapi|libgssapi-sys|gssapi|gssapi-sys|krb5|krb5-sys)$' "$LOG_DIR/core-deps"; then
    echo "the core crate depends on a native Kerberos crate:" >&2
    cat "$LOG_DIR/core-deps" >&2
    exit 1
  fi
  # `rust:1.85` ships krb5 development headers, which made the old check
  # vacuous. The slim image has no krb5 headers or development link names, so
  # verify that absence explicitly before building the core.
  docker run --rm \
    -v "$PWD:/src:ro" \
    -w /src \
    -e CARGO_TARGET_DIR=/tmp/target \
    rust:1.85-slim \
    sh -c '
      set -eu
      if command -v krb5-config >/dev/null 2>&1; then
        echo "unexpected krb5-config in the no-krb5 image" >&2
        exit 1
      fi
      if [ -e /usr/include/gssapi/gssapi.h ] || [ -e /usr/include/krb5.h ]; then
        echo "unexpected krb5 headers in the no-krb5 image" >&2
        exit 1
      fi
      if find /usr/lib /lib -maxdepth 5 \( -name "libgssapi_krb5.so" -o -name "libkrb5.so" \) 2>/dev/null | grep -q .; then
        echo "unexpected krb5 development libraries in the no-krb5 image" >&2
        exit 1
      fi
      echo "verified: no krb5 headers or development link libraries"
      cargo build --locked -p hive_metastore
      # An rlib alone proves nothing at link time. Build a minimal default
      # consumer binary against the path dependency so the check covers the
      # ordinary consumer link, which would fail if the core ever linked a
      # native Kerberos library.
      mkdir -p /tmp/no-krb5-consumer/src
      cat > /tmp/no-krb5-consumer/Cargo.toml <<EOF
[package]
name = "no-krb5-consumer"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
hive_metastore = { path = "/src" }

[workspace]
EOF
      cat > /tmp/no-krb5-consumer/src/main.rs <<EOF
fn main() {
    let _ = hive_metastore::Client::builder();
}
EOF
      cd /tmp/no-krb5-consumer
      cargo build --quiet
      echo "verified: a default consumer links without krb5"
    '
fi

echo "building the Kerberos-aware test target"
cargo test -p hive_metastore_kerberos --test kerberos_e2e --no-run

for qop in $QOPS; do
  service="hms-$qop"
  case "$qop" in
    auth) PORT=19083 ;;
    auth-int) PORT=19084 ;;
    auth-conf) PORT=19085 ;;
    *) echo "unknown QOP: $qop" >&2; exit 1 ;;
  esac
  echo "starting $service ($IMAGE, hadoop.rpc.protection=$qop)"
  compose up -d "$service"

  ready=0
  for _ in $(seq 1 240); do
    if timeout 2 bash -c "exec 3<>/dev/tcp/127.0.0.1/${PORT}" 2>/dev/null; then
      ready=1
      break
    fi
    if ! compose ps --status running --format '{{.Service}}' | grep -qx "$service"; then
      echo "$service exited before becoming ready" >&2
      exit 1
    fi
    sleep 1
  done
  if [ "$ready" -ne 1 ]; then
    echo "$service did not open port ${PORT}" >&2
    exit 1
  fi

  echo "running the L4 suite for $qop"
  HMS_KERBEROS_URI="thrift://localhost:${PORT}" \
  HMS_KERBEROS_QOP="$qop" \
    cargo test -p hive_metastore_kerberos --test kerberos_e2e -- --nocapture --test-threads=1

  compose stop "$service" >/dev/null
done

echo "all Kerberos L4 layers passed"
