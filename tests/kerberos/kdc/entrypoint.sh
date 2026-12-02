#!/bin/bash
# Disposable MIT KDC for the Kerberos integration fixtures.
#
# Creates a fresh realm on first start, adds the fixture principals and
# writes their keytabs to /keytabs, then serves the realm in the foreground.
set -euo pipefail

REALM="${REALM:-EXAMPLE.COM}"
HMS_HOST="${HMS_HOST:-localhost}"
CLIENT_PRINCIPAL="${CLIENT_PRINCIPAL:-client}"
CACHE_CLIENT_PRINCIPAL="${CACHE_CLIENT_PRINCIPAL:-cacheclient}"
CACHE_CLIENT_PASSWORD="${CACHE_CLIENT_PASSWORD:-fixture-cacheclient}"
KEYTAB_DIR="${KEYTAB_DIR:-/keytabs}"

cat > /etc/krb5.conf <<CONF
[libdefaults]
    default_realm = ${REALM}
    dns_lookup_kdc = false
    dns_lookup_realm = false
    rdns = false
    udp_preference_limit = 1
    forwardable = true

[realms]
    ${REALM} = {
        kdc = 127.0.0.1
        admin_server = 127.0.0.1
    }

[domain_realm]
    .localhost = ${REALM}
    localhost = ${REALM}
CONF

mkdir -p /var/lib/krb5kdc "${KEYTAB_DIR}"
if [ ! -f /var/lib/krb5kdc/principal ]; then
    kdb5_util create -s -P master-key
fi

rm -f "${KEYTAB_DIR}"/*.keytab

# Service principal for the metastore. The client reaches it as
# hive/${HMS_HOST}@${REALM}.
kadmin.local -q "addprinc -randkey hive/${HMS_HOST}@${REALM}" >/dev/null 2>&1 || true
kadmin.local -q "ktadd -k ${KEYTAB_DIR}/hive.keytab hive/${HMS_HOST}@${REALM}" >/dev/null

# Keytab-authenticated client principal.
kadmin.local -q "addprinc -randkey ${CLIENT_PRINCIPAL}@${REALM}" >/dev/null 2>&1 || true
kadmin.local -q "ktadd -k ${KEYTAB_DIR}/client.keytab ${CLIENT_PRINCIPAL}@${REALM}" >/dev/null

# Password-authenticated client principal used to create a file ccache with
# kinit outside this container.
kadmin.local -q "addprinc -pw ${CACHE_CLIENT_PASSWORD} ${CACHE_CLIENT_PRINCIPAL}@${REALM}" >/dev/null 2>&1 || true

chmod 0644 "${KEYTAB_DIR}"/*.keytab

echo "KDC realm ${REALM} is ready (hive/${HMS_HOST}@${REALM})"
exec krb5kdc -n
