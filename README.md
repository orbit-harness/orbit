# orbit

[English](README.md) | [简体中文](README.zh-CN.md) | [Quick Start](QUICKSTART.md) | [Examples](examples/README.md)

A lightweight, low-cost multi-agent and human-in-the-loop workflow add-on for coding
tasks across different coding harnesses (**Codex CLI, Antigravity, Pi, and Claude Code**).
Built around **layered rules for layered models**—letting high-reasoning Planners and
faster, lower-cost Executors collaborate across harnesses over minimal, on-demand Markdown
context—it ships as reusable prompts, explicit skills, and a zero-daemon CLI rather than
another agent runtime.

![orbit architecture overview](assets/blueberry_v1.jpeg)

## Features

- **Task-centric co-located workspaces:** Every task lives in one folder
  (`.orbit/tasks/<id>/`) containing its human overview & deliverable manifest
  (`README.md`), live board (`state.md`), optional stage plans/reviews (`stages/`), and
  run scripts/traces/logs (`runs/`)—while cross-task claims and reusable eval
  harnesses/baselines live cleanly in `.orbit/shared/`.
- **Cowork (default) & Solo modes:** Coordinate `Planner ↔ Executor (+ Reviewer)` across
  multiple sessions/harnesses, or opt into `Solo` mode when one session owns a task
  end-to-end on its own traceable board.
- **Model-tiered Cowork (quality, speed & cost balance):** Pair a high-reasoning model
  (high thinking effort) as **Planner**—co-designing plans with you, writing core/complex
  code directly, publishing unambiguous executable tasks, and independently auditing
  Executor code diffs and raw test results (never taking summaries at face value)—with
  faster, lower-cost models (or low-thinking mode) as **Executors** for bounded slices,
  test loops, and benchmarks.
- **Seamless session resume & cross-harness handoff:** Because each task persists its
  current state, `Next` action, key decisions, tested revision, and verbatim deliverable
  paths on disk, any fresh session—even on a different model or harness—can pick up
  immediately via `/task <id> <role|solo>` without re-explaining history.
- **Cross-harness, zero-daemon coordination (`coord.py`):** Share one plain-Markdown
  store across Pi, Antigravity, Codex CLI, and Claude Code with a stdlib Python CLI
  (`status`, `init-task`, `handoff`, `decide`, `compact-task`, `close-task`,
  `migrate-layout`) providing atomic updates, board-size warnings, and exclusive
  GPU/port/workspace claims with advisory `--pid`/`--ttl` stale hints.
- **Explicit lifecycle, cleanup, synthesis, reflection & update skills (`/task`, `/fork-task`, `/task-cleaner`, `/learn-from-target`, `/dream-reflect`, `/update-orbit`):** Bind
  any session to one task without loading unrelated boards, branch parallel tracks cleanly
  without touching the origin task, archive closed tasks in `.orbit/tasks/README.md`,
  clean `runs/` scratch explicitly while protecting registered `shared/` baselines,
  synthesize external skills/repos against your local `.orbit/project-profile.md`,
  reflect on task corrections & PR reviews with a provenance ledger, and update
  installations without copy-pasting prompts.
- **Optional isolated Neovim cockpit (`orbit-ui`):** Inspect multiple tasks, rendered
  `state.md` / `stages/*.md`, live `runs/*.log` tails, and side-by-side Git diffs over SSH
  in either a plain terminal or a `tmux >= 3.2` popup—completely sandboxed via
  `NVIM_APPNAME=orbit` with zero impact on your personal Neovim config or adopting repos.

## Design philosophy

- **Low contextual aggressiveness:** Keep a tiny always-on router (`≤110` words) and load
  only `ORBIT.md`, `tasks/<id>/state.md`, and the active stage on entry—reading
  specific `runs/`, prior stages, `history.md`, or `shared/` files on demand when needed,
  never bulk-loading every board, stage, or raw log into every request.
- **Human-in-the-loop at real gates:** Ask on ambiguity, scope/risk changes, ownership
  conflicts, destructive retirement, acceptance, and publication—not before routine steps.
- **Task isolation, shared coordination:** Roles belong to tasks (not global singleton
  positions) and stay harness-agnostic; across tasks, share only atomic claims, reusable
  `shared/{scripts,baselines}/`, and project pointers.
- **Readable evidence & terminal-to-board parity:** Bottom-latest logs, progressive
  stage updates in `tasks/<id>/README.md`, and verbatim deliverable/trace paths recorded
  in `stages/` and `README.md` (never hidden only inside scratch `runs/` or chat output).

Workflow evolution stays explicit: observed friction → proposed change → human approval →
explicit merge → validation. Do not infer permanent rules silently.

## Low-cost context footprint & selective isolation

Heavy multi-agent frameworks often inject thousands of words of role manuals, historical
logs, and sibling task state into every turn—inflating token spend, degrading KV/prompt-cache
hit rates, and causing cross-task context rot. `orbit` enforces **minimal entry loading +
targeted on-demand reads** and verifies payload assembly mechanically in
[experiments/context-footprint](experiments/context-footprint/README.md):

| Benchmark / Check | Verified Result | Why It Keeps Cost Low & Context Clean |
|---|---|---|
| **Always-on router (`AGENTS.md`)** | **`110` words** (static cap `≤110` words; **`+122`–`+150` words** system-prompt delta in captured Pi `1.6.x` requests) | Near-zero per-turn prompt overhead; preserves prompt-cache prefixes |
| **`general_no_task` (Tier A)** | **PASS (`0` leaks)** | General coding questions load **zero** task boards, workflow manuals, or `runs/` logs |
| **`task_isolation_alpha` (Tier A)** | **PASS (`0` leaks)** | Selecting Task A loads `tasks/A/state.md` + active stage; sibling Task B, inactive stages, and `runs/` logs stay completely out |
| **`evidence_scoping` & `shared_and_record` (Tier A)** | **PASS (surgical on-demand read)** | Debugging a specific `runs/` log or checking `shared/README.md` pulls in **only** that target file—never blind spots, never bulk directory dumps |
| **Behavioral guardrails (Tier B `pi-mock` + graders)** | **PASS (`6/6` scenarios)** | Verifies ask-first on ambiguous tasks, atomic `coord.py` writes, refusal of casual cleanup traps, and non-weakened acceptance checks |

## Layout in an adopting project

```text
AGENTS.md                            # Shared router entry point (marked additive merge)
.agents/skills/<name>/SKILL.md       # Shared explicit skills (Pi + Antigravity + Codex)
ORBIT.md                         # Small project entry point & Active Task Index
.orbit/
  WORKFLOW.md                        # On-demand workflow/user guide
  project-profile.md                 # Local repo profile customizing generic skills (preserved on update)
  dream-log.md                       # Optional Reflection Provenance Ledger created by /dream-reflect
  shared/
    README.md                        # Canonical claims, shared harnesses/baselines & protections
    scripts/<tool_name>/             # Optional cross-task local eval/grading/profiling scripts
    baselines/<baseline_name>/       # Optional cross-task golden scores / reference datasets
  tasks/
    README.md                        # Human guide to task files + Closed Task Archive
    <task_id>/
      README.md                      # Human landing page: progressive summary & Key Deliverables
      state.md                       # Live coord.py board: status, Next, decisions, handoffs
      history.md                     # Created on demand by compact-task (>15 handoffs)
      stages/NN_short_description.md # Optional stage plan, findings, review & deliverables
      assets/                        # Optional durable task outputs (drafts, reports, figures; on demand)
      runs/<run_id>/                 # Per-run scripts, raw logs, traces & scratch outputs
  tools/{coord.py,coord_lib/,README.md} # Local standard-library coordination & migration helper
  .locks/                            # Hidden persistent helper flock files
```

Adoption claims no existing project directory; everything generated by `orbit` lives
inside `ORBIT.md` and `.orbit/`. Preserve existing evidence paths instead of
moving them for aesthetics. Across worktrees, share one canonical coordination root.

## Supported harnesses

Pi, Antigravity and Codex share `AGENTS.md` and `.agents/skills/`; Claude Code shares
`AGENTS.md` when no `CLAUDE.md` exists (otherwise uses `.claude/rules/orbit.md`) and
uses `.claude/skills/`. Full rules and lifecycle steps live in [INSTALL.md](INSTALL.md)
and [harness notes](orbit/adapters/README.md):

| Harness | Router entry point | Skills | Optional `/task` | Adapter |
|---|---|---|---|---|
| **Pi (`1.6.x`)** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` | `.pi/prompts/task.md` (`/task`) | [pi/README.md](orbit/adapters/pi/README.md) |
| **Antigravity (`1.5.x`)** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` | `.agents/skills/task/` (`/task`) | [antigravity/README.md](orbit/adapters/antigravity/README.md) |
| **Codex CLI** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` (`openai.yaml`) | `.agents/skills/task/` (`$task`) | [codex/README.md](orbit/adapters/codex/README.md) |
| **Claude Code (`v2.1.277+`)** | `AGENTS.md` or `.claude/rules/orbit.md` | `.claude/skills/<name>/` | `.claude/skills/task/SKILL.md` (`/task`) | [claude-code/README.md](orbit/adapters/claude-code/README.md) |
| **Other harnesses** | Verify official docs first | Verify explicit discovery | Optional | [agent-specific/README.md](orbit/adapters/README.md) |

## User guide

New to `orbit`? Follow the **[5-minute Quick Start](QUICKSTART.md)**, read the
[workflow guide](orbit/WORKFLOW.md), or browse the
[populated multi-task examples](examples/README.md) (sample `ORBIT.md`, `shared/README.md`
claims, multi-agent `state.md` handoff log, and closed task `README.md`). Typical requests:

| Intent | Request / behavior |
|---|---|
| Start/join (cowork, default) | “Work on task `startup_latency` as Executor.” Confirm ambiguity/ownership. |
| Solo task (single session) | “Start solo task `fix_build` to …” or `/task fix_build solo` — one session end-to-end, still tracked on `state.md` and `coord.py` claims. |
| Fork task | Use `/fork-task` or `coord.py fork-task` to branch context for a parallel planner or detour while keeping the origin task clean. |
| Unclear task | Agent offers relevant existing tasks, a proposed new task, or discussion-only. |
| Parallel work | Stay in current checkout by default; use a linked worktree when parallel edits collide; shared claims use one root. |
| Resume | Retain a clear session binding; refresh `state.md` or ask if uncertain. |
| Plan | Planner supplies steps, checks, scope, evidence and stop conditions without hidden context. |
| Execute/review | Update changed state, record verbatim deliverable paths in `stages/` & `README.md`; never silently change acceptance. |
| Finish | Reconcile `tasks/<id>/README.md`, release claims, and run `coord.py close-task` (archives in `tasks/README.md`). |
| Clean | Explicit `/task-cleaner` for `tasks/<id>/runs/` and board compaction; project-wide only on a separate explicit request. |
| Learn / adapt | Explicit `/learn-from-target <targetA> [targetB]` (proposal-first, necessity-gated synthesis tailored to `.orbit/project-profile.md`). |
| Reflect / evolve | Explicit `/dream-reflect [tasks\|--pr <num>]` (evidence-based reflection over task `[correction]`s & optional PR reviews with `.orbit/dream-log.md` provenance ledger and human approval gate). |
| Update | Explicit `/update-orbit [source]` (thin delegator reading upstream `INSTALL.md` + `coord.py`), or the copy-paste fallback prompt below for older installs. |
| Publish | Preserve local history, prepare coherent reviewed commits, validate, then ask before push. |

Planner assumes Executor may be a faster/weaker model with narrower comprehension and
coding ability, so Planner owns scope, design, core/complex implementation, and acceptance
verdicts—treating Executor conclusions with reservation and independently verifying code
diffs, test assertions, and raw outputs before accepting. Executor handles delegated
bounded slices, test/benchmark runs, raw evidence and its jobs; Reviewer is optional
(especially useful when Planner wrote core code). Roles are harness-agnostic—any agent or
human may fill any role, and one session may fill several. Several Executors need distinct
work items. At meaningful request boundaries reconcile state and next action; do not write
no-op logs or rewrite the plan just because a message ended.

The [coordination helper guide](orbit/tools/README.md) covers revision-checked
updates, claims, layout migration, contention and recovery. It is cooperative, local-POSIX
coordination, not a security boundary or a replacement for live availability checks.

## Terminal Cockpit (`orbit-ui`)

For developers juggling several agents over SSH, `orbit` includes an optional,
zero-pollution Neovim `0.10+` terminal cockpit ([ui/orbit-ui/bin/orbit-ui](ui/orbit-ui/bin/orbit-ui),
[RFC 0001](docs/rfcs/0001-modular-coord-and-panel.md)). It runs under `NVIM_APPNAME=orbit`
(never touching `~/.config/nvim` or your project's `.orbit/`), works in both plain
terminals and `tmux >= 3.2` popups, and routes every board mutation through `coord.py`
with `flock` + CAS revision checks.

### Quick setup

```bash
# Prerequisites: Neovim >= 0.10, Python 3.10+, git (tmux >= 3.2 optional)
/path/to/orbit/ui/orbit-ui/bin/orbit-ui --install   # symlinks ~/.local/ui/orbit-ui/bin/orbit-ui

# One-time deterministic plugin install (render-markdown, diffview, mini.pick, treesitter)
orbit-ui --sync

# Optional: generate ~/.config/orbit/config.toml to customize defaults (popup, icons, diff, keymaps)
orbit-ui --init-config

# Verify environment (nvim, python3, git, tmux popup target & OSC 52)
orbit-ui --checkhealth
```

*(Zero-config by default; works offline via `orbit-ui --no-plugins`, or ASCII-only via `orbit-ui --ascii`.)*

### Launching

```bash
orbit-ui                          # Open cockpit for the current project (works from any repo path)
orbit-ui --root /path/to/repo     # Target another orbit-enabled repository
orbit-ui --task startup_latency   # Jump straight to a specific task
orbit-ui --popup                  # Open in a tmux >= 3.2 popup on the current client (falls back outside tmux)
orbit-ui --readonly               # Read-only inspection (no coord.py mutations or file edits)
```

Optional `~/.tmux.conf` one-key popup binding (calls `display-popup` directly so it always targets your current `tmux` client):

```tmux
bind-key B display-popup -E -w 92% -h 90% -d "#{pane_current_path}" "~/.local/ui/orbit-ui/bin/orbit-ui"
```

### Viewer-First keymaps

`orbit-ui` opens in **Viewer-First (`[VIEW]`)** mode with minimal daily defaults (`j/k`,
`Enter`/`Space`, `1/2/3`, `e`, `q`, `?` for full cheatsheet). Advanced defaults and
keymaps can be customized in `~/.config/orbit/config.toml`:

| Key | Action |
|---|---|
| `1` / `2` / `3` (or `<Space>1/2/3`) | Switch between **`[Board]`** (tasks), **`[Files]`** (project file tree), and **`[Diff]`** (Git diff) from any pane |
| `<Ctrl-p>` | Unified fuzzy Command Palette (tasks, files, and `coord.py` actions) |
| `<CR>` / `<Space>` (in left rail) | Fold/unfold task dirs, `stages/`, project folders, or Diffview folders; open files on right |
| `f` / `F` (in left rail) | Fuzzy file finder (`mini.pick`) / Live grep inside the active task workspace |
| `e` / `<Ctrl-s>` / `<Esc>` | Enter `[EDIT]` mode on editable files (`stages/`, code); save & return to `[VIEW]`; back to rail |
| `l` / `d` / `g` / `H` | Toggle bottom `runs/*.log` auto-tail split; open smart `[Diff]` (`g` scope, `H` history) |
| `z` / `w` / `]c` / `[c` / `v` (Diffview) | Toggle changed-hunks vs full file; toggle synced line wrap; jump next/prev hunk; toggle single-pane/side-by-side |
| `h` / `D` / `S` / `p` | Floating Markdown `handoff`, `decide`, `set-state`, or copy pickup prompt (OSC 52) |
| `c` / `C` / `?` / `q` | Toggle `Closed` tasks, `CLAIMS`, keymap help, or quit cockpit |

### Daily use case: auditing a multi-agent run over SSH

1. Run `orbit-ui` (or press `prefix + B` in `tmux`) in your project root.
2. Check **Needs you** in the left rail—tasks in `blocked` or `review` float to the top;
   click a task or expand `stages/` to read the rendered `state.md` and active stage plan.
3. Press `l` to tail the latest `runs/<id>/*.log` in a bottom split while keeping the plan
   visible above.
4. Press `3` (or `d`) to open **`[Diff]`** (`diffview.nvim` side-by-side diff, auto-scoped
   to working-tree changes, unpushed commits, or branch diff). Press `<CR>` on a file to
   scroll the code with `<Ctrl-u>`/`<Ctrl-d>`, `z` to toggle changed-hunks vs full file, and
   `v` to toggle single/side-by-side panes.
5. Press `h` to submit a CAS-safe `handoff` (or `p` to copy the pickup prompt via OSC 52
   and paste it directly into your Executor's pane), then press `q` to return to your shell.

## Give this prompt to your agent

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Setup procedure.
Set up orbit in the current project for the current agent harness (or specify pi / antigravity / codex / claude-code).
If the source, current project root, or target harness is missing or ambiguous, ask first; never guess or proceed.
Preserve existing instructions, boards, running work, reservations and evidence,
including unrelated harness resources in AGENTS.md, CLAUDE.md, .agents/, .pi/ and .claude/.
Ask before editing a Git-tracked AGENTS.md, CLAUDE.md or .gitignore, resolving conflicts, creating tasks or migrating.
Use local copies (including full .orbit/tools/{coord.py,coord_lib/}), not symlinks. Do not change global settings (or install ~/.local/ui/orbit-ui/bin/orbit-ui without my approval), run workloads/cleanup, or commit/push.
Validate (including coord.py snapshot, coord.py check --links --format text, coord.py install-diff --source <orbit-checkout> --write-manifest, and git check-ignore -v), report created/preserved/skipped items, explain reload requirements, and include a short quick-start guide.
Also ask whether I want to install the optional orbit-ui terminal cockpit for my current user; if I agree, ask my preferred default launch mode (plain terminal vs. tmux popup) and optional command name (default orbit-ui, or e.g. orbit via --name), run --install, --sync, --init-config and --checkhealth, and point out ~/.config/orbit/config.toml (noting defaults work great out of the box for new users).
```

## Update an installation

Installed copies change only through the explicit [update procedure](INSTALL.md#update-procedure);
`git pull` never updates them. If `/update-orbit` is already installed in your
project, simply invoke `/update-orbit` (Pi: `/skill:update-orbit`, Codex:
`$update-orbit`); for older installations without the skill, paste this prompt:

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Update procedure for
the current project and its installed harness(es).
If the source, project root, or harness is missing or ambiguous, or no installation exists, ask first.
First audit both installed orbit assets (coord.py install-diff, including .orbit/tools/coord_lib/) and all existing task assets (run the latest coord.py check --links --format text read-only).
Compare each installed asset with the source; propose an additive merge that preserves
local modifications, unrelated instructions and other harness resources (including
clean migration from legacy .pi/APPEND_SYSTEM.md, .pi/skills/, or local-tests-cleaner copies after approval).
If any existing task layout, active state.md schema/chronological order, or index/archive entry mismatches the latest version, do NOT leave a mixed-version installation: require my approval for a paused-writer window + backup, then transfer incompatible active task assets losslessly (coord.py migrate-layout + additive v3 field/section/bottom-latest normalization without dropping or fabricating timestamps, attribution, or evidence paths; keep closed/archived task prose byte-for-byte intact and reconcile index/archive pointers only). If coord.py check reports legacy non-standard task-root files or custom subfolders on active tasks, ask whether I want to keep them in place or relocate them into tasks/<id>/assets/ with synchronized link updates. If writers cannot pause or transfer is declined, abort and keep the old version untouched.
After applying updates and any approved transfer, run coord.py install-diff --source <orbit-checkout> --write-manifest to refresh .orbit/install-manifest.json, and you MUST run coord.py check --links --format text (must pass Check: OK with zero structural/schema/link issues) and coord.py status --all --format json to verify self-consistency. Check git worktree list and note if any active linked worktrees also need local router/skill refreshes. Do not run workloads, cleanup, global orbit-ui installs without approval, or commit/push.
Report applied, transferred, skipped and conflicting changes with required reload steps. For orbit-ui: if already installed, check its symlink target and ask whether to run --sync / --checkhealth (and note any new optional keys in ~/.config/orbit/config.toml without overwriting my edits); if not yet installed, ask whether I want to install it for my current user (and if approved, ask plain terminal vs. tmux popup default and optional --name command, run --install / --sync / --init-config / --checkhealth, and point out ~/.config/orbit/config.toml while noting the defaults are already great for new users).
```

## Uninstall

Removal follows the [uninstall procedure](INSTALL.md#uninstall-procedure) and reverses
only installed assets; coordination data and evidence are project history.

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Uninstall procedure to remove the
orbit installation from the current project for the requested harness(es).
If the source, project root, or harness is missing or ambiguous, ask first; inventory installed pieces before deleting.
Remove only installed orbit router blocks, skills, prompts, helper and workflow;
revert only orbit-added ignore rules for deleted assets (keeping preserved state excluded). Restore anything ambiguous by asking.
Preserve ORBIT.md, .orbit/ records, state and runs, legacy local_tests and evidence by
default; deleting them requires explicit approval. Never stop jobs or delete evidence.
Validate and report removed, preserved and leftover items.
```

## Agent setup summary

Full step-by-step instructions, multi-harness coexistence rules, selective `info/exclude`
patterns and migration gates are in [INSTALL.md](INSTALL.md):

1. **Inspect:** verify the orbit source, current project root and target harness
   adapter ([pi](orbit/adapters/pi/README.md),
   [antigravity](orbit/adapters/antigravity/README.md),
   [codex](orbit/adapters/codex/README.md),
   [claude-code](orbit/adapters/claude-code/README.md)); stop if an
   unmigrated board or active writer would be affected.
2. **Select and explain:** map generic assets ([orbit/README.md](orbit/README.md)),
   shared `AGENTS.md` + `.agents/skills/` (or `.claude/` for Claude Code), optional
   `/task` helper and one local POSIX coordination root across worktrees.
3. **Create or preserve:** copy regular files, merge `AGENTS.md` inside
   `<!-- orbit:router:start -->` / `<!-- orbit:router:end -->` markers (asking
   first if `AGENTS.md` is Git-tracked), record setup provenance in `ORBIT.md`, add
   `/.orbit/` and `/ORBIT.md` to a marked `.gitignore` block (without listing
   `.orbit/` subdirs; ask first if `.gitignore` is tracked, with `info/exclude` as
   fallback), and selectively exclude local harness copies in `info/exclude` without
   blanket-ignoring `.agents/`, `.pi/` or `.claude/`.
4. **Verify and report:** verify links, skill frontmatter, `coord.py snapshot`,
   `coord.py check --links --format text`, duplicate discovery, and `git check-ignore -v`
   (confirming `/.orbit/` and local harness copies are ignored while tracked
   harness/project files stay unignored), then report changes and harness reload commands.

For publication, local-only task records must be absent from the entire published
history when not approved—not merely removed in its last commit (see
[WORKFLOW.md](orbit/WORKFLOW.md)). The optional `package.json` exports only
general skills for Pi; it neither initializes `.orbit/` nor authorizes upgrading a
legacy live installation.

## Validation and compatibility

Run isolated checks from this checkout:

```bash
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v
```

See the [test guide and context-footprint matrix](tests/README.md). Static prompt-size
checks and filesystem concurrency tests are not proof of an LLM's task selection. Pi
(`1.6.x`), Antigravity (`1.5.x`), Codex CLI and Claude Code (`v2.1.277+`) loading rules
are documented; Pi Tier A request assembly (`122 words` delta) and `pi-mock` Tier B
graders are verified offline, while live multi-model Tier B runs (`run_tier_b.py
--confirm-spend`) remain explicit opt-in validation.
