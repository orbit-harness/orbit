# RFC 0002: Orbit v0.3+ Unified Architecture & Implementation-Ordered Roadmap

- **Status:** Living Directional RFC — Approved Direction; Per-Slice Deep-Dive Before Each Implementation (supersedes [RFC 0001](0001-modular-coord-and-panel.md) §5 Stage 3 and consolidates GitHub Issue #3 `[RFC] Orbit Long-Term Roadmap`)
- **Base Release:** `v0.2.0` (`2096c5d`)
- **Created:** 2026-12-22 · **Unified & Revised:** 2026-12-24

> [!NOTE]
> **Living Document & One-Slice-at-a-Time Discipline**
>
> This RFC locks Orbit's **macro direction, invariants, and implementation order** by unifying our long-term product roadmap (Issue #3) with our concrete systems architecture. **Before implementing each phase or slice**, we will perform a dedicated deep-dive investigation, verify crate/harness assumptions against live baselines, lock the exact slice spec/acceptance checks, and ship incrementally.

---

## 1. Strategic Positioning: Orbit vs. Native Subagents / Swarms

**Purpose:** Keep Orbit's roadmap and messaging focused on its durable wedge instead of drifting into "yet another multi-agent runtime" or a full IDE.

**Positioning line:**  
Vendors make agents smarter *inside one stack*. Orbit makes **different agents and humans** collaborate on **one shared, auditable task board**—with low context, model-tiered skeptical audit, explicit handoffs, user-bound mutual wake, and human gates.

### 1.1 Side-by-Side Comparison

| Dimension | Native subagent / goal / swarm (typical) | Orbit |
|---|---|---|
| **Primary unit** | One parent agent + children in the same runtime | One **task board** (+ optional parallel slices) + user-bound roles across sessions |
| **Runtime boundary** | Usually single product (Claude Code / Codex / Pi / Antigravity / …) | **Cross-harness** (Pi, Codex, Antigravity, Claude Code, …) |
| **State of truth** | Thread / cloud session / vendor memory | **Workspace-local files** (`.orbit/`, typed JSON/JSONL + auto-rendered Hot Markdown, handoffs, decisions) |
| **How work is split** | Parent decides and spawns children internally | Explicit **handoff contracts** & **slice attempts** between **user-bound** roles (never agent-spawns-agent) |
| **Verification model** | Often trusts subagent summary or passing tests | **Model-tiered skeptical audit** (Planner writes baseline-failing acceptance checks and independently audits raw diffs/outputs) |
| **Context policy** | Often accumulates; easy to bloat | **Low-context by design** (`≤110`-word router, Hot-Cold board split, on-demand load, verified `0`-leak task isolation) |
| **Role memory** | Child often ephemeral; or everything in one blob | **Per-role session within a task** (continuable for rework); **cross-role isolated** |
| **Human role** | Approve final answer or interrupt chat | **Human owns the roster & real gates** (role binding/launch, plan lock, block decision cards, accept/reject, push) |
| **Audit / replay** | Chat log; hard to explain "why the handoff" | **Decision points + handoffs + slice attempts + wake events as first-class append-only tree records** |
| **Switching tools mid-task** | Costly; context does not travel cleanly | Designed for **resume on another harness** over the same board |
| **Invasiveness** | Built into the agent product | **Non-invasive**: adapters + files + public launch/resume/RPC/hook paths; no binary patches |
| **Daemon** | Often always-on product features | **Zero-daemon Layer 0 core** (`manual` default); strictly opt-in per-machine runtime (`orbitd`) for `always-on` |
| **Success metric** | Task completed inside one product | Task completed with **clear ownership trail** across people and tools |

### 1.2 Respecting Native Multi-Agent vs. What Orbit Claims

Native subagent/swarm is strong when you live inside one coding agent all day, want fast internal decomposition without process overhead, don't need cross-vendor handoff tomorrow, and "who decided what" matters less than "it shipped." Orbit does **not** claim to beat vendors on raw subagent IQ or tool breadth.

**Orbit claims only these:**
1. **Shared task truth outside any one agent:** Plan, stage, slices, claims, handoffs, and blocks live in `.orbit/`—not trapped in a single thread.
2. **Cross-harness coworker workflow:** Planner on a strong reasoner (`agy`), Executor on a fast/cheap harness (`pi`), Reviewer elsewhere—same board.
3. **Model-tiered skeptical verification:** Planner owns core design and baseline-failing acceptance checks, and independently audits raw code diffs and outputs rather than trusting summaries alone.
4. **Rework without amnesia (within role):** User-bound role sessions within a task cycle keep history retained *for that role* across rework loops.
5. **Explicit, reviewable handoffs:** Not a black-box `delegate()`. Contract, evidence, decision, structured outcome, and next owner are written down.
6. **Human-in-the-loop as protocol, not afterthought:** Human owns every role seat; out-of-plan blocks, `unverifiable` seats, and unbound roles surface as decision cards—never silent retries or surprise agent spawning.
7. **Low contextual aggressiveness:** Mechanically verified (`experiments/context-footprint` + `Orbit-Bench`) `≤110`-word router, Hot-Cold board split, and `0`-leak general/sibling isolation.
8. **Portable, local-first collaboration assets:** Plain-text, greppable, worktree- and non-Git-aware, cross-platform (Linux/macOS/Windows), gitignored by default unless teams explicitly export/commit selected deliverables.

### 1.3 Explicit Non-Goals ("Do NOT Build")

| Non-goal | Why |
|---|---|
| Replace Claude / Codex / Pi / Antigravity subagents | Vendors will keep improving inside their walls |
| Let **agents** autonomously spawn new agents | Causes runaway quota burn & roster chaos; **humans** may launch/bind seats explicitly (`orbit run` / UI button), agents never spawn |
| Become a full IDE (LSP, debugger, extension marketplace) | Bottomless maintenance trap; provide fast Code/Markdown/Diff viewing + `$EDITOR` escape hatch instead |
| Build a 10-vendor custom chat renderer inside TUI/GUI | Brittle streaming/UI treadmill; `orbit-tui` stays a pure board and `orbit-app` embeds real `libghostty` agent CLIs |
| Require deep hooks into agent binaries or a permanent server DB | Violates non-invasiveness and zero-daemon Layer 0 adoption |
| Maintain two competing published CLIs (`pipx` Python + Rust) | Double-work & install-path churn; Rust `orbit` is THE single published binary while stdlib `coord.py` stays the `--vendor` Layer-0 fallback |
| Use GPUI as a terminal-native CLI cockpit | GPUI renders to Metal/Vulkan/DirectX and cannot run over SSH/`tmux` |

### 1.4 Resolved Design Defaults

1. **Messaging hierarchy:** Lead with **shared, auditable task board + model-tiered HITL handoffs** as everyday value (works even inside one harness), and frame **cross-harness portability** as the architectural reason state lives in `.orbit/`.
2. **Minimum handoff schema (zero ceremony fatigue):** 3 required fields (`by`, `state` + `next`, 1-line `outcome`) + optional structured fields (`evidence`, `decision`, `slice_id`/`attempt_id`, structured outcome `succeeded`/`failed`/`blocked`, and 4-primitive `decision_card` when `state=blocked`). Detailed plans stay in `stages/NN_*.md`.
3. **Two wake modes:** **`manual`** is the strict default (unchanged `v0.2` behavior, zero daemon). **`always-on`** is explicit opt-in per task on trusted projects, waking **only human-bound roles** with `max_hops` and hard Human Gates.

### 1.5 One-Paragraph Positioning Blurb (README / Docs Ready)

> Coding agents already ship subagents, goals, and swarms—but those loops usually live inside a single product and a single opaque thread. Orbit is a thin, file-based coworker layer: a shared task board, user-bound role sessions, model-tiered skeptical verification, explicit handoffs, and human decision points that work across Pi, Codex, Antigravity, Claude Code, and the next tool you adopt. It does not try to be a smarter agent runtime or another IDE. It keeps collaboration legible, portable, and cheap on context when more than one agent—or a human—has to own the same work.

---

## 2. Target Architecture Summary (Four Coupled Pillars)

### 2.1 Rust Cargo Workspace (One Shared Core, Two Distinct Surfaces, Three Guardrails)

**Anti-Split-Brain Invariant:** `orbit-tui` (terminal) and `orbit-app` (desktop) MUST share the exact same `.orbit/` store and per-machine `orbitd` runtime—never separate incompatible servers.

**Three Rust Simplicity & Velocity Guardrails** (protecting fast CI, contributor ergonomics, and weaker Executor models):
1. **Sync, boring `orbit-core`:** Keep `orbit-core` 100% synchronous (`std::fs`, `std::io`, Rust ≥ 1.89 stdlib `std::fs::File::lock()` replacing deprecated `fs2`, owned data types—zero async trait soup or lifetime gymnastics). `tokio` lives strictly in `orbit-tui` and `orbitd`.
2. **Isolated heavy dependencies:** Isolate SQLite (`rusqlite`) inside a dedicated local-cache crate/feature (`orbit-index`), and keep Stage 4 `ui/orbit-app` (`GPUI` + `libghostty-vt 1.0`/Zig) **outside** the default Slice 1–4 Cargo workspace so incremental `cargo test` stays `<10 s` and pure Rust.
3. **Zero-install Layer-0 preservation:** Keep stdlib `coord.py` as the `--vendor` fallback and keep `skills/`, `orbit/adapters/`, `orbit/templates/`, and `experiments/` in plain Markdown/JSON/Python so most community contributions require zero Rust.

```text
Layer 0 (Universal SSOT — .orbit/ typed JSON/JSONL + auto-rendered Hot Markdown; stdlib coord.py kept for --vendor)
         ▲
         │ Typed JSON / CAS / read_only viewer / fs events
         │
Rust Cargo Workspace (Slices 1–4: pure Rust, zero Zig/GPU deps)
  ├── crates/orbit-core    (sync: v4 compat + v5 Storage trait [JsonlDir SSOT + InMemory],
  │                         std::fs::File::lock() cross-platform CAS, read_only viewer,
  │                         non-Git + Git worktree root discovery, Hot-Cold Markdown projector,
  │                         embedded `orbit guide`, role-session/inbox/trust ledgers)
  ├── crates/orbit-index   (optional/isolated: disposable local ~/.cache/orbit/index.sqlite
  │                         for instant cross-repo search & `orbit ready` DAG queries)
  ├── crates/orbit-cli     (single `orbit` binary: status/ready/handoff/decide/bind/unbind/run/
  │                         guide/init/install/update/migrate/trust/doctor/exec/worktree/tui)
  ├── crates/orbit-tui     (Ratatui 0.30 — pure SSH/tmux Task Board, Code, Diff & Logs; NO chat UI)
  └── crates/orbitd        (opt-in per-machine runtime: persistent PTYs, OSC 7501/7577, draft_wait,
                            per-role EffectWorker lanes, RPC/ACP/hook/PTY wake, versioned SSH/WSL)

Isolated Desktop Workspace (Stage 4 — shares orbit-core + orbitd, adds GPUI + libghostty-vt)
  └── ui/orbit-app         (GPUI + libghostty-vt 1.0: All-in-One Native Agentic Workbench)
```

### 2.2 Unified v5 Storage Architecture & Hot-Cold Board Projection

Replace Markdown as the **mutable machine state store** while preserving compact Markdown as the **zero-friction LLM/human reading surface**, and eliminate `state.md` vs. `README.md` duplication:

| Layer | Format & Location | Mutability & Locking | Why |
|---|---|---|---|
| **1. Single Primary SSOT (`JsonlDir` behind `Storage` trait)** | • `.orbit/tasks/<id>/state.json` — canonical task fields, CAS `revision`, `wake_mode` (`manual`/`always-on`), `max_hops`, optional **`slices[]`** (`slice_id`, `attempt_id`, `owner`, `state`, `outcome`, `claim_refs`, `depends_on` [`blocks`/`discovered-from`]), active **`decision_cards[]`**<br>• `.orbit/tasks/<id>/events.jsonl` — append-only **tree** (`id`, `parent_id`, `type`: `handoff`/`decide`/`slice_attempt`/`wake`/`checkpoint`/`label`/`compaction`, `op_id`, `evidence`)<br>• `.orbit/shared/claims.json` — canonical resource locks<br>• `.orbit/inbox/<role>.jsonl` — durable wake queue<br>• `.orbit/sessions.json` — machine-local human-bound `(task, role) → harness/transport/target/resume_id` + **3-valued liveness** (`live` / `unverifiable` / `exited`) | Rust 1.89+ `std::fs::File::lock()` (Unix + Windows `LockFileEx`) + atomic `temp + sync_all() + replace` (checked close errors); writer open truncates torn tail lines; tested by **`StorageConformance`** | Zero regex parsing bugs, `O(1)` appends, in-place branching/rollback/lossless compaction via `id`/`parent_id`, **safe on ext4/APFS/NTFS AND GPFS/NFS** (avoids SQLite WAL `-shm` mmap corruption on network mounts and avoids maintaining two primary write engines prematurely). Clean `Storage` trait keeps the seam open if a second primary backend is ever justified by benchmarks. |
| **2. Hot-Cold Human & LLM Markdown Layer** | • **Hot (auto-rendered, read-only):** `ORBIT.md`, `.orbit/tasks/<id>/state.md`, `.orbit/shared/README.md` — concise operational state loaded on `/task` (active slices/owners, blockers/cards, recent decisions & handoffs; **no** duplicate Closure or Retained-Artifacts boilerplate)<br>• **Cold (durable authored prose + reconciled metadata):** `tasks/<id>/README.md` (human landing summary, validation matrix, reproduce steps, evidence manifest, closure), `stages/NN_*.md`, `assets/`, `runs/` | Hot Markdown deterministically regenerated on every write; Cold `README.md` reconciled cleanly at stage/closure boundaries without clobbering prose | Eliminates the 5 duplicated sections between `v0.2` `state.md` and `README.md` while keeping Orbit's proven `≤110`-word router and `0`-leak Markdown reading flow. |
| **3. Disposable Local Index** *(optional)* | `~/.cache/orbit/index.sqlite` (**local SSD only**, never inside `.orbit/` or GPFS/NFS) | 100% rebuildable cache for `orbit-tui` / `orbit-cli` / `orbit-app` / `orbitd` | Instant cross-repo dashboard aggregation, full-text search, and `orbit ready` DAG queries with zero binary lock-in or network-FS corruption risk. |

**Mandatory `read_only` Viewer Contract:** `orbit-tui`, `orbit-app`, and read-only CLI queries MUST open storage in explicit `read_only` mode—never mutating files or repairing torn JSONL tails on open (retrying cleanly on racing writer commits).

**Unified Single-Slice Fast Path + Parallel Multi-Executor Slices:** Simple tasks use `slices: []` (1 implicit task slice), preserving the 3-required-field minimum handoff UX with zero extra ceremony. Multi-executor tasks declare explicit `slices[]` bound by `(slice_id, attempt_id)` attempt authority so concurrent Executors advance disjoint slices without task-wide CAS collisions and stale resumed Executors cannot overwrite reassigned slices.

### 2.3 Two-Mode Execution (`manual` vs. `always-on`), Actor Boundary & `/bind-role`

- **`manual` (default):** Zero daemon; exact `v0.2` behavior. `/task <id> <role>` stays strictly read-only and conversation-local.
- **`always-on` (opt-in per task on trusted projects):**
  - **Explicit Actor Boundary (Human Launch Allowed; Agent Spawn Forbidden):**
    - *Human* explicitly binds an existing session via **`/bind-role <task_id> <role>`** (`skills/bind-role/SKILL.md`, `disable-model-invocation: true` → `orbit bind`) OR explicitly launches & binds a seat via `orbit run --task <id> --role <role> -- <harness>` / UI button.
    - *Agents* can **NEVER** spawn a new process/agent. `orbit handoff --next <role> --wake` ONLY wakes an already human-bound seat on that task (`Planner → Executor → Planner`, `Executor → Reviewer → Planner`).
  - **Fail-Closed & 3-Valued Liveness (`live` | `unverifiable` | `exited`):** Handing off to an unbound, `unverifiable`, or `exited` seat never spawns a new agent and never steals work—it raises a Human Attention Decision Card (`role_unbound` / `seat_unverifiable` / `seat_offline`).
  - **Zero Idle Token Burn:** When Planner hands off (`orbit handoff --state ready --next "executor — ..." --wake`), Planner finishes its turn immediately (0 tokens while waiting). When Executor hands back (`--state review --next "planner — ..."`), `orbitd` wakes **that exact same bound Planner session** with history intact.
  - **Safety Guardrails:** `max_hops` (default `6` per stage) + `restart_limit` + hard Human Gates (`State: blocked`, scope/acceptance change, unbound/unverifiable role, destructive cleanup, `git push`) + optional `confirm_wake: true` toggle.
  - **Atomic Commit → Isolated Per-Role `EffectWorker` Lanes:** State + `.orbit/inbox/<role>.jsonl` commit atomically first; `orbitd` drains inbox entries in isolated per-role lanes so a hung role never blocks `Stop`, `Decide`, `Diff`, or another role. On daemon restart/crash, stranded wake effects are retired cleanly to `unverifiable` (never blindly replayed).
  - **Revised 3-Tier Wake Transport** (capability-declared in `orbit/adapters/harnesses.json`):
    1. *Tier 1 — Native RPC / Capability-Detected ACP / Harness Lifecycle Hooks:* `pi --mode rpc` (waiting on **`agent_settled`**, not `agent_end`; bridging 4-primitive `extension_ui_request`), capability-detected ACP (native where available or explicitly configured adapter shims such as `claude-agent-acp` / `codex-acp` — never assumed built-in), and optional native harness lifecycle hook ingestion.
    2. *Tier 2 — Persistent `orbitd` PTY / `tmux` Pane:* Keeps interactive CLIs alive across disconnects (`orbit run --bg` / `orbit attach`), reads `OSC 7501` status (`Working`/`Blocked`/`Done`/`Idle`) & `OSC 7577` resume, enforces **`draft_wait`** while human is typing.
    3. *Tier 3 — Cold CLI Resume / External Card Fallback:* Public resume command (`claude --resume`, `codex exec resume`, `pi --session`) or human notification card.
  - **Versioned Capability-Gated Remote Hosts (SSH/WSL):** Remote `orbitd` connections negotiate explicit `protocol_version` and supported transports so clients and remote GPU/Linux/WSL hosts upgrade independently—never silently falling back to local execution when remote authority is unproven.

### 2.4 Two-Surface UI Boundary: `orbit-tui` vs. `orbit-app`

| Surface | Location & Goal | Displays / Owns | Explicitly Skips |
|---|---|---|---|
| **`orbit-tui`** *(Slice 1 / Stage 3.1, Ratatui `0.30`)* | Sidecar terminal cockpit (`<10 ms` `tmux` popup, pane, or `--inline`) next to agent terminals (Git & non-Git workspaces) | **`1` Board & Handoffs** (rendered Hot `state.md`, `stages/*.md`, active slices, full `events.jsonl` history, claims, bound role-seat roster, pinned 4-primitive Decision Cards) · **`2` Files & Code** (tree, fuzzy `f`/`<Ctrl-p>`, syntax-highlighted viewer, grep `F`, `e` → `$EDITOR`) · **`3` Diff** (worktree-aware side-by-side/unified, hunk nav) · **`l` Logs** (`runs/*.log` live tail) · **`h`/`D`/`S`/`p`** & wake/unbind actions | **Multi-role chat UI** (users already talk to `agy`/`pi` in their own terminal panes), code editor reimplementation, GPU requirement |
| **`orbit-app`** *(Stage 4, `GPUI` + `libghostty-vt 1.0`)* | All-in-one native desktop workbench so devs and general users don't need separate terminals + casual VS Code | Embedded live **`libghostty-vt`** agent panes (`agy` CLI, `pi`, `claude`, `codex`, shells; splittable side-by-side + Worker Peek) + built-in File/Code/Markdown/Diff viewer & quick edit + always-live Orbit Board sidebar (multi-repo + non-Git folders + remote SSH `orbitd`, Decision Cards, stage checklist, `events.jsonl` timeline) | Full IDE bloat (LSP autocomplete, language debuggers, plugin marketplace — keep 1-click "Open in `$EDITOR`/IDE"), custom JS-mod window-manager runtime |

---

## 3. Detailed Implementation-Ordered Execution Roadmap

Work is ordered into **independently shippable vertical slices** so every milestone delivers real daily value, avoids building throwaway tooling, and preserves existing `v4` boards cleanly. Each slice begins with a focused deep-dive & acceptance-gate lock before coding.

```text
Stage 01 (Baseline Audit) ──▶ Phase 0.5 (OSS + CI + Unified RFC Lock)
                                │   [Parallel Track B: Orbit-Bench token/cost evals]
                                ▼
                              Slice 1 (Rust Workspace + orbit-tui on v4 + Non-Git Root + orbit guide)
                                ▼
                              Slice 2 (Unified v5 JsonlDir SSOT + Hot-Cold + Parallel Slices + Decision Cards)
                                ▼
                              Slice 3 (/bind-role + orbitd Shared Runtime + Capability-Gated SSH/WSL)
                                ▼
                              Slice 4 (Global Install, Trust Gate, Docs Site & Neovim Deprecation)
                                ▼
                              Stage 4 (orbit-app: Isolated GPUI + libghostty-vt Workbench)
```

---

### Phase 0.5 — `v0.2.x`: OSS Hygiene, CI Foundation & Unified RFC Lock *(Next Up)*

- **Goal:** Establish automated CI safety nets, contributor docs, and locked unified positioning before writing Rust code—while skipping any throwaway Python `pipx` CLI.
- **Deliverables:**
  - Approve and merge this unified RFC 0002 (reconciling Issue #3 and PR #4).
  - Add `.github/workflows/ci.yml` running `unittest`, `coord.py check --links`, `tests/test_assets.py` word-budget gates, and `git diff --check` (with a ready slot for `cargo test` in Slice 1).
  - Add `CONTRIBUTING.md`, `SECURITY.md`, and Issue/PR templates; clean untracked `toolkit/__pycache__` residue.
  - Refresh [`README.md`](../../README.md) & [`README.zh-CN.md`](../../README.zh-CN.md) intro with the sharpened positioning blurb, *"When to prefer Native Subagents vs. Orbit"* summary, and concise quick start (moving lengthy manual install prose into [`INSTALL.md`](../../INSTALL.md)).
- **Exit Criteria:** Unified RFC approved; GitHub Actions CI green on PRs; `tests/test_assets.py` green.

---

### Slice 1 (Stage 3.1) — Rust Workspace & Native `orbit-tui` on Existing v4 Boards

- **Why First:** Delivers an immediate `<10 ms`, fluent native replacement for the `6,501`-line Neovim cockpit (`sidebar.lua` alone is `2,484` LOC) that you can dogfood on real `v0.2` `.orbit/` repositories on day one with **zero board migration risk**—and bootstraps the single published `orbit` binary early.
- **Crate Stack (Pure Rust, MSRV ≥ 1.89):** `std::fs::File::lock()` (cross-platform Unix/Windows locking — no deprecated `fs2`) · `ratatui 0.30` + `crossterm` (CSI Mode 2026 sync, OSC 52, mouse/resize) · `tokio` (strictly in `orbit-tui`) · `pulldown-cmark` · `syntect` · `similar` · `nucleo-matcher` · `tui-textarea` · `clap` · `serde`/`serde_json`.
- **Concrete Deliverables:**
  1. **Workspace scaffold:** `Cargo.toml` workspace with `crates/orbit-core` (100% sync), `crates/orbit-cli` (binary `orbit`), and `crates/orbit-tui`; add `cargo test` to CI.
  2. **v4 Compat Adapter, Non-Git Root & Embedded Guides (`crates/orbit-core`):**
     - Reads existing `ORBIT.md`, `.orbit/shared/README.md`, `.orbit/tasks/*/state.md`, `stages/*.md`, and `runs/*.log` strictly read-only.
     - Routes CAS mutations (`handoff`, `decide`, `set-state`, `release`) via `coord.py --expected <rev> --msg-file -` (or native CAS-identical lock writer) handling exit codes `0 / 2 / 3 / 4`.
     - **Non-Git + Git root discovery:** `--root <dir>` → nearest ancestor with `ORBIT.md`/`.orbit/` → `git rev-parse --git-common-dir` (unlocking non-Git workspaces from day one).
     - **CLI-served version-matched guides (`orbit guide <topic>`):** Embedded via `include_str!()` (zero doc-vs-CLI drift; gated by Tier A footprint checks).
  3. **Native TUI Cockpit (`crates/orbit-tui/src/`):**
     - **Dual display modes:** Fullscreen alt-screen (`orbit tui`), optional `tmux` popup wrapper (`orbit tui --popup`), `--inline` main-screen quick view, and `--readonly`.
     - **Left Rail:** Grouped Attention (`[BLK]`, `[REV]`) → Active (`[RUN]`, `[RDY]`) → collapsible Closed (`c`) → collapsible Claims (`C`) + responsive width breakpoints & ASCII fallback (`ORBIT_ASCII=1`).
     - **View `1` — Board & Handoffs:** Rendered `state.md` + active `stages/NN_*.md` (via `pulldown-cmark` + `syntect`) + full scrollable handoffs & decisions list.
     - **View `2` — Files & Code:** Worktree-aware file tree, instant fuzzy file open (`f` / `<Ctrl-p>` via `nucleo-matcher`), syntax-highlighted code viewer with line numbers, live grep (`F`), and `e` → suspend alt-screen & open `$EDITOR`.
     - **View `3` — Git Diff:** Side-by-side / unified toggle (`v`), inline word-diff highlights (`similar` + `syntect`), hunk navigation (`]c`/`[c`), scope toggle (`g`), and Visual/line-range **Quote → Handoff**.
     - **Split `l` — Live Logs:** Non-blocking auto-tailing bottom split for `runs/*.log` + GPFS/NFS-safe 2–3s mtime polling (`FocusGained` instant refresh).
     - **Modals & Actions:** Floating multi-line `handoff` (`h`), `decide` (`D`), `set-state` (`S`), `<Ctrl-p>` Command Palette, OSC 52 pickup copy (`p`), help (`?`), quit (`q`).
- **Verification & Exit Criteria:**
  - `cargo test` unit + Ratatui `TestBackend` snapshot tests covering layout breakpoints, Markdown/diff rendering, CAS exit `3` stale-rev recovery, `--readonly` guard, non-Git root fallback, and GPFS/NFS mtime watcher.
  - Cold start `< 15 ms` verified against Stage 01 baseline; `ui/orbit-ui` (Neovim) kept intact for side-by-side comparison.

---

### Slice 2 (Stage 3.2) — Unified v5 Storage (`JsonlDir` SSOT), Hot-Cold Projection, Parallel Slices & Decision Cards

- **Why Second:** Replaces fragile Markdown regex parsing (`coord_lib/markdown.py`) and the `state.md` vs. `README.md` drift surface while `orbit-tui` is already live—baking parallel slices, attempt authority, and 3-valued liveness into v5 from Day 1 to prevent a breaking v6 migration.
- **Concrete Deliverables:**
  1. **`Storage` Trait & Single Primary `JsonlDir` Backend (`crates/orbit-core/src/storage/`):**
     - Primary GPFS/NFS/Windows-safe backend: `.orbit/tasks/<id>/state.json`, tree-structured `events.jsonl` (`id`, `parent_id`, `type`, `op_id`, `evidence`), `.orbit/shared/claims.json`, `.orbit/inbox/<role>.jsonl`. Writer open truncates torn tail lines; `std::fs::File::lock()` + atomic `temp + sync_all() + replace`.
     - **Mandatory `read_only` Open Mode:** Used by `orbit-tui` and read-only commands; never mutates or repairs files, cleanly retries racing commits.
     - **Shared `StorageConformance` Test Suite:** Runs against `JsonlDir` and `InMemory` backends (CAS conflicts, torn-tail recovery, concurrent `read_only` reader, tree branch/rollback/compaction, slice attempt authority). *(Primary SQLite WAL backend is explicitly deferred unless real scale benchmarks prove `JsonlDir` + compaction + local index insufficient.)*
  2. **Unified v5 Schema (Simple Fast Path + Parallel Slices):**
     - Preserves 3-field single-slice default (`slices: []`) for zero ceremony on simple tasks.
     - First-class optional `slices[]` (`slice_id`, `attempt_id`, `owner`, `state`, structured `outcome: succeeded|failed|blocked`, `claim_refs`, typed DAG `depends_on` [`blocks`, `discovered-from`]) preventing multi-executor CAS collisions and stale-attempt overwrites.
     - First-class **3-valued liveness** (`live` | `unverifiable` | `exited`) on bound seats/heartbeats.
     - **4-Primitive HITL Decision Cards** (`select` + `recommended`, `confirm`, `input`, `editor`, correlation `id`, optional `timeout`) rendered natively as interactive pinned cards in `orbit-tui`.
  3. **Hot-Cold Deterministic Markdown Projector:**
     - Regenerates crisp, minimal **Hot** `state.md`, `ORBIT.md`, and `shared/README.md` on every write (removing redundant Closure & Retained-Artifacts boilerplate from the hot board).
     - Reconciles structured sections of **Cold** `tasks/<id>/README.md` at stage/closure boundaries without overwriting human prose.
  4. **Lossless Migration (`orbit migrate --dry-run | --apply`):** Paused-writer + backup-gated `v4 (.orbit/state.md) → v5 (state.json + events.jsonl + Hot state.md)` keeping closed task bodies byte-for-byte intact.
  5. **CLI Power Tools & Isolated Disposable Local Index (`crates/orbit-index`):**
     - `orbit ready` (zero-blocker task/slice query), `orbit worktree`, `orbit exec` (structured `runs/<id>/run.json` + exit/failure taxonomy + git rev pin), `orbit doctor`.
     - Disposable local-SSD-only `~/.cache/orbit/index.sqlite` (100% rebuildable from JSONL) powering instant multi-repo search & DAG queries in `orbit-tui` / `orbit-cli`.
- **Verification & Exit Criteria:**
  - `StorageConformance` 100% green; `experiments/context-footprint` Tier A (`0` leaks) and Tier B (`11/11`) 100% green with auto-rendered Hot `state.md`.
  - `orbit-tui` switches cleanly from v4 compat to native v5 `read_only` store (`< 2 ms` load for 100 tasks).

---

### Slice 3 (Stage 3.3) — Role Binding Skill (`/bind-role`), `orbitd` Per-Machine Runtime & Capability-Gated Remote

- **Why Third:** Builds directly on Slice 2's `.orbit/inbox/<role>.jsonl`, `events.jsonl`, 3-valued liveness, and 4-primitive Decision Cards to enable safe Planner ↔ Executor mutual wake-up strictly across human-bound seats.
- **Concrete Deliverables:**
  1. **Role-Binding CLI, Human Launch & Skill (`skills/bind-role/`):**
     - `orbit bind --task <id> --role <planner|executor|reviewer> [--replace]`, `orbit unbind`, and human-initiated `orbit run --task <id> --role <role> -- <cmd>`: records live handle (`$ORBIT_PTY_ID`, `$TMUX_PANE`, Pi RPC handle, harness, PID, host) in `.orbit/sessions.json`, updates task board via CAS, and **refuses silent seat hijacking** unless `--replace` is confirmed.
     - Explicit-only skill `skills/bind-role/SKILL.md` (`disable-model-invocation: true`, plus `agents/openai.yaml` and `skills/manifest.json` entry): human runs `/bind-role auth_fix planner` in `agy` and `/bind-role auth_fix executor` in `pi`; loads only Hot `state.md` + active `stages/NN_*.md` (keeping `/task` read-only for `manual` mode).
  2. **Two-Mode Task Configuration (`manual` vs. `always-on`):**
     - `manual` (default, zero daemon) vs. `always-on` (opt-in per task on trusted projects, configurable `max_hops` default `6`, `restart_limit`, optional `confirm_wake: true`).
     - **Strict Actor Enforcement:** `orbit handoff --next <role> --wake` ONLY enqueues wake for an already human-bound seat; if `<role>` is unbound, `unverifiable`, or `exited`, **never spawns a new agent**—transitions to Human Attention Decision Card (`role_unbound` / `seat_unverifiable` / `seat_offline`).
  3. **Opt-In Per-Machine Runtime (`crates/orbitd`):**
     - Shared backend for `orbit-tui` (and future `orbit-app`), running locally or on remote SSH/WSL hosts.
     - Atomic commit first → isolated **per-role `EffectWorker` lanes** draining `.orbit/inbox/<role>.jsonl` (hung role never blocks `Stop`, `Decide`, `Diff`, or another role; stranded effects on daemon restart retire to `unverifiable` instead of blind replay).
     - **Revised 3-Tier Wake Transport** (declared in `orbit/adapters/harnesses.json`):
       - *Tier 1 — Native RPC / Capability-Detected ACP / Harness Hooks:* `pi --mode rpc` (waits for **`agent_settled`**; `prompt`/`steer`/`follow_up` + 4-primitive `extension_ui_request`), capability-detected ACP (only when native or adapter shim like `claude-agent-acp`/`codex-acp` is explicitly detected), and native harness lifecycle hook ingestion.
       - *Tier 2 — Persistent `orbitd` PTY / `tmux`:* Keeps interactive CLIs alive across disconnects (`orbit run --bg` / `orbit attach`), reads `OSC 7501` status & `OSC 7577` resume, enforces **`draft_wait`** while human is typing.
       - *Tier 3 — Cold CLI Resume / External Fallback:* Public resume command (`claude --resume`, `codex exec resume`, `pi --session`) or human notification card.
     - **Capability-Gated Mixed-Version Remote Protocol (SSH/WSL):** Negotiates `protocol_version` and capabilities on connect so clients and remote hosts upgrade independently; never silently falls back to local execution when remote authority is unproven.
  4. **TUI Role Roster & Push Hooks:**
     - `orbit-tui` displays live bound role seats (`Planner: agy [live·idle]`, `Executor: pi [live·working]`, `Reviewer: [unbound]`), 1-key `manual` ↔ `always-on` toggle, `Confirm & Wake`, and `Unbind`.
     - Transition hooks (`.orbit/hooks/on_transition.*`, trust-gated) + templates for Bark, ntfy, Feishu, Telegram + `watch-job` / `watch-pr` + optional `@orbit-harness/pi-extension` Pi package.
- **Verification & Exit Criteria:**
  - Deterministic mock-RPC (`agent_settled`), mock-ACP, mock-hook, and mock-PTY E2E tests proving: (a) `Planner → Executor → Planner` mutual wake & rework without amnesia; (b) `0` idle tokens while waiting; (c) fail-closed `role_unbound`/`seat_unverifiable`/`seat_offline` (never spawns); (d) `draft_wait` pauses wake while human types; (e) `max_hops` cutoff routes to `blocked` + Human Gate; (f) daemon crash retires stranded wakes to `unverifiable`; (g) mixed-version remote handshake rejects unproven local fallback.

---

### Slice 4 (Stage 3.4) — Standardized Global Install, Project Trust Gate, Docs & Neovim Sunset

- **Why Last in Stage 3:** Standardizes packaging, self-update, and migration **once** after the single `orbit` binary, v5 layout, `/bind-role` skill, and `orbitd` paths are proven and stable—avoiding repeated installer rewrites.
- **Concrete Deliverables:**
  1. **Standard Global Install & Pinned Self-Update:**
     - Prebuilt static release binaries (Linux `x86_64`/`aarch64`, macOS `arm64`/`x86_64`, Windows `x86_64`) + `SHA256SUMS` + `install.sh` / `install.ps1` + Homebrew/Cargo options.
     - `orbit install --global`: installs `~/.local/bin/orbit`, global `WORKFLOW.md`/templates/`harnesses.json`, opted-in global skills (`~/.agents/skills/`, `~/.claude/skills/`, `~/.pi/agent/skills/`), and initializes `~/.config/orbit/{settings.json,repos.json,trust.json}`.
     - Extended `.orbit/install-manifest.json` recording `harnesses`, `profile`, `orbit_version`, `install_method`, and update timestamps.
     - `orbit update`: verifies `SHA256SUMS`, updates binary + global skills **once** for all repos, and prints only new `CHANGELOG.md` entries since last seen version. `/update-orbit` becomes a thin skill delegator (`orbit update --dry-run` → approve → `orbit update --apply`).
  2. **1-Second Per-Repo Init & Declarative Scoping:**
     - `orbit init`: creates data root only (`ORBIT.md`, `.orbit/{shared/,tasks/,project-profile.md,settings.json}`, `.git/info/exclude`, and per-repo `AGENTS.md` / `.claude/rules/orbit.md` router block). **Zero duplicated files across linked `git worktree`s.**
     - Optional `.orbit/settings.json` narrows/overrides global skills (`skills: ["-dream-reflect"]`, `autoload: false`) with canonical source deduplication.
     - `orbit init --vendor`: opt-in self-contained fallback bundling `.orbit/tools/coord.py` for repos without global `orbit`.
     - Optional `orbit install --global-router` (~30-word conditional rule activating only when `ORBIT.md` exists, gated by `experiments/context-footprint` `0`-leak check).
  3. **Explicit Project-Trust Boundary (`~/.config/orbit/trust.json`):**
     - Passive reads (`ORBIT.md`, `state.json`, `state.md`, `stages/*.md`, `orbit tui --readonly`) work without trust.
     - Executable repo resources (`.orbit/hooks/*`, `always-on` wake automation, repo-local plugins/skills) are **blocked** until explicit `orbit trust <canonical-root>` (or `--approve` for CI).
     - **Honest security documentation:** `trust.json` is strictly an **input-loading / auto-execution gate** preventing untrusted clones from running local hooks/skills/automation automatically—it is **not** an OS kernel sandbox for agent shell execution.
  4. **Clean Deprecation & Docs Consolidation:**
     - Mark `ui/orbit-ui` (Neovim) deprecated and provide a one-command cleanup (`orbit-ui --uninstall` → `orbit install --global`).
     - Evaluate & stand up a bilingual (EN / 简体中文) static documentation site once v0.3 CLI/workflow settles, keeping agent-consumed files strictly governed by word budgets.
- **Verification & Exit Criteria:**
  - Clean-machine E2E test: `install.sh` → `orbit install --global` → `orbit init` across 2 repos + linked worktree + non-Git folder → untrusted-repo hook/always-on block test → `orbit trust` → `orbit update --dry-run/--apply`.

---

### Stage 4 (Post-Stage 3) — `orbit-app`: Native Desktop Agentic Workbench (`GPUI` + `libghostty-vt`)

- **Goal:** Deliver one native macOS/Linux/Windows desktop window so developers and general users do **not** need separate terminal windows (`tmux`/Ghostty) AND casual VS Code during daily multi-agent work—built strictly in an **isolated workspace** on top of the **exact same `orbit-core` + `orbitd` runtime** as `orbit-tui`.
- **Target Layout (Herdr-Style `libghostty` Workspace + Orbit Board Fused):**

```text
┌───────────────────┬───────────────────────────────────────┬──────────────────────────┐
│ SPACES & TASKS    │ WORKSPACE CANVAS (Tabs / Splits)      │ ORBIT BOARD & REVIEW     │
│                   │ [🧠 agy (Planner)] [⚡ pi (Executor)*] │ [Board] [Files] [Diff]   │
│ ▾ local/my-repo   │ [📄 02_oauth.md]   [🔍 Diff (+42 -8)] ├──────────────────────────┤
│  ▼ [BLK] auth_fix ├───────────────────────────────────────┤ [!] DECISION CARD        │
│    ● agy  [idle]  │                                       │  UUID vs int64 in        │
│   ▸● pi   [blk!]  │   Embedded libghostty-vt terminal     │  models/user.py:L42?     │
│    $ shell        │   running REAL interactive `pi` CLI   │  [✓ UUID*] [int64]       │
│                   │                                       ├──────────────────────────┤
│  ▶ [RUN] perf_opt │   $ pi --session sess_12              │ Stage 2 (02_oauth.md):   │
│    ● codex [run]  │   > Implemented OAuth state token...  │ [x] OAuth state token    │
│                   │   > pytest: 12 passed                 │ [ ] user_id migration    │
│ ▾ ssh/gpu-box-01  │   > Blocked on user_id schema         │ [ ] Negative tests       │
│  ▶ [RUN] train_v4 │   > _  (type directly to `pi` here!)  ├──────────────────────────┤
│                   │                                       │ Handoffs (events.jsonl): │
│ ───────────────── │   (Or split side-by-side:             │ • 17:01 agy → pi         │
│ [+ New Task]      │    Left: 🧠 agy  |  Right: ⚡ pi)     │ • 17:08 pi → [BLOCKED]   │
│ [+ Add SSH Host]  │                                       │ [Wake 🧠 agy] [Copy rev] │
└───────────────────┴───────────────────────────────────────┴──────────────────────────┘
```

- **Concrete Deliverables:**
  - Isolated Rust `GPUI` + `libghostty-vt 1.0` desktop client connecting to local + remote SSH/WSL `orbitd` instances (supporting both Git worktrees and non-Git folders).
  - Embedded live native agent terminals (`agy` CLI, `pi`, `claude`, `codex`, shells) with splits, `OSC 7501` status rings, and Worker Peek.
  - Built-in File Tree, syntax-highlighted Code/Markdown Viewer & Quick Edit, Side-by-Side Git Diff (with inline diff annotations routed back to task slices), `runs/*.log`, and rich `assets/` previews (images/Mermaid)—with 1-click "Open in `$EDITOR`/IDE" and zero LSP/debugger bloat.
  - Always-live Orbit Board sidebar with pinned 4-primitive Decision Cards, bound role seats, slice/stage checklists, and `events.jsonl` tree explorer.
  - *(Optional, demand-driven)* Lightweight Web PWA / mobile companion over `orbitd` JSON/CAS for decision-card triage.

---

### Parallel Track B — `Orbit-Bench` & Cross-Harness Evaluation *(Runs Alongside Phase 0.5 – Slice 4)*

- **Goal:** Back Orbit's low-context and model-tiered efficiency claims with reproducible, versioned token & cost benchmarks as v5 Hot-Cold boards, `orbit guide`, and `/bind-role` evolve.
- **Concrete Deliverables:**
  - Extend [`experiments/context-footprint`](../../experiments/context-footprint/README.md) beyond word counts and Pi-only captures to track real **input tokens, cached tokens, output tokens, wall-clock latency, and estimated USD cost**.
  - Expand mechanical & behavioral harness parity across **Pi, Antigravity, Codex CLI, and Claude Code**.
  - Curate a self-contained synthetic multi-step benchmark suite (**Orbit-Bench**) comparing *Baseline (no Orbit)* vs. *Orbit Solo* vs. *Orbit Model-Tiered Cowork*, and publish versioned scorecards while keeping zero-cost mock gates in CI.

---

## 4. Implementation Order Tracker

| Order | Milestone | Core Output | Deep-Dive Gate / Status |
|---|---|---|---|
| Baseline | **`v0.2.0`** | Modular `orbit/` + `skills/` + `ui/orbit-ui/` (Neovim), v4 `.orbit/`, `coord_lib/` (`2096c5d`) | **Published** |
| **0** | **Stage 01: Baseline Audit** | Live test matrix, Tier A/B footprint, POSIX/regex/Hot-Cold overlap audit, `N=1..100` `coord.py` latency | **Active** (non-blocking Executor slice) |
| **1** | **Phase 0.5: OSS, CI & RFC Lock** | Unified RFC 0002 approval + GitHub Actions CI + `CONTRIBUTING.md` + `SECURITY.md` + README positioning refresh | **Next Up** |
| **2** | **Slice 1 (Stage 3.1): `orbit-tui` on v4** | Pure-Rust workspace (`orbit-core` sync + `std::fs::File::lock()` + non-Git root + `orbit guide`, `orbit-cli`, `orbit-tui` Ratatui `0.30`) + `cargo test` in CI | **Planned** *(needs Slice 1 deep-dive)* |
| **3** | **Slice 2 (Stage 3.2): Unified v5 Storage & Cards** | Single primary `JsonlDir` SSOT + `StorageConformance` + `read_only` contract + Hot-Cold projection + optional `slices[]`/`attempt_id`/DAG + 3-valued liveness + 4-primitive Decision Cards + local `orbit-index` SQLite cache + `ready`/`migrate`/`exec`/`worktree`/`doctor` | **Planned** *(needs Slice 2 deep-dive)* |
| **4** | **Slice 3 (Stage 3.3): `/bind-role` & `orbitd`** | `skills/bind-role/` + `orbit bind/unbind/run` (human launch only, never agent spawn) + `manual`/`always-on` + `orbitd` per-role `EffectWorker` lanes + revised 3-tier wake (Pi `agent_settled`/detected ACP/hooks/PTY `OSC 7501`/`7577` + `draft_wait`) + versioned SSH/WSL + push hooks | **Planned** *(needs Slice 3 deep-dive)* |
| **5** | **Slice 4 (Stage 3.4): Global Install & Trust** | Static binaries + `SHA256SUMS` + `install.sh` + `orbit install --global`/`update`/`init [--vendor]`/`trust` + declarative skill overlays + `trust.json` input-loading gate + docs site + deprecate Neovim `ui/orbit-ui` | **Planned** *(needs Slice 4 deep-dive)* |
| **6** | **Stage 4: `orbit-app` Desktop Workbench** | Isolated Rust `GPUI` + `libghostty-vt 1.0` workspace over shared `orbit-core`/`orbitd` (live agent panes + Code/Diff/inline annotations + Orbit Board + SSH/non-Git hosts) | **Planned (Post-Stage 3)** *(needs Stage 4 deep-dive)* |
| **Parallel** | **Track B: `Orbit-Bench`** | Real token/cache/cost accounting + cross-harness eval parity (`pi`/`agy`/`codex`/`claude`) + CI mock gates + published scorecards | **Parallel** *(starts alongside Orders 1–2)* |

---

## 5. Clean-Room Design Provenance

Architectural patterns in this RFC were informed by clean-room study of the following open-source projects (zero code or prose copied), consolidated with GitHub Issue #3 (`[RFC] Orbit Long-Term Roadmap`):
- **[`earendil-works/pi`](https://github.com/earendil-works/pi)** (MIT): JSONL RPC lifecycle (`agent_settled`, `steer`/`follow_up`) & 4-primitive `extension_ui_request` dialog protocol, pluggable storage conformance & `read_only` viewer semantics, durable signals/sleeps & `restart_limit` breakers, `id`/`parent_id` JSONL trees, dual main/alt-screen TUI modes, declarative global/local package filtering, and the `trust.json` project-trust input-loading boundary.
- **[`herdrdev/herdr-core`](https://github.com/herdrdev/herdr-core) & [`herdrdev/herdr-app`](https://github.com/herdrdev/herdr-app)** (Apache-2.0): Headless per-machine persistent PTY runtime (`draws nothing, guesses nothing`) surviving window closes and remote SSH hops, `OSC 7501` status / `OSC 7577` resume protocols, `draft_wait` human-typing protection, `GPUI` + `libghostty-vt` desktop workspace layout with Worker Peek—and the explicit Anti-Split-Brain invariant unifying TUI and Desktop App onto one shared runtime.
- **[`pingdotgg/t3code`](https://github.com/pingdotgg/t3code)** (MIT): Pure command-decision → atomic commit vs. isolated per-lane non-blocking `EffectWorker` separation (retiring stranded effects on restart), capability-discovered ACP + native RPC adapters, typed versioned wire contracts, and workspace-local execution ownership.
- **[`gastownhall/beads`](https://github.com/gastownhall/beads)** (formerly `steveyegge/beads`, MIT): Single-SSOT JSONL paired with an ephemeral rebuildable local SQLite query cache, typed task/slice dependency graphs (`blocks`, `discovered-from`, `parent-child`), and zero-blocker `ready` queries.
