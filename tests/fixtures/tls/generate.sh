#!/bin/sh
# Regenerates the test-only TLS certificates of the MongoDB integration tests:
# a CA and a server certificate signed by it, both EC P-256, valid for 100
# years. The server's names are localhost, mongo60, mongo80 and 127.0.0.1.
#
#   tests/fixtures/tls/generate.sh
#
# Writes ca.pem (the CA certificate) and server.pem (the server certificate
# followed by its key, the form of mongod's --tlsCertificateKeyFile) next to
# this script. The CA key is deleted: nothing else is ever signed with it.

set -eu

dir=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM

days=36500

openssl ecparam -name prime256v1 -genkey -noout -out "$work/ca.key"
openssl req -x509 -new -key "$work/ca.key" -sha256 -days "$days" \
    -subj "/CN=DatabaseTUI test CA" \
    -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -out "$work/ca.pem"

openssl ecparam -name prime256v1 -genkey -noout -out "$work/server.key"
openssl req -new -key "$work/server.key" -subj "/CN=mongo" -out "$work/server.csr"
cat > "$work/server.ext" <<'EXT'
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=serverAuth
subjectAltName=DNS:localhost,DNS:mongo60,DNS:mongo80,IP:127.0.0.1
EXT
openssl x509 -req -in "$work/server.csr" -CA "$work/ca.pem" -CAkey "$work/ca.key" \
    -CAcreateserial -sha256 -days "$days" -extfile "$work/server.ext" \
    -out "$work/server.crt"

cp "$work/ca.pem" "$dir/ca.pem"
cat "$work/server.crt" "$work/server.key" > "$dir/server.pem"
# The CA key goes with $work.
