# RFC 0002: Orbit v0.3+ Architecture & Development-Ordered Roadmap

- **Status:** Draft — Ready for Final Review (supersedes [RFC 0001](0001-modular-coord-and-panel.md) §5 Stage 3)
- **Base Release:** `v0.2.0` (`2096c5d`)
- **Created:** 2026-12-22 · **Revised:** 2026-12-23

---

## 1. Strategic Positioning: Orbit vs. Native Subagents / Swarms

**Purpose:** Keep Orbit's roadmap and messaging focused on its durable wedge instead of drifting into "yet another multi-agent runtime" or a full IDE.

**Positioning line:**  
Vendors make agents smarter *inside one stack*. Orbit makes **different agents and humans** collaborate on **one shared, auditable task board**—with low context, model-tiered skeptical audit, explicit handoffs, user-bound mutual wake, and human gates.

### 1.1 Side-by-Side Comparison

| Dimension | Native subagent / goal / swarm (typical) | Orbit |
|---|---|---|
| **Primary unit** | One parent agent + children in the same runtime | One **task board** + user-bound roles across sessions |
| **Runtime boundary** | Usually single product (Claude Code / Codex / Pi / Antigravity / …) | **Cross-harness** (Pi, Codex, Antigravity, Claude Code, …) |
| **State of truth** | Thread / cloud session / vendor memory | **Repo-local files** (`.orbit/`, typed JSON/JSONL + rendered Markdown, handoffs, decisions) |
| **How work is split** | Parent decides and spawns children internally | Explicit **handoff contracts** between **user-bound** roles (never agent-spawns-agent) |
| **Verification model** | Often trusts subagent summary or passing tests | **Model-tiered skeptical audit** (Planner writes baseline-failing acceptance checks and independently audits raw diffs/outputs) |
| **Context policy** | Often accumulates; easy to bloat | **Low-context by design** (`≤110`-word router, on-demand load, verified `0`-leak task isolation) |
| **Role memory** | Child often ephemeral; or everything in one blob | **Per-role session within a task** (continuable for rework); **cross-role isolated** |
| **Human role** | Approve final answer or interrupt chat | **Human owns the roster & real gates** (role binding, plan lock, block decision cards, accept/reject, push) |
| **Audit / replay** | Chat log; hard to explain "why the handoff" | **Decision points + handoffs + wake events as first-class append-only tree records** |
| **Switching tools mid-task** | Costly; context does not travel cleanly | Designed for **resume on another harness** over the same board |
| **Invasiveness** | Built into the agent product | **Non-invasive**: adapters + files + public launch/resume/RPC paths; no binary hooks |
| **Daemon** | Often always-on product features | **Zero-daemon Layer 0 core** (`manual` default); strictly opt-in per-machine runtime (`orbitd`) for `always-on` |
| **Success metric** | Task completed inside one product | Task completed with **clear ownership trail** across people and tools |

### 1.2 Respecting Native Multi-Agent vs. What Orbit Claims

Native subagent/swarm is strong when you live inside one coding agent all day, want fast internal decomposition without process overhead, don't need cross-vendor handoff tomorrow, and "who decided what" matters less than "it shipped." Orbit does **not** claim to beat vendors on raw subagent IQ or tool breadth.

**Orbit claims only these:**
1. **Shared task truth outside any one agent:** Plan, stage, claims, handoffs, and blocks live in `.orbit/`—not trapped in a single thread.
2. **Cross-harness coworker workflow:** Planner on a strong reasoner (`agy`), Executor on a fast/cheap harness (`pi`), Reviewer elsewhere—same board.
3. **Model-tiered skeptical verification:** Planner owns core design and baseline-failing acceptance checks, and independently audits raw code diffs and outputs rather than trusting summaries alone.
4. **Rework without amnesia (within role):** User-bound role sessions within a task cycle keep history retained *for that role* across rework loops.
5. **Explicit, reviewable handoffs:** Not a black-box `delegate()`. Contract, evidence, decision, and outcome are written down.
6. **Human-in-the-loop as protocol, not afterthought:** Human binds every role seat; out-of-plan blocks and unbound roles surface as decision cards, never silent retries or surprise agent spawning.
7. **Low contextual aggressiveness:** Mechanically verified (`experiments/context-footprint`) `≤110`-word router and `0`-leak general/sibling isolation.
8. **Portable, local-first collaboration assets:** Plain-text, greppable, worktree-aware, gitignored by default (never polluting Git history unless teams explicitly export/commit selected deliverables).

### 1.3 Explicit Non-Goals ("Do NOT Build")

| Non-goal | Why |
|---|---|
| Replace Claude / Codex / Pi / Antigravity subagents | Vendors will keep improving inside their walls |
| Let agents autonomously spawn new agents | Causes runaway quota burn & roster chaos; human binds every role seat explicitly |
| Become a full IDE (LSP, debugger, extension marketplace) | Bottomless maintenance trap; provide fast Code/Markdown/Diff viewing + `$EDITOR` escape hatch instead |
| Build a 10-vendor custom chat renderer inside TUI/GUI | Brittle streaming/UI treadmill; `orbit-tui` stays a pure board and `orbit-app` embeds real `libghostty` agent CLIs |
| Require deep hooks into agent binaries or a permanent server DB | Violates non-invasiveness and zero-daemon Layer 0 adoption |
| Use GPUI as a terminal-native CLI cockpit | GPUI renders to Metal/Vulkan/DirectX and cannot run over SSH/`tmux` |

### 1.4 Resolved Design Defaults

1. **Messaging hierarchy:** Lead with **shared, auditable task board + model-tiered HITL handoffs** as everyday value (works even inside one harness), and frame **cross-harness portability** as the architectural reason state lives in `.orbit/`.
2. **Minimum handoff schema (zero ceremony fatigue):** 3 required fields (`by`, `state` + `next`, 1-line `outcome`) + 3 optional structured fields (`evidence`, `decision`, and 4-primitive `decision_card` only when `state=blocked`). Detailed plans stay in `stages/NN_*.md`.
3. **Two wake modes:** **`manual`** is the strict default (unchanged `v0.2` behavior, zero daemon). **`always-on`** is explicit opt-in per task on trusted projects, waking **only user-bound roles** with `max_hops` and hard Human Gates.

### 1.5 One-Paragraph Positioning Blurb (README / Docs Ready)

> Coding agents already ship subagents, goals, and swarms—but those loops usually live inside a single product and a single opaque thread. Orbit is a thin, file-based coworker layer: a shared task board, user-bound role sessions, model-tiered skeptical verification, explicit handoffs, and human decision points that work across Pi, Codex, Antigravity, Claude Code, and the next tool you adopt. It does not try to be a smarter agent runtime or another IDE. It keeps collaboration legible, portable, and cheap on context when more than one agent—or a human—has to own the same work.

---

## 2. Target Architecture Summary (Four Coupled Pillars)

### 2.1 Rust Cargo Workspace (One Shared Core, Two Distinct Surfaces)

**Anti-Split-Brain Invariant:** `orbit-tui` (terminal) and `orbit-app` (desktop) MUST share the exact same `.orbit/` store and per-machine `orbitd` runtime—never separate incompatible servers.

```text
Layer 0 (Universal SSOT — .orbit/ typed JSON/JSONL + auto-rendered Markdown; stdlib coord.py kept for --vendor)
         ▲
         │ Typed JSON / CAS / read_only viewer / fs events
         │
Rust Cargo Workspace
  ├── crates/orbit-core    (v4 compat + v5 pluggable Storage trait [JSONL tree | SQLite WAL],
  │                         CAS + flock, read_only viewer, git diff & worktree engine,
  │                         role-session & inbox registry, trust ledger, installer/updater,
  │                         disposable ~/.cache/orbit/index.sqlite)
  ├── crates/orbit-cli     (single `orbit` binary: status/handoff/decide/bind/unbind/init/
  │                         install/update/migrate/trust/doctor/exec/worktree/tui)
  ├── crates/orbit-tui     (Ratatui 0.30 — pure SSH/tmux Task Board, Code, Diff & Logs; NO chat UI)
  ├── crates/orbitd        (opt-in per-machine runtime: persistent PTYs, OSC 7501/7577, draft_wait,
  │                         per-role effect lanes, RPC/ACP/PTY/CLI wake, SSH bridge, push hooks)
  └── ui/orbit-app         (Stage 4 — GPUI + libghostty-vt 1.0: All-in-One Native Agentic Workbench)
```

### 2.2 Storage Architecture (Pluggable v5 Backend + Auto-Rendered Markdown)

Replace Markdown as the **mutable machine state store** while preserving Markdown as the **zero-friction LLM/human reading surface**:

| Layer / Backend | Format & Location | Mutability & Locking | Why |
|---|---|---|---|
| **1A. JSONL Directory Backend** *(Default — GPFS/NFS safe)* | • `.orbit/tasks/<id>/state.json` — canonical task fields, CAS `revision`, `wake_mode` (`manual`/`always-on`), `max_hops`, active `decision_card`<br>• `.orbit/tasks/<id>/events.jsonl` — append-only **tree** (`id`, `parent_id`, `type`: `handoff`/`decide`/`wake`/`checkpoint`/`label`/`compaction`, `op_id`, `evidence`)<br>• `.orbit/shared/claims.json` — canonical resource locks<br>• `.orbit/inbox/<role>.jsonl` — durable wake queue<br>• `.orbit/sessions.json` — machine-local user-bound `(task, role) → harness/transport/target/resume_id` | Advisory `flock` + atomic `temp + fsync + os.replace`; writer open truncates torn tail lines | Zero regex parsing bugs, `O(1)` appends, in-place branching/rollback/lossless compaction via `id`/`parent_id`, safe on local disk **and GPFS/NFS** |
| **1B. SQLite WAL Backend** *(Opt-in local mode)* | `.orbit/orbit.sqlite` (`rusqlite` bundled; rejected on NFS/GPFS mounts) | SQLite WAL transactions; passes identical `StorageConformance` suite | Bounds memory for long-running `always-on` agents with large event trees |
| **2. Human & LLM Markdown Layer** | • **Auto-rendered (read-only):** `ORBIT.md`, `.orbit/tasks/<id>/state.md`, `.orbit/shared/README.md`<br>• **Authored prose:** `tasks/<id>/README.md`, `stages/NN_*.md`, `assets/`, `runs/` | Deterministically regenerated on every write; prose authored directly | Preserves Orbit's proven `≤110`-word router and `0`-leak Markdown reading flow (`experiments/context-footprint`) |
| **3. Disposable Local Index** *(optional)* | `~/.cache/orbit/index.sqlite` (local disk only) | 100% rebuildable cache for `orbit-tui` / `orbit-app` / `orbitd` | Instant cross-repo dashboard aggregation & search with zero binary lock-in |

**Mandatory `read_only` Viewer Contract:** `orbit-tui`, `orbit-app`, and read-only queries MUST open storage in explicit `read_only` mode—never mutating files or repairing torn JSONL tails on open (retrying cleanly on racing writer commits).

### 2.3 Two-Mode Execution (`manual` vs. `always-on`) & `/bind-role` Skill

- **`manual` (default):** Zero daemon; exact `v0.2` behavior. `/task <id> <role>` stays strictly read-only and conversation-local.
- **`always-on` (opt-in per task on trusted projects):**
  - **User-Bound Seats Only (Never Agent-Spawns-Agent):** Human explicitly binds seats via **`/bind-role <task_id> <role>`** (`skills/bind-role/SKILL.md`, `disable-model-invocation: true` → runs `orbit bind`). Agents can ONLY wake already user-bound roles on that task (`Planner → Executor → Planner`, `Executor → Reviewer → Planner`).
  - **Fail-Closed on Missing Seats:** Handing off to an unbound or offline role never spawns a new agent—it raises Human Attention (`role_unbound` / `seat_offline`).
  - **Zero Idle Token Burn:** When Planner hands off (`orbit handoff --state ready --next "executor — ..." --wake`), Planner finishes its turn immediately (0 tokens while waiting). When Executor hands back (`--state review --next "planner — ..."`), `orbitd` wakes **that exact same bound Planner session** with history intact.
  - **Safety Guardrails:** `max_hops` (default `6` per stage) + `restart_limit` + hard Human Gates (`State: blocked`, scope/acceptance change, unbound role, destructive cleanup, `git push`) + optional `confirm_wake: true` toggle.
  - **Per-Role Effect Lanes & 3-Tier Wake Transport:** State + inbox commit atomically first; `orbitd` drains `.orbit/inbox/<role>.jsonl` in isolated per-role lanes via: (1) Native RPC (`pi --mode rpc` waiting on `agent_settled`) / ACP (`agy`, `claude`), (2) Persistent `orbitd` PTY (`OSC 7501` status, `OSC 7577` resume, `draft_wait` human-typing protection), or (3) Cold CLI resume / external card fallback.

### 2.4 Two-Surface UI Boundary: `orbit-tui` vs. `orbit-app`

| Surface | Location & Goal | Displays / Owns | Explicitly Skips |
|---|---|---|---|
| **`orbit-tui`** *(Slice 1 / Stage 3.1, Ratatui `0.30`)* | Sidecar terminal cockpit (`<10 ms` `tmux` popup, pane, or `--inline`) next to agent terminals | **`1` Board & Handoffs** (rendered `state.md`, `stages/*.md`, full `events.jsonl` history, claims, bound role-seat roster, pinned 4-primitive Decision Cards) · **`2` Files & Code** (tree, fuzzy `f`/`<Ctrl-p>`, syntax-highlighted viewer, grep `F`, `e` → `$EDITOR`) · **`3` Diff** (worktree-aware side-by-side/unified, hunk nav) · **`l` Logs** (`runs/*.log` live tail) · **`h`/`D`/`S`/`p`** & wake/unbind actions | **Multi-role chat UI** (users already talk to `agy`/`pi` in their own terminal panes), code editor reimplementation, GPU requirement |
| **`orbit-app`** *(Stage 4, `GPUI` + `libghostty-vt 1.0`)* | All-in-one native desktop workbench so devs don't need separate terminals + casual VS Code | Embedded live **`libghostty-vt`** agent panes (`agy` CLI, `pi`, `claude`, `codex`, shells; splittable side-by-side + Worker Peek) + built-in File/Code/Markdown/Diff viewer & quick edit + always-live Orbit Board sidebar (multi-repo + remote SSH `orbitd`, Decision Cards, stage checklist, `events.jsonl` timeline) | Full IDE bloat (LSP autocomplete, language debuggers, plugin marketplace — keep 1-click "Open in `$EDITOR`/IDE"), custom JS-mod window-manager runtime |

---

## 3. Detailed Development-Ordered Execution Roadmap

Work is ordered into **independently shippable vertical slices** so every milestone delivers real daily value and avoids rewriting the installer or breaking existing `v4` boards prematurely.

```text
Phase 0 (Docs) ─▶ Slice 1 (Rust TUI on v4) ─▶ Slice 2 (v5 JSONL/SQLite + Decision Cards)
                      ─▶ Slice 3 (/bind-role + orbitd Always-On Wake)
                          ─▶ Slice 4 (Global Install, Trust Gate & Self-Update)
                              ─▶ Stage 4 (orbit-app: GPUI + libghostty-vt Workbench)
```

---

### Phase 0 — `v0.2.x`: Positioning & RFC Lock *(Current)*

- **Goal:** Lock architectural consensus in RFC 0002 before writing Rust code.
- **Deliverables:**
  - Finalize and approve [`docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md`](0002-orbit-v03-architecture-and-roadmap.md).
  - Refresh [`README.md`](../../README.md) & [`README.zh-CN.md`](../../README.zh-CN.md) intro with the sharpened positioning blurb and *"When to prefer Native Subagents vs. Orbit"* table.
- **Exit Criteria:** RFC approved; `tests/test_assets.py` green.

---

### Slice 1 (Stage 3.1) — Rust Workspace & Native `orbit-tui` on Existing v4 Boards

- **Why First:** Gives an immediate, `<10 ms`, fluent native replacement for the 6,447-line Neovim cockpit that you can dogfood on real `v0.2` `.orbit/` repositories on day one with **zero board migration risk**.
- **Crate Stack:** `ratatui 0.30` + `crossterm` (CSI Mode 2026 sync, OSC 52, mouse/resize) · `tokio` · `pulldown-cmark` · `syntect` · `similar` · `nucleo-matcher` · `tui-textarea` · `clap` · `serde`/`serde_json` · `fs2`.
- **Concrete Deliverables:**
  1. **Workspace scaffold:** `Cargo.toml` workspace with `crates/orbit-core`, `crates/orbit-cli` (binary `orbit`), and `crates/orbit-tui`.
  2. **v4 Compat Adapter (`crates/orbit-core/src/v4/`):**
     - Reads existing `ORBIT.md`, `.orbit/shared/README.md`, `.orbit/tasks/*/state.md`, `stages/*.md`, and `runs/*.log` strictly read-only.
     - Routes CAS mutations (`handoff`, `decide`, `set-state`, `release`) via `coord.py --expected <rev> --msg-file -` (or native CAS-identical `flock` writer) handling exit codes `0 / 2 / 3 / 4`.
     - Resolves canonical Git common root across linked worktrees (`git rev-parse --git-common-dir`).
  3. **Native TUI Cockpit (`crates/orbit-tui/src/`):**
     - **Dual display modes:** Fullscreen alt-screen (`orbit tui`), optional `tmux` popup wrapper (`orbit tui --popup`), `--inline` main-screen quick view, and `--readonly`.
     - **Left Rail:** Grouped Attention (`[BLK]`, `[REV]`) → Active (`[RUN]`, `[RDY]`) → collapsible Closed (`c`) → collapsible Claims (`C`) + responsive width breakpoints & ASCII fallback (`ORBIT_ASCII=1`).
     - **View `1` — Board & Handoffs:** Rendered `state.md` + active `stages/NN_*.md` (via `pulldown-cmark` + `syntect`) + full scrollable handoffs & decisions list.
     - **View `2` — Files & Code:** Worktree-aware file tree, instant fuzzy file open (`f` / `<Ctrl-p>` via `nucleo-matcher`), syntax-highlighted code viewer with line numbers, live grep (`F`), and `e` → suspend alt-screen & open `$EDITOR`.
     - **View `3` — Git Diff:** Side-by-side / unified toggle (`v`), inline word-diff highlights (`similar` + `syntect`), hunk navigation (`]c`/`[c`), scope toggle (`g`), and Visual/line-range **Quote → Handoff**.
     - **Split `l` — Live Logs:** Non-blocking auto-tailing bottom split for `runs/*.log` + GPFS/NFS-safe 2–3s mtime polling (`FocusGained` instant refresh).
     - **Modals & Actions:** Floating multi-line `handoff` (`h`), `decide` (`D`), `set-state` (`S`), `<Ctrl-p>` Command Palette, OSC 52 pickup copy (`p`), help (`?`), quit (`q`).
- **Verification & Exit Criteria:**
  - `cargo test` unit + Ratatui `TestBackend` snapshot tests covering layout breakpoints, Markdown/diff rendering, CAS exit `3` stale-rev recovery, `--readonly` guard, and GPFS/NFS mtime watcher.
  - Cold start `< 15 ms` verified; `ui/orbit-ui` (Neovim) kept intact for side-by-side comparison.

---

### Slice 2 (Stage 3.2) — Pluggable v5 Storage (`JSONL Tree` + `SQLite WAL`), Decision Cards & CLI Power Tools

- **Why Second:** Replaces fragile Markdown regex parsing in `coord_lib/markdown.py` with typed storage while `orbit-tui` is already live and testable, unlocking structured Decision Cards, lossless event trees, and instant multi-repo search.
- **Concrete Deliverables:**
  1. **Pluggable `Storage` Trait (`crates/orbit-core/src/storage/`):**
     - **Backend 1A — JSONL Directory (Default, GPFS/NFS-safe):** `.orbit/tasks/<id>/state.json`, tree-structured `events.jsonl` (`id`, `parent_id`, `type`, `op_id`, `evidence`), `.orbit/shared/claims.json`, `.orbit/inbox/<role>.jsonl`. Writer open truncates torn tail lines; advisory `flock` + atomic replace.
     - **Backend 1B — SQLite WAL (Opt-in local disk):** `.orbit/orbit.sqlite` via bundled `rusqlite`; rejects NFS/GPFS mounts explicitly.
     - **Mandatory `read_only` Open Mode:** Used by `orbit-tui` and read-only commands; never mutates or repairs files, cleanly retries racing commits.
     - **Shared `StorageConformance` Test Suite:** Single test suite running identically against both backends (CAS conflicts, torn-tail recovery, concurrent `read_only` reader, tree branch/rollback/compaction).
  2. **Deterministic Markdown Projector:** Every write regenerates crisp read-only `state.md`, `ORBIT.md`, and `shared/README.md` so all agent harnesses keep reading plain Markdown with zero extra token overhead.
  3. **4-Primitive HITL Decision Cards:** Typed schema (`select` + `recommended`, `confirm`, `input`, `editor`, correlation `id`, optional `timeout`) stored in `state.json` and rendered natively as interactive pinned cards in `orbit-tui`.
  4. **Lossless Migration (`orbit migrate --dry-run | --apply`):** Paused-writer + backup-gated `v4 (.orbit/state.md) → v5 (state.json + events.jsonl + rendered state.md)` migration keeping closed task bodies byte-for-byte intact.
  5. **CLI Power Tools & Local Search Cache:**
     - `orbit worktree`, `orbit exec` (structured `runs/<id>/run.json` + exit/failure taxonomy + git rev pin), `Blocked by task:` DAG, `orbit doctor`.
     - Optional disposable `~/.cache/orbit/index.sqlite` (local disk only, 100% rebuildable) powering instant multi-repo search in `orbit-tui`.
- **Verification & Exit Criteria:**
  - `StorageConformance` 100% green on both JSONL and SQLite backends.
  - `experiments/context-footprint` Tier A (`0` leaks) and Tier B (`11/11` scenarios) remain 100% green with auto-rendered `state.md`.
  - `orbit-tui` switches cleanly from v4 compat to native v5 `read_only` store (`< 2 ms` load for 100 tasks).

---

### Slice 3 (Stage 3.3) — Role Binding Skill (`/bind-role`) & `orbitd` Always-On Mutual Wake

- **Why Third:** Builds directly on Slice 2's `.orbit/inbox/<role>.jsonl`, `events.jsonl`, and 4-primitive Decision Cards to enable safe Planner ↔ Executor mutual wake-up strictly across user-bound seats.
- **Concrete Deliverables:**
  1. **Role-Binding CLI & Skill (`skills/bind-role/`):**
     - `orbit bind --task <id> --role <planner|executor|reviewer> [--replace]` and `orbit unbind --task <id> --role <role>`: auto-detects live handle (`$ORBIT_PTY_ID`, `$TMUX_PANE`, Pi session/RPC handle, harness, PID, host), persists to `.orbit/sessions.json`, updates task board via CAS, and **refuses silent seat hijacking** unless `--replace` is confirmed.
     - Explicit-only skill [`skills/bind-role/SKILL.md`](../../skills/README.md) (`disable-model-invocation: true`, plus `agents/openai.yaml` and `skills/manifest.json` entry): human runs `/bind-role auth_fix planner` in `agy` and `/bind-role auth_fix executor` in `pi`; loads only `state.md` + active `stages/NN_*.md` (keeping `/task` read-only for `manual` mode).
  2. **Two-Mode Task Configuration (`manual` vs. `always-on`):**
     - `manual` (default, zero daemon) vs. `always-on` (opt-in per task on trusted projects, configurable `max_hops` default `6`, `restart_limit`, optional `confirm_wake: true`).
     - **Strict User-Bound Enforcement:** `orbit handoff --next <role> --wake` ONLY enqueues wake for an already user-bound seat; if `<role>` is unbound or offline, **never spawns a new agent**—transitions to Human Attention (`role_unbound` / `seat_offline`).
  3. **Opt-In Per-Machine Runtime (`crates/orbitd`):**
     - Shared backend for `orbit-tui` (and future `orbit-app`), running locally or on remote SSH hosts.
     - Atomic commit first → isolated **per-role effect lanes** draining `.orbit/inbox/<role>.jsonl` so a hung role never blocks `Stop`, `Decide`, `Diff`, or another role.
     - **3-Tier Wake Transport** (declared in `orbit/adapters/harnesses.json`):
       - *Tier 1 — Native RPC / ACP:* `pi --mode rpc` (waits for `agent_settled`; supports `prompt` / `steer` / `follow_up` + 4-primitive `extension_ui_request` bridge) and ACP (`agy`, `claude`).
       - *Tier 2 — Persistent `orbitd` PTY:* Keeps interactive CLIs alive across disconnects (`orbit run --bg` / `orbit attach`), reads `OSC 7501` status (`Working`/`Blocked`/`Done`/`Idle`) & `OSC 7577` resume, enforces **`draft_wait`** while human is typing.
       - *Tier 3 — Cold CLI Resume / External Fallback:* Public resume command (`claude --resume`, `codex exec resume`, `pi --session`) or human notification card.
  4. **TUI Role Roster & Push Hooks:**
     - `orbit-tui` displays live bound role seats (`Planner: agy [bound·idle]`, `Executor: pi [bound·working]`, `Reviewer: [unbound]`), 1-key `manual` ↔ `always-on` toggle, `Confirm & Wake`, and `Unbind`.
     - Transition hooks (`.orbit/hooks/on_transition.*`, trust-gated) + templates for Bark, ntfy, Feishu, Telegram + `watch-job` / `watch-pr` + optional `@orbit-harness/pi-extension` Pi package.
- **Verification & Exit Criteria:**
  - Deterministic mock-RPC, mock-ACP, and mock-PTY E2E tests proving: (a) `Planner → Executor → Planner` mutual wake & rework without amnesia; (b) `0` idle tokens while waiting; (c) fail-closed `role_unbound` / `seat_offline` (never spawns); (d) `draft_wait` pauses wake while human types; (e) `max_hops` cutoff routes to `blocked` + Human Gate.

---

### Slice 4 (Stage 3.4) — Standardized Global Install, Project Trust Gate & Self-Update

- **Why Last in Stage 3:** Standardizes packaging and migration **once** after the single `orbit` binary, v5 layout, `/bind-role` skill, and `orbitd` paths are proven and stable—avoiding repeated installer rewrites.
- **Concrete Deliverables:**
  1. **Standard Global Install & Pinned Self-Update:**
     - Prebuilt static release binaries (Linux `x86_64`/`aarch64`, macOS `arm64`/`x86_64`) + `SHA256SUMS` + `install.sh` / `install.ps1` + Homebrew/Cargo options.
     - `orbit install --global`: installs `~/.local/bin/orbit`, global `WORKFLOW.md`/templates/`harnesses.json`, opted-in global skills (`~/.agents/skills/`, `~/.claude/skills/`, `~/.pi/agent/skills/`), and initializes `~/.config/orbit/{settings.json,repos.json,trust.json}`.
     - `orbit update`: verifies `SHA256SUMS`, updates binary + global skills **once** for all repos, and prints only new `CHANGELOG.md` entries since last seen version. `/update-orbit` becomes a thin skill delegator (`orbit update --dry-run` → approve → `orbit update --apply`).
  2. **1-Second Per-Repo Init & Declarative Scoping:**
     - `orbit init`: creates data root only (`ORBIT.md`, `.orbit/{shared/,tasks/,project-profile.md,settings.json}`, `.git/info/exclude`, and per-repo `AGENTS.md` / `.claude/rules/orbit.md` router block). **Zero duplicated files across linked `git worktree`s.**
     - Optional `.orbit/settings.json` narrows/overrides global skills (`skills: ["-dream-reflect"]`, `autoload: false`) with canonical source deduplication.
     - `orbit init --vendor`: opt-in self-contained fallback bundling `.orbit/tools/coord.py` for repos without global `orbit`.
     - Optional `orbit install --global-router` (~30-word conditional rule activating only when `ORBIT.md` exists, gated by `experiments/context-footprint` `0`-leak check).
  3. **Explicit Project-Trust Security Boundary (`~/.config/orbit/trust.json`):**
     - Passive reads (`ORBIT.md`, `state.json`, `state.md`, `stages/*.md`, `orbit tui --readonly`) work without trust.
     - Executable repo resources (`.orbit/hooks/*`, `always-on` wake automation, repo-local plugins/skills) are **blocked** until explicit `orbit trust <canonical-root>` (or `--approve` for CI).
  4. **Clean Deprecation:** Mark `ui/orbit-ui` (Neovim) deprecated and provide a one-command cleanup (`orbit-ui --uninstall` → `orbit install --global`).
- **Verification & Exit Criteria:**
  - Clean-machine E2E test: `install.sh` → `orbit install --global` → `orbit init` across 2 repos + linked worktree → untrusted-repo hook/always-on block test → `orbit trust` → `orbit update --dry-run/--apply`.

---

### Stage 4 (Post-Stage 3) — `orbit-app`: Native Desktop Agentic Workbench (`GPUI` + `libghostty-vt`)

- **Goal:** Deliver one native macOS/Linux desktop window so developers do **not** need separate terminal windows (`tmux`/Ghostty) AND casual VS Code during daily multi-agent work—built strictly on the **same `orbit-core` + `orbitd` runtime** as `orbit-tui`.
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
  - Rust `GPUI` + `libghostty-vt 1.0` desktop client connecting to local + remote SSH `orbitd` instances.
  - Embedded live native agent terminals (`agy` CLI, `pi`, `claude`, `codex`, shells) with splits, `OSC 7501` status rings, and Worker Peek.
  - Built-in File Tree, syntax-highlighted Code/Markdown Viewer & Quick Edit, Side-by-Side Git Diff, `runs/*.log`, and rich `assets/` previews (images/Mermaid)—with 1-click "Open in `$EDITOR`/IDE" and zero LSP/debugger bloat.
  - Always-live Orbit Board sidebar with pinned 4-primitive Decision Cards, bound role seats, stage checklist, and `events.jsonl` tree explorer.
  - *(Optional)* Lightweight Web PWA over `orbitd` JSON/CAS for mobile decision-card triage.

---

## 4. Development Order Tracker

| Order | Milestone | Core Output | Status |
|---|---|---|---|
| Baseline | **`v0.2.0`** | Modular `orbit/` + `skills/` + `ui/orbit-ui/` (Neovim), v4 `.orbit/`, `coord_lib/` (`2096c5d`) | **Published** |
| **0** | **`v0.2.x` Positioning** | RFC 0002 approval + README positioning refresh | **In Review** |
| **1** | **Slice 1 (Stage 3.1): `orbit-tui` on v4** | Rust workspace (`orbit-core`, `orbit-cli`, `orbit-tui` Ratatui `0.30`): Board/Handoffs, Files/Code, Diff, Logs, Modals, `$EDITOR` | **Next Up** |
| **2** | **Slice 2 (Stage 3.2): v5 Storage & Cards** | Pluggable JSONL tree + SQLite WAL + `StorageConformance` + `read_only` contract + auto-rendered `state.md` + 4-primitive Decision Cards + `migrate`/`exec`/`worktree`/`doctor` + local index | **Planned** |
| **3** | **Slice 3 (Stage 3.3): `/bind-role` & `orbitd`** | `skills/bind-role/` + `orbit bind/unbind` + `manual`/`always-on` (user-bound only, never spawn) + `orbitd` shared runtime (per-role lanes, RPC/ACP/PTY `OSC 7501`/`7577` + `draft_wait`) + push hooks | **Planned** |
| **4** | **Slice 4 (Stage 3.4): Global Install & Trust** | `install.sh` + `orbit install --global`/`update`/`init`/`trust` + declarative global/local skill overlays + `trust.json` gate + deprecate Neovim `ui/orbit-ui` | **Planned** |
| **5** | **Stage 4: `orbit-app` Desktop Workbench** | Rust `GPUI` + `libghostty-vt 1.0` all-in-one workspace over shared `orbit-core`/`orbitd` (live agent panes + Code/Diff viewer + Orbit Board + SSH hosts) | **Planned (Post-Stage 3)** |

---

## 5. Clean-Room Design Provenance

Architectural patterns in this RFC were informed by clean-room study of the following open-source projects (zero code or prose copied):
- **[`earendil-works/pi`](https://github.com/earendil-works/pi)** (MIT): JSONL RPC lifecycle (`agent_settled`, `steer`/`follow_up`) & 4-primitive UI dialog protocol, pluggable storage conformance & `read_only` viewer semantics, durable signals/sleeps & `restart_limit` breakers, `id`/`parent_id` JSONL trees, dual main/alt-screen TUI modes, declarative global/local package filtering, and the `trust.json` project-trust boundary.
- **[`herdrdev/herdr-core`](https://github.com/herdrdev/herdr-core) & [`herdrdev/herdr-app`](https://github.com/herdrdev/herdr-app)** (Apache-2.0): Headless per-machine persistent PTY runtime (`draws nothing, guesses nothing`) surviving window closes and remote SSH hops, `OSC 7501` status / `OSC 7577` resume protocols, `draft_wait` human-typing protection, `GPUI` + `libghostty-vt` desktop workspace layout with Worker Peek—and the explicit invariant to unify TUI and Desktop App onto one shared runtime rather than splitting backends.
- **[`pingdotgg/t3code`](https://github.com/pingdotgg/t3code)** (MIT): Command-commit vs. per-lane non-blocking `EffectWorker` separation, ACP (`agy`, `claude`) + native RPC (`pi`) capability discovery, and workspace-local execution ownership.
