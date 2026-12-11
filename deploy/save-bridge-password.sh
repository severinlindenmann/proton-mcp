#!/bin/sh
# Saves the Bridge password (from `info` in Bridge's CLI) for proton-mcp. Run:
#   sudo -u protonmcp -H sh deploy/save-bridge-password.sh
set -eu
[ "$(id -un)" = protonmcp ] || { echo "run as: sudo -u protonmcp -H sh deploy/save-bridge-password.sh"; exit 1; }
umask 077
printf 'Paste the Bridge password (it stays hidden), then press Enter: '
stty -echo 2>/dev/null || true
read -r pw
stty echo 2>/dev/null || true
echo
[ -n "$pw" ] || { echo "Nothing pasted; nothing saved."; exit 1; }
printf '%s\n' "$pw" > "$HOME/.config/proton-mcp/bridge-password"
echo "Saved ($(printf '%s' "$pw" | wc -c | tr -d ' ') characters)."
