# AGENTS.md — meta-services-rust

Read `../CONTRACT.md` and `../AGENTS.md` when working inside the local workspace.

## What this repo is
Complete Rust + Docker rewrite of `MetaService` (`meta-services-rust/`), keeping the Svelte 5 panel (`frontend/`) and full API, SQLite (`root.sqlite3` v36 + `security.sqlite3` v2), OpenAPI v1.3.0, and E2E parity. Architecture and phase breakdown: `task-rewrites.md`.

## Hard rules in this repo
1. **Author on every commit:** `Kurnia Massidik <k.massidik@gmail.com>`. Zero `Co-Authored-By`, zero AI/agent mentions.
2. **Secrets:** Never commit `.env`, `*.key`, `*.token`, or `*.sqlite3*`. Scan `git diff --cached` before every commit.
3. **Code bar:** ~400 lines soft cap per file, flat `let ... else` / early return (no nested `if`), named constants, no swallowed errors, tests for every module.
4. **Formal Verification in Bend (`LAWS.bend` + `PROOF.bend`):** Every stateful, security, placement, rate-limit, or accounting rule added in a phase must state its mathematical invariants as `law`s in `LAWS.bend` and prove them in `PROOF.bend` (`bend PROOF.bend` must output `ALL PROOFS CHECK`, with zero `@unsafe` defs).
5. **End-to-End Testing:** Every phase runs unit tests + its matching black-box `contract/*` checks (`541` total + `14` mutants) + headless Chrome `frontend/e2e` suites (`33` suites / `1,250` checks) + Docker container stack smoke/E2E once `metaservice-root` routes are live.
6. **Suite lock:** Acquire `/tmp/ms-suite.lock` (`./scripts/checkpoint.sh` handles this automatically) before running heavy workspace or E2E suites.
7. **Checkpoints:** Every phase ends only when `./scripts/checkpoint.sh` (Bend formal proofs + Rust workspace tests + Svelte tests + phase E2E gate) passes, tagged `ckpt-<N>-<name>`, and pushed to `origin/main`.
