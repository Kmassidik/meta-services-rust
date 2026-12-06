# Task Plan & Deep Calculation: Rewriting `MetaService` into `meta-services-rust/` (Rust + Docker)

**Date:** 2026-12-06  
**Status:** Plan & deep calculation only (no code built; waiting for `"lets build"`).  
**Method:** Audited every folder, route, SQLite table, OS syscall, and test suite in `MetaService/` using **10 parallel read-only subagents** + cross-checked exact LOC and test counts directly on disk (**proven**).

---

## 1. Executive Summary (Bottom Line First)

1. **How much is already Rust vs what must be rewritten:**
   - **Already in Rust (`31,969 LOC`):** `agent/linux` (`24,609` LOC), `agent/windows` (`3,705` LOC), and `join-share/hub` (`3,655` LOC) are **already written in Rust** (`axum` + `tokio` + `rusqlite`) and pass **794** Rust tests.
   - **Kept as Svelte (`66,800 LOC`):** `frontend/` (`46,927` LOC Svelte 5 + TS + E2E) and `bundles/chat/ui/` (`19,873` LOC Svelte 5 + TS) stay untouched per your rule.
   - **Needs Rewrite to Rust (`50,879 LOC` Swift + `19,904 LOC` Python/Shell depending on scope):**
     - **Core Rewrite (Parent Control Plane + Shared + Ops CLI + Docker + JoinShare Linux firewall):** `38,628` LOC Swift (`25,179` src + `13,391` test) + `3,635` LOC scripts $\rightarrow$ **~23,000–25,500 LOC of new Rust**.
     - **macOS Helper (`agent/macos`):** `12,251` LOC Swift (`7,881` src + `4,375` test) $\rightarrow$ **~5,000 LOC of new Rust** (`agent-core` extracted from `agent/linux` gives **65–70% direct code reuse** + ~150 lines of Darwin `IOKit`/`mach2`/`getattrlistbulk` FFI).
     - **Optional Strict Sweep (Python Chat Bundle backend `1,766` LOC + Python Fake Agent & Contract Runners `14,948` LOC):** **~13,500 LOC of Rust** if you also want zero Python left in tests and guest chat bundles.

2. **How long it takes (with parallel subagents + my verification):**
   | Variant | What gets rewritten to Rust | What stays as-is | Agent Effort | Wall-Clock Time (3–4 parallel agents) |
   |---|---|---|---|---|
   | **Option 1 (Recommended): Full Production Stack in Rust + Docker** | **100% of Parent (`metaservice-root`)**, `ms-core`, `metaservice-cli` (Cloudflare/env/bundle ops), `join-share-hub` Linux `nftables` Docker port, **`agent-macos` in Rust**, unified `agent-common` + `agent-linux` + `agent-windows` (4 bugs fixed) | Svelte `frontend/` + `frontend/e2e/`; Python `contract/*` suites kept as an independent black-box oracle; `bundles/chat` `noarch` guest tarball; `harden/*.sh` | **118–152 agent-hours** | **3.5 to 5 focused days** (Parent + Docker live in **2–2.5 days**; `agent-macos` Rust port in **+1.5–2 days**) |
   | **Option 2: Every Non-UI Line in Rust (Zero Python Anywhere)** | Everything in Option 1 **PLUS** rewriting `bundles/chat/service` (Python $\rightarrow$ 4-target Rust binaries) **AND** rewriting `agent/fake` + all 541 Python `contract/*` checks into Rust integration tests | Svelte `frontend/`, Svelte `bundles/chat/ui/`, auditable host `harden/*.sh` | **154–202 agent-hours** | **5.5 to 7 focused days** |
   | **Option 3: Fastest Docker Cutover First (Parent + Hub + Ops in Rust)** | **100% of Parent (`metaservice-root`)**, `ms-core`, `metaservice-cli`, `join-share-hub` Docker port, Linux/Windows Rust agents unified | Svelte `frontend/`, existing `agent/macos` Mach-O binary on Macs (until Phase 2), Python `contract/*` oracle | **90–116 agent-hours** | **2 to 3 focused days** |

3. **How far we can go (Hard Physical Boundaries — Proven):**
   - **Inside Docker (`100%` of the Server/Control-Plane Stack):** `metaservice-root` (`:9100` UI/API/WS/MCP/Sandboxes + `:9102` Agent API), `join-share-hub` (`:9110`/`:9111` + UDP `:51830` WireGuard mesh), `cloudflared` connector, `metaservice-cli`, static `frontend/dist`, `root.sqlite3` + `security.sqlite3` (drop-in binary compatible with live production DBs!), and **full Dockerized E2E + Contract test runners** (headless Chromium + loopback `sshd` + simulated/fake agents).
   - **Cannot physically run *inside* a Linux Docker container (runs on Fleet Hosts, built from the same `meta-services-rust` workspace):**
     1. **Fleet Helpers (`metaservice-agent`):** Must run on each target Mac/Linux/Windows host to read SMC/RAPL/GPU sensors, walk host disks, open host terminals, and drive Apple `container` (macOS Virtualization.framework) or Linux `incusd` / `/dev/kvm` Firecracker. (However, Linux & Windows helper binaries **are compiled inside the Dockerfile** and served automatically from `/state/agent-builds/`!)
     2. **Compiling `metaservice-agent-darwin-arm64`:** Links Apple `IOKit.framework` + `CoreFoundation.framework`. Built natively in one `cargo build --release` on macOS (or via macOS SDK sysroot with `cargo-zigbuild`) and dropped into `/state/agent-builds/`.

---

## 2. Proven Codebase & Test Inventory (`MetaService/` Today)

*(Counted directly from source tree, excluding `linux-build/` duplicate, `.build/`, `target/`, `node_modules/`, `dist/`, and `.claude/worktrees/`.)*

| # | Subsystem Slice | Current Language | Source Files | Source LOC | Test Files | Test LOC | Exact Test Count (Proven) | Action in `meta-services-rust/` |
|---:|---|---|---:|---:|---:|---:|---:|---|
| 1 | Parent HTTP, Auth, Config, `MSCore`, Jobs, Origins, ChatBundle | Swift | 44 | 2,486 | 12 | 985 | 104 `XCTest` | **Rewrite in Rust** (`axum` + `tokio`) |
| 2 | Parent SQLite Store (`RootStore` v36 + `security` v2) | Swift + C | 39 | 3,498 | 29 | 3,129 | 254 `XCTest` | **Rewrite in Rust** (`rusqlite` bundled) |
| 3 | Parent Remote SSH, Tunnels, Install/Fix, Self-Update, JoinShare Proxy | Swift | 107 | 7,913 | 59 | 4,910 | 468 `XCTest` | **Rewrite in Rust** (`tokio` + OpenSSH) |
| 4 | Parent Workloads, WS Terminal, Monitor, Power, Net, SNMP, Security | Swift | 80 | 6,702 | 47 | 4,648 | 438 `XCTest` | **Rewrite in Rust** (`axum::ws` + UDP SNMP) |
| 5a | Parent MCP Server (`/mcp`) + E2B Sandboxes (`/v2/sandboxes` + Port Proxy) | Swift | 55 | 4,580 | 20 | 2,438 | 198 `XCTest` *(total Swift Root+MSCore = **1,262**)* | **Rewrite in Rust** |
| 5b | Guest Chat Bundle (`bundles/chat/service` + `ui`) | Python + Svelte 5 | 230 | 18,462 | 41 | 3,650 | Python `unittest` + 39 Bun test files | **Keep `ui/` Svelte**; `service/` optional Rust (`1,059` LOC Py) |
| 6 | macOS Helper (`agent/macos` + `CPTY` + `ContainerizationEXT4`) | Swift + C | 99 | 7,909 | 39 | 4,375 | **342** `XCTest` | **Rewrite in Rust** (`agent-core` + Darwin FFI) |
| 7 | Existing Rust (`agent/linux`, `agent/windows`, `join-share/hub` + scripts) | **Rust** + sh/ps1 | 182 | 27,986 | 29 | 6,573 | **794** `#[test]` + 142 E2E/sh | **Lift & unify** (`agent-common` + Linux `nftables` + fix 4 Win bugs) |
| 8 | OpenAPI Contract (`v1.3.0`), `agent/fake`, Python Contract Suites | YAML + Python | 25 | 5,407 | 72 | 11,747 | **541** black-box checks + **14** mutants | **Run 100% against Rust** (Option 2: also port to Rust) |
| 9 | Panel Frontend (`frontend/src`) & Puppeteer Browser E2E (`frontend/e2e`) | **Svelte 5 + TS** | 344 | 24,970 | 232 | 22,282 | **1,137** unit + **33** E2E suites (**1,250** checks) | **Keep Svelte untouched**; pass all 1,137 + 1,250 checks |
| 10 | Docker, Nix, Cloudflare `remote_access`, Lifecycle & Harden Scripts | Py + Bash + Nix | 32 | 3,635 | 11 | 2,393 | **204** `unittest` + 6 watchdog checks | **Rewrite ops into `metaservice-cli` Rust** + Docker Compose |

**Total Automated Verification Bar to Hit:**
- **1,262** Parent + Shared unit/store tests (ported to Rust `#[test]` / `#[tokio::test]`)
- **342** macOS Agent tests + **794** Linux/Windows/Hub Rust tests
- **541** OpenAPI / Agent / Root / System black-box checks + **14** mutation checks
- **1,137** Frontend unit tests + **33** headless Chrome E2E suites (**1,250** browser assertions)
- **210** Ops / Cloudflare / Hardening script tests

---

## 3. Target Workspace Layout: `meta-services-rust/`

Every Rust file stays under the **~400-line soft cap**, flat `guard` / early-return style (`let ... else { return ... }`), zero nested `if`, named constants, and strict clippy lints:

```text
meta-services-rust/
├── Cargo.toml                     # Single Cargo workspace (shared Cargo.lock & build cache)
├── Dockerfile                     # Multi-stage: bun UI -> rust-builder (musl/mingw cross) -> slim runtime
├── docker-compose.yml             # metaservice-root + join-share-hub + cloudflared
├── docker-compose.e2e.yml         # Self-contained Linux E2E runner (Chromium + sshd + fake/sim agents)
├── crates/
│   ├── ms-core/                   # Clock, Ids, Tokens, SecretBox (AES-GCM + HKDF), StrictObject, Throttle, UntrustedText, CommandRunner
│   ├── root-core/                 # Pure Parent domain rules: Placement, PasswordHash, VmOriginSeal, McpProtocol, SandboxRules, SnmpV2c, Scripts
│   ├── root-store/                # Dual SQLite wrapper (rusqlite bundled, BEGIN IMMEDIATE): root.sqlite3 (v36) + security.sqlite3 (v2)
│   ├── metaservice-root/          # Parent binary (:9100 UI/API/WS/MCP/Sandboxes + :9102 Agent API + TunnelSupervisor + 7 background loops)
│   ├── agent-common/              # Shared Agent HTTP/WS/PTY/SpaceBudget/Ledger/StorageTree/Bundle/Leave/SshKeys (deduplicates Linux/Mac/Win)
│   ├── metaservice-agent-linux/   # Linux helper (Incus, /proc, RAPL/hwmon/nvidia-smi, gpu_watch, Firecracker sandboxes, journald)
│   ├── metaservice-agent-macos/   # macOS helper (Apple container CLI, EXT4->PAX tar exporter, Mach/IOKit/SMC/powermetrics, getattrlistbulk, pf)
│   ├── metaservice-agent-windows/ # Windows helper (fixed token auth, RAM stats, real HTTP enroll, ConPTY)
│   ├── join-share-hub/            # WireGuard Share-a-PC hub (:9110/:9111 + Linux nftables + macOS pfctl backends)
│   └── metaservice-cli/           # Replaces Python scripts: check-env, remote (Cloudflare v4 + rollback), bundle-chat, verify-builds, healthcheck
├── frontend/                      # Kept 1:1 Svelte 5 + Vite 6 + TypeScript + 33 Puppeteer E2E suites
├── contract/                      # OpenAPI v1.3.0 + conformance / root / system black-box suites
├── bundles/chat/                  # Kept Svelte 5 chat UI + guest service
└── scripts/harden/                # Kept human-auditable host SSH/firewall hardening scripts
```

**Canonical Rust Crate Stack (matching `agent/linux` & `join-share` already in prod):**
- HTTP & WebSockets: `axum` + `tower` + `hyper` + `tokio-tungstenite` + `reqwest` (`rustls-tls`, redirects disabled)
- Async Runtime: `tokio` (`rt-multi-thread`, `process`, `net`, `sync`, `time`, `signal`)
- SQLite: `rusqlite` (`features = ["bundled"]` $\rightarrow$ SQLite 3.45+, single writer connection per DB behind `parking_lot::ReentrantMutex` with `BEGIN IMMEDIATE`, matching Swift's `NSRecursiveLock` design with zero `SQLITE_BUSY` pool races)
- Crypto: `aes-gcm`, `hkdf`, `hmac`, `pbkdf2`, `sha2`, `ed25519-dalek`, `x25519-dalek`, `ssh-key`, `subtle`, `zeroize`, `rand`, `base64`, `data-encoding`
- Serialization & Validation: `serde`, `serde_json`, `unicode-normalization`, `regex`, `chrono`

---

## 4. Deep Technical Compatibility Findings (12 Must-Match Invariants Uncovered by the 10 Subagents)

To drop `meta-services-rust` onto a live `root.sqlite3` + `security.sqlite3` + `root.key` snapshot and pass **100%** of existing contract and E2E tests without a single migration error or invalidated secret:

1. **`SecretBox` (`root.key`) Binary Layout (`MSCore/SecretBox.swift`):**
   - `root.key` (mode `0600` enforced: `mode & 0o077 == 0`) holds 43 chars of unpadded `base64url` decoding to 32 bytes.
   - `seal()` / `open()` on `machines.command_token_sealed`, `remote_keys.private_sealed`, and `chat_access.key_sealed` uses `AES-256-GCM` combined format: `base64url_nopad(12-byte nonce || ciphertext || 16-byte tag)` with empty AAD.
2. **`HKDF-SHA256` + `HMAC-SHA256` Seals (`VmOrigin` & Sandboxes):**
   - `SecretBox.signature(subject, purpose)` derives a 32-byte subkey via `HKDF-SHA256(ikm: key, salt: b"", info: purpose, len: 32)` (empty salt $\rightarrow$ 32 zero bytes per RFC 5869) and computes lowercase hex `HMAC-SHA256`.
   - Used for 4 things: `vm_origin.seal` (`purpose = "vm-origin"`, length-prefixed 14-field canonical string, first 16 hex chars), `sandbox-access-token`, `sandbox-port-label` (first 80 bits RFC 4648 lowercase base32), and `sandbox-port-token`. A 1-byte mismatch marks every existing VM as `"tampered"` (`intact: false`) in the UI.
3. **Admin `PBKDF2` vs Token Hashing Asymmetry:**
   - `admin` table stores `salt` (16B) and `hash` (32B `PBKDF2-HMAC-SHA256`, `120,000` rounds) as **standard padded Base64** (`=` padding), plus timing-equalized decoy PBKDF2 on unknown usernames.
   - `api_tokens` (MCP `msk_<43>`) hashes the **entire 47-char string** (`SHA256("msk_...")`), whereas `api_keys` (Sandbox `msb_<8>_<43>`) looks up `msb_<8>` and hashes **only the 43-char secret suffix**!
4. **Dual SQLite Databases & Migration `v36` Quirk:**
   - `root.sqlite3` has `MAX(schema_version) = 36` across **35 rows** (step 15 was skipped; `schema_version` has no PK). Keep exact `schema_version` table (do NOT swap to `_sqlx_migrations`).
   - `security.sqlite3` sits beside `root.sqlite3` (`schema_version = 2`), stores ISO-8601 UTC strings, uses `''` (empty string) sentinel for unknown `user`/`address` in `failed_daily` & `failed_buckets` PKs, and exposes `VIEW failed_slots`.
   - Append-only SQLite triggers on `audit_log` and `vm_origin` (`RAISE(ABORT, '... append only ...')` is directly asserted by `checks_mcp_origin.py`).
5. **Real OpenSSH Subprocesses & `/tmp/ms-ssh-*` Contract:**
   - `checks_remote.py` and `checks_remote_install.py` explicitly verify that `metaservice-root` runs a private `/usr/bin/ssh-agent -D -a /tmp/ms-ssh-<uid>-<suffix>/agent.sock` (mode `0700`, zero key files on disk, killed on `SIGTERM`), `<db_dir>/ssh/askpass.sh` (`0700`), `<db_dir>/ssh/known_hosts`, and separate `/usr/bin/ssh -N -L ... [-R 9102]` processes (tests find the tunnel PID with `lsof` and `SIGKILL` it to test auto-reconnect!). Therefore `metaservice-root` in Rust **must keep spawning real `openssh-client` binaries** inside Docker rather than switching to in-process `russh`.
6. **Middleware Order & Host-Based `SandboxPortRoutes` on `:9100`:**
   - Outermost `SecurityHeadersMiddleware` (sets CSP, HSTS, `X-MetaService-Contract: 1.3.0`, `Cache-Control: no-store`) $\rightarrow$ `ClientAddressMiddleware` (trusts `CF-Connecting-IP` only when peer is loopback and `PUBLIC_BASE_URL` is `https://`) $\rightarrow$ `ErrorMiddleware` $\rightarrow$ `SandboxPortRoutes` (intercepts `Host: <16-char-base32>.<SANDBOX_DOMAIN>` **before** `/health`, `/api/*`, or `/`!).
   - Also: `SandboxApiGuard` rejects any request carrying a `Cookie` header with `401 session_cookie`.
7. **Static UI Rules & Zero SPA Fallback (`UIRoutes` + `buildWatch.ts`):**
   - Svelte uses `#/...` hash routing. Only `GET /`, `GET /assets/**`, `GET /fonts/**`, and `GET /favicon.svg` exist; all other paths return `404`.
   - `GET /` must return `Cache-Control: no-cache, no-transform` and exact CSP (`style-src 'self' 'unsafe-inline'` for xterm, `script-src 'self'`, `img-src 'self' data:`). Browser E2E attaches a `securitypolicyviolation` listener and fails on any violation.
8. **WebSocket Terminal Framing (`131,072` vs `65,536` Trick & `"host"` ID):**
   - Listener sets WS `max_frame_size = 131_072` (`2 * 65_536`) so client binary frames of `65,537..131,072` bytes are caught by app logic and closed with code `1008` (`"that message is not allowed"`) rather than TCP reset / `1009`.
   - Text frames accept only `{"resize":[cols,rows]}` (`1..=500`, `1..=300`). Workload `"host"` routes to `/v1/host-terminal` and skips workload lookup in the watchdog. On helper WS upgrade refusal, Parent makes a plain HTTP `GET` to translate helper `404`/`409` JSON into WS close codes `1000`/`1011`.
9. **CLI Flags, First-Run `ROOT_SETUP_TOKEN`, & Exact `stderr` Phrases:**
   - `contract/root_tests` and `frontend/e2e` pass 15 exact CLI flags to `metaservice-root`, expect unknown flags to exit non-zero printing `"unknown or incomplete option <flag>"`, expect non-loopback `--bind` to print `"operator listener"`, expect `.env` mode != `0600` to print `"mode 600"`, and expect first boot with no admin row to atomically write `ROOT_SETUP_TOKEN=<token>` into `--env-file`.
10. **macOS Helper (`agent-macos` in Rust) Specifics:**
    - Replaces the 29-package forked `ContainerizationEXT4` Swift dependency with a ~350-LOC read-only EXT4 extent/inode/xattr reader in Rust (`--export-rootfs` child mode skipping preallocated unwritten blocks past `i_size`).
    - Preserves `getattrlistbulk` 256 KiB APFS scanner + APFS `/` & `/System/Volumes/Data` dual-device firmlink plan + **3-second detached-thread `open()` guard** on `/Users/*` TCC privacy folders so macOS never hangs.
    - Preserves macOS 27 `launchctl bootout` $\rightarrow$ wait $\rightarrow$ `bootstrap` swap script (never `kickstart -k`).
11. **`join-share-hub` in Linux Docker (`pfctl` $\rightarrow$ `nftables`):**
    - `join-share-root` currently hardcodes macOS `pfctl` (`rdr pass on utunN`). For Linux Docker, add a ~50-LOC `nftables` backend (`dnat` `10.77.0.1:9102` without masquerading `10.77.0.x` spoke source IPs, dropping spoke-to-spoke traffic) and either co-locate `join-share-hub` in the same container/netns or switch `parentdb.rs` to internal HTTP so two containers never contend on `root.sqlite3` WAL shm.
12. **4 Latent Bugs in `agent/windows` & `join.ps1` Fixed During Unification:**
    - Subagent 07 found that `agent/windows` currently: (a) forgets to attach `require_token` auth middleware to its Axum router, (b) reports free disk GB as `ram.free_mb`, (c) stubs `enroll.rs` without calling `/v1/agents/enroll`, and (d) has an outdated `join.ps1` payload shape. Sharing `agent-common` fixes (a)–(c) automatically; updating `join.ps1` fixes (d).

---

## 5. Docker Architecture (`meta-services-rust/docker-compose.yml`)

```yaml
# Conceptual target stack (Linux host prod/staging & local Docker E2E)
services:
  metaservice-root:
    build: .
    init: true                    # tini reaps short-lived ssh / ssh-keyscan children
    network_mode: host            # preserves 127.0.0.1:9100/9102, SSH tunnels, LAN/WG reachability & UDP/161 SNMP
    restart: unless-stopped
    volumes:
      - ./state:/state            # root.sqlite3, security.sqlite3, root.key (0600), ssh/, bundles/, agent-builds/
      - ./secrets/.env:/etc/metaservice/.env:ro
    healthcheck:
      test: ["CMD", "metaservice-cli", "healthcheck", "http://127.0.0.1:9100/health"]
      interval: 20s
      timeout: 5s
      retries: 3

  join-share-hub:
    build: .
    command: ["join-share", "serve", "--config", "/state/join-share.toml"]
    network_mode: host            # shares 10.77.0.1 WireGuard interface & 127.0.0.1:9102 with metaservice-root
    cap_add: ["NET_ADMIN"]
    devices: ["/dev/net/tun:/dev/net/tun"]
    restart: unless-stopped
    volumes:
      - ./state:/state

  cloudflared:
    image: cloudflare/cloudflared:latest
    network_mode: host            # connects to 127.0.0.1:9100 & 127.0.0.1:9110; peer IP stays 127.0.0.1 for CF-Connecting-IP
    command: ["tunnel", "--no-autoupdate", "--protocol", "http2", "run", "--token-file", "/state/cloudflared.token"]
    restart: unless-stopped
    volumes:
      - ./state:/state:ro
```
*(Note for macOS laptop Docker Desktop dev/test: `docker-compose.dev.yml` publishes `127.0.0.1:9100:9100` in bridge mode with `--allow-container-bind`, since macOS Docker runs inside a Linux VM).*

---

## 6. Phased Build Roadmap & Hour-by-Hour Calculation

When you give the go word, work runs in **6 staged phases** using 3–4 parallel coding subagents per phase (each isolated by crate/module, respecting `/tmp/ms-suite.lock` and the 400-line / no-nested-`if` bar):

| Phase | Deliverable in `meta-services-rust/` | Parallelizable Slices | Agent-Hours | Calendar Time | Proof Gate |
|---:|---|---|---:|---:|---|
| **P1** | **Workspace Scaffold + `ms-core` + `root-store` (SQLite v36 + Security v2)** | Agent A: `ms-core` (SecretBox, StrictObject, Throttle, CommandRunner); Agent B: `root-store` schema + 25 stores; Agent C: crypto/hash compatibility vectors | **16–22 h** | **~0.5–1 day** | **358** unit/store tests pass; opens a copy of real `root.sqlite3` + `root.key` and verifies PBKDF2, AES-GCM, and `vm_origin` HMAC seals |
| **P2** | **`root-core` + `metaservice-root` Part 1 (HTTP, Auth, Machines, Remote SSH, Tunnels, Update, JoinShare)** | Agent A: HTTP/Auth/UI/CSP/SetupGate; Agent B: `RootCore` SSH scripts/validators; Agent C: `RemoteSsh`, `SshAgentHost`, `TunnelSupervisor`, `RemoteInstall`/`Fix`/`Update` | **28–36 h** | **~1 day** | **572** unit tests + `checks_public`, `checks_auth`, `checks_abuse`, `checks_remote*`, `checks_helper_update`, `checks_join_share` pass |
| **P3** | **`metaservice-root` Part 2 (Workloads, WS Terminal, Monitor, Power, Net, SNMP, Storage, Security, MCP, Sandboxes)** | Agent A: Workloads/Apps/External/GPU + WS Terminal; Agent B: Monitor/Latency/Net/SNMP + Storage + Security; Agent C: MCP (`/mcp`) + Sandboxes (`/v2/sandboxes` + Port Proxy) | **36–48 h** | **~1–1.5 days** | All **332** `contract/root_tests` + **26** `system_tests` pass against Rust `metaservice-root` |
| **P4** | **Unify Existing Rust Crates + Docker Stack + `metaservice-cli` + Full Svelte E2E** | Agent A: `agent-common` + `agent-linux` + fix 4 `agent-windows` bugs; Agent B: `join-share-hub` Linux `nftables` + `metaservice-cli` + multi-stage `Dockerfile`/`compose`; Agent C: wire `frontend/e2e` (`ROOT_BIN`/`AGENT_BIN`) & run all 33 browser suites in Docker | **20–26 h** | **~0.5–1 day** | `docker compose build && up` healthy; **1,137** `bun test` + **33/33** `frontend/e2e` suites (**1,250** browser checks) + **87** conformance checks green |
| **P5** | **`metaservice-agent-macos` in Rust** *(included in Option 1 & 2; deferred in Option 3)* | Agent A: Apple `container` engine + Rust EXT4->PAX tar exporter; Agent B: Darwin Mach/IOKit/SMC/powermetrics stats + APFS `getattrlistbulk` walker (3s TCC guard); Agent C: macOS security `sshd.log`/`pfctl` + `launchctl` self-update + 342 tests | **28–36 h** | **~1–1.5 days** | **342** macOS agent tests + **87/87** `run_macos_agent.py` conformance + live Apple Silicon VM create/backup/delete & SMC watt check |
| **P6** | *(Optional — Option 2 only)* **Rewrite Python `bundles/chat/service` + Python `agent/fake` & `contract/*` into Rust** | Agent A: `metaservice-chat` 4-target Rust service; Agent B: `metaservice-fake-agent` + CLI fakes; Agent C & D: port 541 Python checks + 14 mutants to Rust integration tests | **+36–50 h** | **+1.5–2 days** | Zero Python runtime left in repo; 100% `cargo test --workspace` + `bun e2e` |

---

## 7. Open Choices Before `"lets build"` (Question Protocol — Max 3 Choices)

Everything architectural is mapped and verified. Only **3 scope choices** affect total time before you say go:

### Question 1: Which scope tier should we build in `meta-services-rust/`?
- **Option 1 (Recommended): Full Production Stack in Rust + Docker (`P1–P5`, ~3.5–5 days).** Rewrites `metaservice-root`, `ms-core`, `metaservice-cli`, `join-share-hub` (Linux Docker `nftables`), and `agent-macos` in Rust, unifies `agent-linux`/`agent-windows`, keeps Svelte `frontend/`, and keeps the existing 541 Python `contract/*` checks as an untampered cross-language test oracle (+ `noarch` guest chat tarball). *Lowest regression risk, 100% Rust in production on both Docker server and all fleet helpers.*
- **Option 2: Strict Zero-Python Repo (`P1–P6`, ~5.5–7 days).** Everything in Option 1 plus rewriting `agent/fake`, all 541 Python contract checks, and `bundles/chat/service` into Rust. *Higher effort (+36–50 agent-hours) and requires cross-compiling guest chat binaries for 4 OS/arch pairs.*
- **Option 3: Control-Plane First (`P1–P4`, ~2–3 days).** Rewrites Parent + Ops + Docker + Linux/Windows helpers in Rust immediately while keeping the already-working Swift `metaservice-agent-darwin-arm64` binary on the 6 Macs until Phase 2. *Fastest path to Docker production cutover on DGX / Linux.*
- **Default:** If you say `"lets build"` without specifying, I do **Option 1**.

### Question 2: Should `join-share-hub` run as a separate container in `docker-compose.yml` or merge into `metaservice-root`?
- **Option 1 (Recommended): Separate crate & binary in the same workspace, sharing `network_mode: host` in `docker-compose.yml`, talking to `metaservice-root` for enrollment via internal loopback HTTP instead of opening `root.sqlite3` from two processes.** Keeps WireGuard/`CAP_NET_ADMIN` isolated in `join-share-hub` and eliminates cross-container SQLite WAL lock risk. (~2h effort, low risk).
- **Option 2: Merge `join-share-hub` listeners (`:9110`/`:9111`) directly into `metaservice-root`.** One binary and one container, but `metaservice-root` container then needs `CAP_NET_ADMIN` for WireGuard. (~3h effort, medium blast-radius).
- **Default:** If you say nothing, I do **Option 1**.

### Question 3: Git setup for `meta-services-rust/`?
- **Option 1 (Recommended): Fresh standalone git repo in `meta-services-rust/` (`main` branch, author `Kurnia Massidik <k.massidik@gmail.com>`), copying `frontend/`, `contract/`, `bundles/chat/`, and `scripts/harden/` cleanly while leaving `MetaService/` 100% untouched.** Zero risk to current `MetaService` repo or worktrees.
- **Option 2: Git worktree/branch inside `Kmassidik/MetaService` mounted at `../meta-services-rust/`.** Shares git history with the Swift repo.
- **Default:** If you say nothing, I do **Option 1**.
