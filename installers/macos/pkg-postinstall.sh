#!/bin/bash
set -euo pipefail

APP_PATH="/Applications/AgentDesk.app"
if [ -d "$APP_PATH" ]; then
    chmod -R a+rX "$APP_PATH"
    if [ -f "$APP_PATH/Contents/MacOS/AgentDesk" ]; then
        chmod 755 "$APP_PATH/Contents/MacOS/AgentDesk"
    fi
fi
exit 0
