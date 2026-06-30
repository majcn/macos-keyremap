#!/usr/bin/env bash
# Stop and remove the keyremap login agent. Leaves the binary and source intact.
set -euo pipefail

LABEL="si.majcn.keyremap"
DOMAIN="gui/$(id -u)"

launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
rm -f "$HOME/Library/LaunchAgents/$LABEL.plist"
echo "Uninstalled the login agent. (Binary and source untouched.)"
