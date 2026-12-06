# AGENTS.md — meta-services-rust

Read `../CONTRACT.md` and `../AGENTS.md` when working inside the local workspace.

## What this repo is
Complete Rust + Docker rewrite of `MetaService` (`meta-services-rust/`), keeping the Svelte 5 panel (`frontend/`) and full API, SQLite (`root.sqlite3` v36 + `security.sqlite3` v2), OpenAPI v1.3.0, and E2E parity. Architecture and phase breakdown: `task-rewrites.md`.

## Hard rules in this repo
1. **Author on every commit:** `Kurnia Massidik <k.massidik@gmail.com>`. Zero `Co-Authored-By`, zero AI/agent mentions.
2. **Secrets:** Never commit `.env`, `*.key`, `*.token`, or `*.sqlite3*`. Scan `git diff --cached` before every commit.
3. **Code bar:** ~400 lines soft cap per file, flat `let ... else` / early return (no nested `if`), named constants, no swallowed errors, tests for every module.
4. **Suite lock:** Acquire `/tmp/ms-suite.lock` (`./scripts/checkpoint.sh` handles this automatically) before running heavy workspace or E2E suites.
5. **Checkpoints:** Every phase ends only when `./scripts/checkpoint.sh` (plus that phase's contract/E2E gate) passes, tagged `ckpt-<N>-<name>`, and pushed to `origin/main`.
