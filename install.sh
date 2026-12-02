#!/usr/bin/env bash
# Build keyremap and install it as a login agent (starts at login, restarts if
# it dies). Re-run any time to update. Uninstall with ./uninstall.sh.
set -euo pipefail

LABEL="si.majcn.keyremap"
SIGN_ID="keyremap-dev" # self-signed Code Signing cert (see README); keeps TCC grants stable
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)" # -P resolves the symlink
BIN="$DIR/target/release/keyremap"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
LOG="$HOME/Library/Logs/keyremap"
DOMAIN="gui/$(id -u)"
KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"

echo "==> Building release binary"
( cd "$DIR" && cargo build --release )

echo "==> Code-signing with '$SIGN_ID' (stable identity → permissions survive rebuilds)"
if security find-identity -p codesigning | grep -q "$SIGN_ID"; then # no -v: self-signed certs are untrusted
    # Unlock the keychain and authorize codesign to use the key, so signing
    # doesn't pop a GUI prompt (or fail headless). `|| KCPASS=""` so EOF doesn't
    # abort under set -e; a wrong/blank password just falls back to codesign's prompt.
    read -r -s -p "Login keychain password (for signing): " KCPASS || KCPASS=""
    echo
    if [ -n "$KCPASS" ]; then
        security unlock-keychain -p "$KCPASS" "$KEYCHAIN" || true
        security set-key-partition-list -S apple-tool:,apple: -s -k "$KCPASS" "$KEYCHAIN" >/dev/null 2>&1 || true
    fi
    codesign --force --sign "$SIGN_ID" --identifier "$LABEL" "$BIN"
else
    echo "   WARNING: no '$SIGN_ID' code-signing certificate found."
    echo "   Create it once: Keychain Access → Certificate Assistant → Create a Certificate"
    echo "   (name '$SIGN_ID', type 'Code Signing', Self-Signed Root). Without it, you must"
    echo "   re-grant Accessibility + Input Monitoring after every rebuild."
fi

echo "==> Writing $PLIST"
mkdir -p "$HOME/Library/LaunchAgents"
cat > "$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>             <string>$LABEL</string>
    <key>ProgramArguments</key>  <array><string>$BIN</string></array>
    <key>EnvironmentVariables</key> <dict><key>RUST_LOG</key><string>warn</string></dict>
    <key>RunAtLoad</key>         <true/>
    <key>KeepAlive</key>         <true/>
    <key>StandardOutPath</key>   <string>$LOG.out.log</string>
    <key>StandardErrorPath</key> <string>$LOG.err.log</string>
</dict>
</plist>
EOF

echo "==> (Re)loading agent"
launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
launchctl bootstrap "$DOMAIN" "$PLIST" 2>/dev/null || true # tolerate the unload race
launchctl kickstart -k "$DOMAIN/$LABEL"                     # starts it / restarts if loaded

cat <<EOF

Installed — keyremap will start at login.

One-time permissions (grant to the BINARY, since launchd runs it, not a terminal):
  System Settings → Privacy & Security →
    • Accessibility    → +  $BIN
    • Input Monitoring → +  $BIN
Then re-kick it:  launchctl kickstart -k $DOMAIN/$LABEL

Logs:  tail -f $LOG.err.log
EOF
