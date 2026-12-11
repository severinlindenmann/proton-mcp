#!/bin/sh
# Started by launchd as root: runs start-bridge.sh as protonmcp inside protonmcp's own bootstrap session.
set -eu
U=$(id -u protonmcp)
exec /bin/launchctl asuser "$U" /usr/bin/sudo -u protonmcp -H /usr/local/libexec/proton-mcp/start-bridge.sh
