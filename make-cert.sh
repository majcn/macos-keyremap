#!/usr/bin/env bash
# Create a local self-signed code-signing identity 'keyremap-dev' WITHOUT
# Keychain Assistant. Run once. install.sh then signs each build with it, so
# TCC (Accessibility / Input Monitoring) grants survive rebuilds.
set -euo pipefail

NAME="keyremap-dev"
KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

if security find-identity -p codesigning | grep -q "$NAME"; then # no -v: self-signed certs are untrusted
    echo "Identity '$NAME' already exists — nothing to do."
    exit 0
fi

cat > "$TMP/cert.cnf" <<'EOF'
[req]
distinguished_name = dn
x509_extensions    = v3
prompt             = no
[dn]
CN = keyremap-dev
[v3]
basicConstraints   = critical,CA:false
keyUsage           = critical,digitalSignature
extendedKeyUsage   = critical,codeSigning
EOF

echo "==> Generating self-signed code-signing certificate"
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
    -keyout "$TMP/key.pem" -out "$TMP/cert.pem" -config "$TMP/cert.cnf"
# -legacy: OpenSSL 3's default PKCS#12 MAC is unreadable by macOS `security`
# import ("MAC verification failed"); legacy algs + a real password fix it.
P12_PASS="keyremap"
openssl pkcs12 -export -legacy -inkey "$TMP/key.pem" -in "$TMP/cert.pem" \
    -out "$TMP/$NAME.p12" -passout "pass:$P12_PASS"

echo "==> Importing into login keychain (granting codesign access)"
security import "$TMP/$NAME.p12" -k "$KEYCHAIN" -P "$P12_PASS" -T /usr/bin/codesign

echo
echo "Done. Now run ./install.sh."
echo "The first signing pops a keychain prompt — click 'Always Allow'."
