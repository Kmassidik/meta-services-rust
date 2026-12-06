# meta-services-rust

MetaService control plane, helpers, and WireGuard Share-a-PC hub unified in a single Rust Cargo workspace and multi-stage Docker stack, paired with the Svelte 5 operator panel (`frontend/`).

## Layout

- `crates/ms-core` — Shared primitives (`SecretBox`, `Tokens`, `StrictObject`, `Throttle`, `UntrustedText`, `CommandRunner`)
- `crates/root-core` — Pure Parent domain rules (placement, auth, origins, MCP, sandboxes, SNMP, SSH scripts)
- `crates/root-store` — Dual SQLite storage (`root.sqlite3` v36 + `security.sqlite3` v2, drop-in compatible)
- `crates/metaservice-root` — Parent control-plane server (`:9100` UI/API/WS/MCP/Sandboxes + `:9102` Agent API)
- `crates/agent-common` — Shared Agent modules across Linux, macOS, and Windows
- `crates/metaservice-agent-macos` — macOS helper in Rust
- `crates/metaservice-cli` — Operational CLI (env checks, Cloudflare tunnel management, bundle builder, healthcheck)
- `agent/linux` — Linux helper (`metaservice-agent`, Incus + Firecracker + `/proc` + RAPL/GPU)
- `agent/windows` — Windows helper (`metaservice-agent-windows`)
- `join-share/` — WireGuard Share-a-PC hub (`:9110` public / `:9111` admin / `:51830/udp`)
- `frontend/` — Svelte 5 + Vite 6 + TypeScript panel UI (`frontend/dist` committed) + 33 browser E2E suites
- `contract/` — OpenAPI 1.3.0 specification and black-box conformance, agent, root, and system test suites
- `task-rewrites.md` — Full subsystem audit, compatibility invariants, and phased checkpoint plan

## Checkpoint Verification

```sh
./scripts/checkpoint.sh
```
