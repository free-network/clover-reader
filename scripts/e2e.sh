#!/usr/bin/env bash
# Runs the Playwright test in ui/tests/e2e against a throwaway local Freenet node:
#   - `freenet local` on port 7600 with its own config and data dirs,
#   - `deploy-tool` with a throwaway XDG_CONFIG_HOME (your ~/.config keys and
#     your node on 7509 are not touched): the app, and a test website with a
#     feed (ui/tests/e2e/site),
#   - Playwright driving the system's Chrome; the test plays Viso's callback.
# Needs the dev shell (deploy-tool, dx) plus freenet, google-chrome (or
# chromium) and node/npm.
set -euo pipefail
cd "$(dirname "$0")/.."
PORT=7600
# deploy-tool builds under $TMPDIR: keep one build dir across runs
export TMPDIR="${CARGO_TARGET_DIR:-$PWD/target}/e2e-tmp"
mkdir -p "$TMPDIR"
CHROME=$(command -v google-chrome || command -v chromium)
tmp=$(mktemp -d)
cleanup() {
  status=$?
  if [ $status -ne 0 ]; then
    echo "--- deploy log (tail)"; tail -40 "$tmp/deploy.log" 2>/dev/null || true
    echo "--- node log (tail)"; tail -20 "$tmp/node.log" 2>/dev/null || true
  fi
  kill $(jobs -p) 2>/dev/null; wait 2>/dev/null; sleep 1; rm -rf "$tmp" 2>/dev/null || true
  exit $status
}
trap cleanup EXIT
mkdir -p "$tmp/node/config" "$tmp/node/data" "$tmp/xdg"

freenet local --ws-api-port $PORT --config-dir "$tmp/node/config" --data-dir "$tmp/node/data" >"$tmp/node.log" 2>&1 &
until curl -s -o /dev/null "http://127.0.0.1:$PORT/"; do sleep 1; done

export WS_API_PORT=$PORT XDG_CONFIG_HOME="$tmp/xdg"
web_id() { deploy-tool get-web-contract-id 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | grep -oE '^[1-9A-HJ-NP-Za-km-z]{43,44}$' | tail -1; }
deploy-tool initial-web-deploy >"$tmp/deploy.log" 2>&1
deploy-tool deploy >>"$tmp/deploy.log" 2>&1
app=$(web_id)
# deployed as its own little project: inside the repo deploy-tool would find
# the app's deploy.toml, and it wants a workspace Cargo.toml at the root
mkdir -p "$tmp/site" && cp -r ui/tests/e2e/site "$tmp/site/www"
printf '[workspace]\nmembers = []\n' >"$tmp/site/Cargo.toml"
printf '[project]\nid = "clover-reader-e2e-site"\n\n[app]\ntype = "static"\nfolder = "www"\n' >"$tmp/site/deploy.toml"
site=$(cd "$tmp/site" && deploy-tool initial-web-deploy >>"$tmp/deploy.log" 2>&1 && deploy-tool deploy >>"$tmp/deploy.log" 2>&1 && web_id)
echo "app $app, test site $site"

cd ui/tests/e2e
[ -d node_modules ] || PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm ci --no-audit --no-fund
APP_URL="http://127.0.0.1:$PORT/v1/contract/web/$app/" SITE="$site" CHROME="$CHROME" npx playwright test reader.spec.js "$@"
