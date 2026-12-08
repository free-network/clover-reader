#!/usr/bin/env bash
# Runs ui/tests/e2e/network.spec.js against your own node and the deployed app,
# read-only: it opens a real feed from the network without signing in.
#   scripts/e2e-network.sh [app contract id]   (default: deploy-tool's web contract id)
# Needs node/npm and google-chrome (or chromium); deploy-tool for the default id.
set -euo pipefail
cd "$(dirname "$0")/.."
PORT=${WS_API_PORT:-7509}
app=${1:-$(deploy-tool get-web-contract-id 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | grep -oE '^[1-9A-HJ-NP-Za-km-z]{43,44}$' | tail -1)}
CHROME=$(command -v google-chrome || command -v chromium)
cd ui/tests/e2e
[ -d node_modules ] || PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm ci --no-audit --no-fund
NETWORK_APP_URL="http://127.0.0.1:$PORT/v1/contract/web/$app/" CHROME="$CHROME" npx playwright test network.spec.js
