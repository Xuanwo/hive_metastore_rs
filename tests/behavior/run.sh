#!/usr/bin/env bash
# Start one pinned Hive Metastore container and run the L3 behavior suite.
#
# Required:
#   HMS_TEST_HIVE_VERSION  2.3.7, 3.1.3 or 4.0.0
# Optional:
#   HMS_TEST_TRANSPORT     buffered (default) or framed
#   HMS_TEST_IMAGE         override the pinned image
#   HMS_TEST_SCOPE         full (default), core, or default_catalog; core runs the
#                          behavior and partition targets, default_catalog runs the
#                          non-hive-default routing target
#   HMS_TEST_CAPABILITIES  override the declared capability list
#   HMS_TEST_JAVA_LIB_CACHE  directory for extracted Hive/Hadoop jars
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

VERSION="${HMS_TEST_HIVE_VERSION:?set HMS_TEST_HIVE_VERSION (for example 2.3.7, 3.1.3 or 4.0.0)}"
TRANSPORT="${HMS_TEST_TRANSPORT:-buffered}"
SCOPE="${HMS_TEST_SCOPE:-full}"
CONTAINER="hms-behavior-$$-${RANDOM}"
MAJOR="${VERSION%%.*}"
if [ "$MAJOR" -lt 3 ]; then
  # There is no official Apache Hive 2.3 image. This image is pinned by digest
  # and contains the official Hive 2.3.7 and Hadoop 2.7.4 binary distributions.
  DEFAULT_IMAGE="godatadriven/hive-metastore@sha256:e7ca1a60d7912ab53a8d9d8288f6d9b63a5821e2b9255037d3fc036d8931f8c1"
else
  DEFAULT_IMAGE="apache/hive:${VERSION}"
fi
IMAGE="${HMS_TEST_IMAGE:-$DEFAULT_IMAGE}"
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
if [ "$MAJOR" -lt 3 ] && [ -n "${HMS_TEST_DEFAULT_CATALOG:-}" ]; then
  echo "HMS_TEST_DEFAULT_CATALOG requires Hive 3.1.3 or later" >&2
  exit 1
fi
DEFAULT_CATALOG_PROPERTY=""
if [ -n "${HMS_TEST_DEFAULT_CATALOG:-}" ]; then
  DEFAULT_CATALOG_PROPERTY="<property><name>metastore.catalog.default</name><value>${HMS_TEST_DEFAULT_CATALOG}</value></property>"
fi
if [ "$MAJOR" -lt 3 ]; then
  cat > "$CONF_DIR/hive-site.xml" <<XML
<?xml version="1.0"?>
<configuration>
  <property><name>hive.metastore.thrift.framed.transport.enabled</name><value>${FRAMED}</value></property>
  <property><name>javax.jdo.option.ConnectionURL</name><value>jdbc:derby:;databaseName=/tmp/hms-behavior-metastore_db;create=true</value></property>
  <property><name>javax.jdo.option.ConnectionDriverName</name><value>org.apache.derby.jdbc.EmbeddedDriver</value></property>
  <property><name>hive.metastore.warehouse.dir</name><value>/tmp/hms-behavior-warehouse</value></property>
</configuration>
XML
else
  cat > "$CONF_DIR/hive-site.xml" <<XML
<?xml version="1.0"?>
<configuration>
  <property><name>hive.metastore.thrift.framed.transport.enabled</name><value>${FRAMED}</value></property>
  ${DEFAULT_CATALOG_PROPERTY}
  <property><name>hive.metastore.warehouse.dir</name><value>/tmp/hms-behavior-warehouse</value></property>
  <property><name>metastore.txn.timeout</name><value>${LOCK_TIMEOUT_SECS}</value></property>
  <property><name>hive.txn.timeout</name><value>${LOCK_TIMEOUT_SECS}</value></property>
  <property><name>metastore.acid.housekeeper.interval</name><value>3</value></property>
  <property><name>hive.metastore.acid.housekeeper.interval</name><value>3</value></property>
  <property><name>hive.timedout.txn.reaper.interval</name><value>3</value></property>
  <property><name>hive.timedout.txn.reaper.start</name><value>0</value></property>
  <property><name>metastore.task.threads.always</name><value>${HOUSEKEEPER_CLASS}</value></property>
</configuration>
XML
fi

if [ "$MAJOR" -lt 3 ]; then
  # The 2.3 image does not provide the SERVICE_NAME entrypoint. Copy the
  # custom configuration into HIVE_HOME/conf, initialize Derby, and start the
  # metastore explicitly. schematool and hive are called by absolute path
  # because a login shell does not always preserve the image's PATH.
  docker run -d --name "$CONTAINER" -p 127.0.0.1::9083 \
    -v "$CONF_DIR:/tmp/hive-custom-conf:ro" \
    --entrypoint bash "$IMAGE" -lc \
    'cp /tmp/hive-custom-conf/hive-site.xml "$HIVE_HOME/conf/hive-site.xml"; "$HIVE_HOME/bin/schematool" -dbType derby -initSchema; exec "$HIVE_HOME/bin/hive" --service metastore' >/dev/null
else
  docker run -d --name "$CONTAINER" -p 127.0.0.1::9083 \
    -e SERVICE_NAME=metastore \
    -e DB_DRIVER=derby \
    -e HIVE_CUSTOM_CONF_DIR=/tmp/hive-custom-conf \
    -v "$CONF_DIR:/tmp/hive-custom-conf:ro" \
    "$IMAGE" >/dev/null
fi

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
  HIVE_HOME_IN_CONTAINER="$(docker exec "$CONTAINER" printenv HIVE_HOME 2>/dev/null || true)"
  HADOOP_HOME_IN_CONTAINER="$(docker exec "$CONTAINER" printenv HADOOP_HOME 2>/dev/null || true)"
  : "${HIVE_HOME_IN_CONTAINER:=/opt/hive}"
  : "${HADOOP_HOME_IN_CONTAINER:=/opt/hadoop}"
  if [ ! -d "$LIB_CACHE/hive" ] || [ ! -d "$LIB_CACHE/hadoop-common" ]; then
    rm -rf "$LIB_CACHE"
    mkdir -p "$LIB_CACHE"
    docker cp "$CONTAINER:${HIVE_HOME_IN_CONTAINER}/lib" "$LIB_CACHE/hive" >/dev/null
    docker cp "$CONTAINER:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/common" "$LIB_CACHE/hadoop-common" >/dev/null
  fi
  JAVAC_CP="${LIB_CACHE}/hive/*:${LIB_CACHE}/hadoop-common/*:${LIB_CACHE}/hadoop-common/lib/*"
  javac --release 8 -proc:none -cp "$JAVAC_CP" -d "$WORK/classes" \
    tests/behavior/java/HmsCrossClient.java
  docker exec "$CONTAINER" rm -rf /tmp/hms-behavior-classes
  docker cp "$WORK/classes/." "$CONTAINER:/tmp/hms-behavior-classes/" >/dev/null
  CLASSES="/tmp/hms-behavior-classes"
  if [ "$SCOPE" != "core" ]; then
    JAVA_CAPABILITY=",java_cross_client"
  fi

  # A listening socket is not readiness: Hive 4 opens the port while the
  # metastore is still initializing and resets early requests. Probe with a real
  # Thrift call before starting the Rust suite.
  JAVA_CP="${CLASSES}:${HIVE_HOME_IN_CONTAINER}/lib/*:${HIVE_HOME_IN_CONTAINER}/conf:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/common/*:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/common/lib/*:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/hdfs/*:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/hdfs/lib/*:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/mapreduce/*:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/mapreduce/lib/*:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/yarn/*:${HADOOP_HOME_IN_CONTAINER}/share/hadoop/yarn/lib/*"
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

CATALOG_CAPABILITY="catalog_unsupported"
if [ "$(printf '%s\n3.1.3\n' "$VERSION" | sort -V | head -n 1)" = "3.1.3" ]; then
  CATALOG_CAPABILITY="catalog_crud"
fi
CAPABILITIES="${HMS_TEST_CAPABILITIES:-database_crud,table_crud,get_table_req,get_table_objects_by_name,partition_crud,${CATALOG_CAPABILITY},${TRANSPORT},lock_heartbeat,transaction_lifecycle${JAVA_CAPABILITY}}"
if [ "$MAJOR" -ge 4 ] && [ -z "${HMS_TEST_CAPABILITIES:-}" ]; then
  CAPABILITIES="${CAPABILITIES},conditional_alter"
fi

export HMS_TEST_URI="thrift://127.0.0.1:${PORT}"
if [ -n "$CLASSES" ] && [ "$SCOPE" != "core" ]; then
  export HMS_TEST_JAVA_URI="thrift://127.0.0.1:9083"
  export HMS_TEST_JAVA_CONTAINER="$CONTAINER"
  export HMS_TEST_JAVA_CLASSES="$CLASSES"
fi
export HMS_TEST_HIVE_VERSION="$VERSION"
export HMS_TEST_TRANSPORT="$TRANSPORT"
export HMS_TEST_DEFAULT_CATALOG="${HMS_TEST_DEFAULT_CATALOG:-}"
export HMS_TEST_SCOPE="$SCOPE"
export HMS_TEST_LOCK_TIMEOUT_SECS="$LOCK_TIMEOUT_SECS"
export HMS_TEST_CAPABILITIES="$CAPABILITIES"
export HMS_TEST_REQUIRE=1

echo "declared capabilities: ${CAPABILITIES}"
if [ "$SCOPE" = "core" ]; then
  TEST_ARGS=(--test behavior)
  # tests/behavior_partition.rs belongs to #44; include it as soon as it exists.
  if [ -f tests/behavior_partition.rs ]; then
    TEST_ARGS+=(--test behavior_partition)
  fi
  # #45 statistics includes the Hive 2.3 explicit-catalog rejection case.
  if [ -f tests/behavior_statistics.rs ]; then
    TEST_ARGS+=(--test behavior_statistics)
  fi
elif [ "$SCOPE" = "default_catalog" ]; then
  TEST_ARGS=(--test behavior_default_catalog)
  # #45 statistics exercises omitted and explicit catalog routing under the
  # non-hive default.
  if [ -f tests/behavior_statistics.rs ]; then
    TEST_ARGS+=(--test behavior_statistics)
  fi
else
  TEST_ARGS=(--workspace --tests)
fi
cargo test "${TEST_ARGS[@]}" -- --nocapture
