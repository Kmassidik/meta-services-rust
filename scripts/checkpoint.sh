#!/bin/sh
# Checkpoint verifier for meta-services-rust.
# Runs:
#   1) Secret/state tree check
#   2) Formal verification in Bend (`bend PROOF.bend` -> ALL PROOFS CHECK)
#   3) Rust workspace unit + integration tests (under /tmp/ms-suite.lock)
#   4) Svelte frontend unit tests (`bun test`)
#   5) Contract & Browser E2E gates (activated automatically once metaservice-root HTTP server is wired, or with --e2e)
set -eu

REPO_ROOT="$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"
LOCK_FILE="/tmp/ms-suite.lock"
RUN_E2E="${1:-}"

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

echo "[1/5] Checking git tree for forbidden secret files..."
cd "$REPO_ROOT"
if [ -d .git ]; then
    bad_files="$(git status --porcelain | awk '{print $2}' | grep -E '(^|/)(\.env$|.*\.key$|.*\.token$|.*\.sqlite3)' | grep -v '\.env\.example$' || true)"
    if [ -n "$bad_files" ]; then
        echo "error: secret or state file detected in git tree:" >&2
        echo "$bad_files" >&2
        exit 1
    fi
fi

echo "[2/5] Running Bend formal verification (LAWS.bend + PROOF.bend)..."
if command -v bend >/dev/null 2>&1; then
    bend_out="$(bend PROOF.bend 2>&1)"
    echo "$bend_out"
    echo "$bend_out" | grep -q "ALL PROOFS CHECK"
    if command -v lean >/dev/null 2>&1 || [ -n "${BENDTT:-}" ]; then
        bend PROOF.bend --verdict
    fi
else
    echo "error: bend is required for formal verification" >&2
    exit 1
fi

wait_and_lock

echo "[3/5] Running cargo test --workspace..."
cargo test --workspace --quiet

echo "[4/5] Running Svelte frontend unit tests..."
cd "$REPO_ROOT/frontend"
if [ ! -d node_modules ]; then
    bun install --frozen-lockfile
fi
bun test

if [ "$RUN_E2E" = "--e2e" ]; then
    echo "[5/5] Running Contract + Browser E2E suites..."
    cd "$REPO_ROOT"
    python3 -m contract.tests.run_fake
    cd "$REPO_ROOT/frontend"
    bun run e2e
else
    echo "[5/5] Checkpoint checks passed (pass --e2e to include full contract + headless Chrome E2E)."
fi
