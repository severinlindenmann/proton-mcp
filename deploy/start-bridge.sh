#!/bin/sh
# Runs Proton Mail Bridge headless as the protonmcp user (started by launchd).
# Bridge keeps its vault key in the user's login keychain; a background user has no GUI login that unlocks it,
# so the keychain password is kept in a file only protonmcp can read.
set -eu
CONF="$HOME/.config/proton-mcp"
KC="$HOME/Library/Keychains/login.keychain-db"
if [ -f "$CONF/keychain-password" ]; then
  security unlock-keychain -p "$(cat "$CONF/keychain-password")" "$KC"
  security set-keychain-settings "$KC"   # no auto-lock
fi
exec "/Applications/Proton Mail Bridge.app/Contents/MacOS/bridge" --noninteractive
