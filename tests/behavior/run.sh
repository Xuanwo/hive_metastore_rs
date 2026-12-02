#!/usr/bin/env bash
# Start one pinned Hive Metastore container and run the L3 behavior suite.
#
# Required:
#   HMS_TEST_HIVE_VERSION  3.1.3 or 4.0.0
# Optional:
#   HMS_TEST_TRANSPORT     buffered (default) or framed
#   HMS_TEST_IMAGE         override the pinned image
#   HMS_TEST_CAPABILITIES  override the declared capability list
#   HMS_TEST_JAVA_LIB_CACHE  directory for extracted Hive/Hadoop jars
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

VERSION="${HMS_TEST_HIVE_VERSION:?set HMS_TEST_HIVE_VERSION (for example 3.1.3 or 4.0.0)}"
TRANSPORT="${HMS_TEST_TRANSPORT:-buffered}"
IMAGE="${HMS_TEST_IMAGE:-apache/hive:${VERSION}}"
CONTAINER="hms-behavior-$$-${RANDOM}"
MAJOR="${VERSION%%.*}"
TMP_ROOT="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
WORK="$(mktemp -d "$TMP_ROOT/hms-behavior.XXXXXX")"
LIB_CACHE="${HMS_TEST_JAVA_LIB_CACHE:-${HOME}/.cache/hive_metastore_rs/behavior-${VERSION}}"
PORT=""
CLASSES=""
JAVA_CAPABILITY=""

cleanup() {
  local status=$?
  if [ "$status" -ne 0 ] && [ -n "$CONTAINER" ]; then
    echo "behavior container logs (last 200 lines):" >&2
    docker logs --tail 200 "$CONTAINER" >&2 2>/dev/null || true
  fi
  docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
  rm -rf "$WORK"
  exit "$status"
}
trap cleanup EXIT

echo "starting ${IMAGE} with ${TRANSPORT} transport"
LOCK_TIMEOUT_SECS="${HMS_TEST_LOCK_TIMEOUT_SECS:-12}"
FRAMED="false"
if [ "$TRANSPORT" = "framed" ]; then
  FRAMED="true"
fi
if [ "$MAJOR" -ge 4 ]; then
  HOUSEKEEPER_CLASS="org.apache.hadoop.hive.metastore.txn.service.AcidHouseKeeperService"
else
  HOUSEKEEPER_CLASS="org.apache.hadoop.hive.metastore.txn.AcidHouseKeeperService"
fi

# Hive 4 reads metastore keys such as metastore.acid.housekeeper.interval from
# hive-site.xml rather than HiveConf system properties, so use the image's
# supported custom-conf mount for both versions.
CONF_DIR="$WORK/conf"
mkdir -p "$CONF_DIR"
cat > "$CONF_DIR/hive-site.xml" <<XML
<?xml version="1.0"?>
<configuration>
  <property><name>hive.metastore.thrift.framed.transport.enabled</name><value>${FRAMED}</value></property>
  <property><name>metastore.txn.timeout</name><value>${LOCK_TIMEOUT_SECS}</value></property>
  <property><name>hive.txn.timeout</name><value>${LOCK_TIMEOUT_SECS}</value></property>
  <property><name>metastore.acid.housekeeper.interval</name><value>3</value></property>
  <property><name>hive.metastore.acid.housekeeper.interval</name><value>3</value></property>
  <property><name>hive.timedout.txn.reaper.interval</name><value>3</value></property>
  <property><name>hive.timedout.txn.reaper.start</name><value>0</value></property>
  <property><name>metastore.task.threads.always</name><value>${HOUSEKEEPER_CLASS}</value></property>
</configuration>
XML

docker run -d --name "$CONTAINER" -p 127.0.0.1::9083 \
  -e SERVICE_NAME=metastore \
  -e DB_DRIVER=derby \
  -e HIVE_CUSTOM_CONF_DIR=/tmp/hive-custom-conf \
  -v "$CONF_DIR:/tmp/hive-custom-conf:ro" \
  "$IMAGE" >/dev/null

for _ in $(seq 1 180); do
  PORT="$(docker port "$CONTAINER" 9083/tcp 2>/dev/null | head -n 1 | sed 's/.*://')"
  if [ -n "$PORT" ] && timeout 2 bash -c "exec 3<>/dev/tcp/127.0.0.1/${PORT}" 2>/dev/null; then
    break
  fi
  if ! docker ps --format '{{.Names}}' | grep -qx "$CONTAINER"; then
    echo "Hive Metastore container exited before becoming ready" >&2
    exit 1
  fi
  sleep 1
done

if [ -z "$PORT" ]; then
  echo "Hive Metastore did not open a host port" >&2
  exit 1
fi

echo "Hive Metastore ${VERSION} is listening on 127.0.0.1:${PORT}"

# Compile the Java cross-client fixture. The container image ships a JRE, not
# javac, so compile on the host against the container's pinned Hive/Hadoop jars.
if command -v javac >/dev/null 2>&1; then
  mkdir -p "$WORK/classes"
  if [ ! -d "$LIB_CACHE/hive" ] || [ ! -d "$LIB_CACHE/hadoop-common" ]; then
    rm -rf "$LIB_CACHE"
    mkdir -p "$LIB_CACHE"
    docker cp "$CONTAINER:/opt/hive/lib" "$LIB_CACHE/hive" >/dev/null
    docker cp "$CONTAINER:/opt/hadoop/share/hadoop/common" "$LIB_CACHE/hadoop-common" >/dev/null
  fi
  JAVAC_CP="${LIB_CACHE}/hive/*:${LIB_CACHE}/hadoop-common/*:${LIB_CACHE}/hadoop-common/lib/*"
  javac --release 8 -proc:none -cp "$JAVAC_CP" -d "$WORK/classes" \
    tests/behavior/java/HmsCrossClient.java
  docker exec "$CONTAINER" rm -rf /tmp/hms-behavior-classes
  docker cp "$WORK/classes/." "$CONTAINER:/tmp/hms-behavior-classes/" >/dev/null
  CLASSES="/tmp/hms-behavior-classes"
  JAVA_CAPABILITY=",java_cross_client"

  # A listening socket is not readiness: Hive 4 opens the port while the
  # metastore is still initializing and resets early requests. Probe with a real
  # Thrift call before starting the Rust suite.
  JAVA_CP="${CLASSES}:/opt/hive/lib/*:/opt/hive/conf:/opt/hadoop/share/hadoop/common/*:/opt/hadoop/share/hadoop/common/lib/*:/opt/hadoop/share/hadoop/hdfs/*:/opt/hadoop/share/hadoop/hdfs/lib/*:/opt/hadoop/share/hadoop/mapreduce/*:/opt/hadoop/share/hadoop/mapreduce/lib/*:/opt/hadoop/share/hadoop/yarn/*:/opt/hadoop/share/hadoop/yarn/lib/*"
  JAVA_FLAGS=()
  if [ "$TRANSPORT" = "framed" ]; then
    JAVA_FLAGS+=("-Dhive.metastore.thrift.framed.transport.enabled=true")
  fi
  READY=0
  PROBE_LOG="$WORK/readiness.log"
  for _ in $(seq 1 120); do
    if docker exec "$CONTAINER" java "${JAVA_FLAGS[@]}" -cp "$JAVA_CP" HmsCrossClient \
      "thrift://127.0.0.1:9083" ready unused unused >"$PROBE_LOG" 2>&1; then
      READY=1
      break
    fi
    sleep 1
  done
  if [ "$READY" -ne 1 ]; then
    echo "Hive Metastore did not answer a Thrift readiness probe" >&2
    echo "last readiness output:" >&2
    tail -20 "$PROBE_LOG" >&2 || true
    exit 1
  fi
else
  if [ -n "${CI:-}" ]; then
    echo "javac is required for the behavior job's Java cross-client test" >&2
    exit 1
  fi
  echo "warning: javac not found; Java cross-client coverage is disabled" >&2
  sleep 5
fi

CAPABILITIES="${HMS_TEST_CAPABILITIES:-database_crud,table_crud,get_table_req,get_table_objects_by_name,${TRANSPORT},lock_heartbeat${JAVA_CAPABILITY}}"
if [ "$MAJOR" -ge 4 ] && [ -z "${HMS_TEST_CAPABILITIES:-}" ]; then
  CAPABILITIES="${CAPABILITIES},conditional_alter"
fi

export HMS_TEST_URI="thrift://127.0.0.1:${PORT}"
if [ -n "$CLASSES" ]; then
  export HMS_TEST_JAVA_URI="thrift://127.0.0.1:9083"
  export HMS_TEST_JAVA_CONTAINER="$CONTAINER"
  export HMS_TEST_JAVA_CLASSES="$CLASSES"
fi
export HMS_TEST_HIVE_VERSION="$VERSION"
export HMS_TEST_TRANSPORT="$TRANSPORT"
export HMS_TEST_LOCK_TIMEOUT_SECS="$LOCK_TIMEOUT_SECS"
export HMS_TEST_CAPABILITIES="$CAPABILITIES"
export HMS_TEST_REQUIRE=1
# Debug-build struct decoders use deep async state machines. Keep the L3 suite
# deterministic without changing the library's runtime stack requirements.
export RUST_MIN_STACK="${RUST_MIN_STACK:-16777216}"

echo "declared capabilities: ${CAPABILITIES}"
cargo test --workspace --tests -- --nocapture
