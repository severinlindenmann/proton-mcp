#!/bin/sh
# Log Proton Mail Bridge in as the protonmcp user. Run: sudo -u protonmcp -H sh deploy/bridge-login.sh
# Unlocks protonmcp's keychain with its stored password (so macOS does not ask for it), then opens Bridge's CLI.
set -eu
[ "$(id -un)" = protonmcp ] || { echo "run as: sudo -u protonmcp -H sh deploy/bridge-login.sh"; exit 1; }
KC="$HOME/Library/Keychains/login.keychain-db"
security unlock-keychain -p "$(cat "$HOME/.config/proton-mcp/keychain-password")" "$KC"
security set-keychain-settings "$KC"
echo "Keychain unlocked. In Bridge type: login, then info, then exit."
exec "/Applications/Proton Mail Bridge.app/Contents/MacOS/bridge" --cli
