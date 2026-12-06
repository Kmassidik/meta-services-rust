#!/bin/sh
# Checkpoint verifier for meta-services-rust.
# Runs secret check, Rust workspace tests (under /tmp/ms-suite.lock), and Svelte unit tests.
set -eu

REPO_ROOT="$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"
LOCK_FILE="/tmp/ms-suite.lock"

wait_and_lock() {
    tries=0
    while [ -e "$LOCK_FILE" ]; do
        tries=$((tries + 1))
        if [ "$tries" -ge 20 ]; then
            echo "error: $LOCK_FILE held for >200s; refusing to clobber another agent's lock" >&2
            exit 1
        fi
        sleep 10
    done
    touch "$LOCK_FILE"
    trap 'rm -f "$LOCK_FILE"' EXIT INT TERM
}

echo "[1/4] Checking git tree for forbidden secret files..."
cd "$REPO_ROOT"
if [ -d .git ]; then
    bad_files="$(git status --porcelain | awk '{print $2}' | grep -E '(^|/)(\.env$|.*\.key$|.*\.token$|.*\.sqlite3)' | grep -v '\.env\.example$' || true)"
    if [ -n "$bad_files" ]; then
        echo "error: secret or state file detected in git tree:" >&2
        echo "$bad_files" >&2
        exit 1
    fi
fi

wait_and_lock

echo "[2/4] Running cargo test --workspace..."
cargo test --workspace --quiet

echo "[3/4] Running Svelte frontend unit tests..."
cd "$REPO_ROOT/frontend"
if [ ! -d node_modules ]; then
    bun install --frozen-lockfile
fi
bun test

echo "[4/4] Checkpoint checks passed."
