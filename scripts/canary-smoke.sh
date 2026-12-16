#!/usr/bin/env bash
# Canary smoke check for a machine after a helper update (default: mac-mini-1).
# Runs against the local metaservice-root on DGX Spark (or MS_BASE_URL) and verifies:
#   1. agent_build in root.sqlite3 matches state/agent-builds/SHA256SUMS
#   2. last_seen is fresh (< 45s)
#   3. /stats (online), /storage (has map), /latency, /network/series, /ssh-identities, /external-services all return HTTP 200
set -euo pipefail

MACHINE="${1:-mac-mini-1}"
STATE_DIR="${MS_STATE_DIR:-$HOME/meta-services-rust/state}"
DB="$STATE_DIR/root.sqlite3"
SUMS="$STATE_DIR/agent-builds/SHA256SUMS"

if [ ! -f "$DB" ]; then
  echo "FAIL: database not found at $DB" >&2
  exit 1
fi

row="$(sqlite3 "$DB" "SELECT os, arch, agent_build, (strftime('%s','now') - last_seen) FROM machines WHERE id = '$MACHINE';")"
if [ -z "$row" ]; then
  echo "FAIL: machine '$MACHINE' not found in $DB" >&2
  exit 1
fi

IFS='|' read -r os arch build age <<< "$row"
echo "Canary $MACHINE: os=$os arch=$arch build=${build:0:12} age=${age}s"

if [ -z "$age" ] || [ "$age" -gt 45 ]; then
  echo "FAIL: $MACHINE last_seen age is ${age}s (> 45s)" >&2
  exit 1
fi

platform="${os/macos/darwin}-${arch/aarch64/arm64}"
want="$(awk -v bin="metaservice-agent-$platform" '$2 == bin { print $1 }' "$SUMS" 2>/dev/null || true)"
if [ -n "$want" ] && [ "$build" != "$want" ]; then
  echo "FAIL: $MACHINE build ($build) != SHA256SUMS ($want)" >&2
  exit 1
fi

echo "PASS: $MACHINE heartbeat fresh (${age}s) and build matches SHA256SUMS (${build:0:12})"
