#!/usr/bin/env bash
# Tries signing in with LDAP against LLDAP, in a container that is removed afterwards:
#
#   crates/relay-server/tests/lldap/run.sh            runs tests/ldap.rs
#   crates/relay-server/tests/lldap/run.sh COMMAND    runs COMMAND with the same variables
#
# Needs Docker, curl and openssl.
set -euo pipefail
export MSYS_NO_PATHCONV=1

name="relay-test-lldap-$$"
work=$(mktemp -d)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
native() { if command -v cygpath >/dev/null; then cygpath -m "$1"; else echo "$1"; fi; }

# An authority of its own, so that RELAY_LDAP_CA_FILE is tried as well.
cd "$work"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=Relay test authority" \
  -keyout ca.key -out ca.pem 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout key.pem -out cert.csr 2>/dev/null
echo "subjectAltName=DNS:localhost" > names
openssl x509 -req -in cert.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 \
  -extfile names -out cert.pem 2>/dev/null
cd - >/dev/null

docker create --name "$name" -p 127.0.0.1::3890 -p 127.0.0.1::6360 -p 127.0.0.1::17170 \
  -e LLDAP_LDAP_BASE_DN=dc=example,dc=com -e LLDAP_LDAP_USER_PASS=test-admin-password \
  -e LLDAP_JWT_SECRET=only-for-this-test -e LLDAP_KEY_SEED=only-for-this-test \
  -e LLDAP_LDAPS_OPTIONS__ENABLED=true \
  -e LLDAP_LDAPS_OPTIONS__CERT_FILE=/certs/cert.pem -e LLDAP_LDAPS_OPTIONS__KEY_FILE=/certs/key.pem \
  lldap/lldap:stable >/dev/null
mkdir "$work/certs" && cp "$work/cert.pem" "$work/key.pem" "$work/certs/" && chmod -R a+rX "$work/certs"
docker cp "$(native "$work/certs")" "$name:/certs" >/dev/null
docker start "$name" >/dev/null
port() { docker port "$name" "$1/tcp" | head -1 | sed 's/.*://'; }
web="http://127.0.0.1:$(port 17170)"

for _ in $(seq 60); do
  token=$(curl -s "$web/auth/simple/login" -H 'Content-Type: application/json' \
    -d '{"username":"admin","password":"test-admin-password"}' | sed -n 's/.*"token":"\([^"]*\)".*/\1/p') || true
  [ -n "$token" ] && break
  sleep 0.5
done
[ -n "$token" ] || { docker logs "$name"; exit 1; }

for who in ann boss; do
  curl -s "$web/api/graphql" -H "Authorization: Bearer $token" -H 'Content-Type: application/json' \
    -d "{\"query\":\"mutation { createUser(user: {id: \\\"$who\\\", email: \\\"$who@example.com\\\"}) { id } }\"}" \
    | grep -q "\"id\":\"$who\""
  docker exec "$name" /app/lldap_set_password --base-url http://localhost:17170 \
    --admin-username admin --admin-password test-admin-password \
    --username "$who" --password "$who-password" >/dev/null
done

export RELAY_TEST_LDAP_PLAIN="ldap://localhost:$(port 3890)"
export RELAY_LDAP_URL="ldaps://localhost:$(port 6360)"
export RELAY_LDAP_CA_FILE="$(native "$work/ca.pem")"
export RELAY_LDAP_USER="uid={name},ou=people,dc=example,dc=com"
if [ $# -gt 0 ]; then "$@"; else cargo test --locked -p relay-server --test ldap -- --nocapture; fi
