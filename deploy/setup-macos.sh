#!/bin/sh
# One-time setup on the Mac, run by the owner: sudo sh deploy/setup-macos.sh
# Makes the protonmcp user, installs the binary and the two launchd services. It does not log Bridge in:
# that is the owner's step afterwards (see README, "Log Bridge in").
set -eu
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="$HERE/../target/release/proton-mcp"
[ -x "$BIN" ] || { echo "build first: cargo build --release"; exit 1; }
[ -d "/Applications/Proton Mail Bridge.app" ] || { echo "install Bridge first: brew install --cask proton-mail-bridge"; exit 1; }

U=protonmcp
H=/Users/$U
if ! id "$U" >/dev/null 2>&1; then
  PW="$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 32)"
  sysadminctl -addUser "$U" -fullName "Proton MCP" -password "$PW" -home "$H"
  createhomedir -c -u "$U" >/dev/null
  dscl . -create "/Users/$U" IsHidden 1
  # A standard, hidden user that cannot log in at the login window.
  dscl . -create "/Users/$U" UserShell /usr/bin/false
  install -d -o "$U" -g staff -m 700 "$H/.config" "$H/.config/proton-mcp" "$H/Library/Logs"
  # Its login keychain, which Bridge needs; the password stays readable only by protonmcp.
  sudo -u "$U" -H security create-keychain -p "$PW" "$H/Library/Keychains/login.keychain-db" 2>/dev/null || true
  sudo -u "$U" -H security default-keychain -s "$H/Library/Keychains/login.keychain-db"
  printf '%s' "$PW" > "$H/.config/proton-mcp/keychain-password"
  chown "$U":staff "$H/.config/proton-mcp/keychain-password"
  chmod 600 "$H/.config/proton-mcp/keychain-password"
  unset PW
fi
chmod 700 "$H"

# Binaries owned by root, so an agent running as the owner cannot swap them.
install -d -o root -g wheel -m 755 /usr/local/bin /usr/local/libexec/proton-mcp
install -o root -g wheel -m 755 "$BIN" /usr/local/bin/proton-mcp
install -o root -g wheel -m 755 "$HERE/start-bridge.sh" /usr/local/libexec/proton-mcp/start-bridge.sh
install -o root -g wheel -m 755 "$HERE/run-as-protonmcp.sh" /usr/local/libexec/proton-mcp/run-as-protonmcp.sh

for s in bridge server; do
  install -o root -g wheel -m 644 "$HERE/launchd/io.github.proton-mcp.$s.plist" "/Library/LaunchDaemons/io.github.proton-mcp.$s.plist"
done
launchctl bootstrap system /Library/LaunchDaemons/io.github.proton-mcp.bridge.plist 2>/dev/null || launchctl kickstart -k system/io.github.proton-mcp.bridge
echo "Done. Next: log Bridge in (README), then write the config and start proton-mcp:"
echo "  sudo launchctl bootstrap system /Library/LaunchDaemons/io.github.proton-mcp.server.plist"
