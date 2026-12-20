# Unified installation and lifecycle

Agent-executable procedure for installing, updating and removing orbit in an
adopting repository across supported coding harnesses. There is no installer script:
deployment uses explicit local copies and human-reviewed merges. See [README.md](README.md)
for copy-paste prompts and [orbit/README.md](orbit/README.md) for the generic asset map.

## Core contract

- **Ask first on ambiguity:** if `<orbit-checkout>`, `<target-repository>` or the
  intended harness (`pi`, `antigravity`, `codex`, `claude-code`, multiple, or another
  harness) is missing or ambiguous, stop and ask. Never install into orbit itself
  unless explicitly requested.
- **Local copies only:** copy regular files; never create symlinks or follow symlink
  parents/destinations when writing. Installed copies never auto-update on `git pull`.
- **Preserve-first:** inspect existing project instructions, boards, `.orbit/`,
  `.agents/`, `.pi/`, `.claude/`, running work, reservations and evidence before changing
  anything. Unrelated harness settings, extensions, hooks, MCP configs, skills and prompts
  remain untouched; report collisions instead of removing or overriding them.
- **No side-effect execution:** never change user-global configuration (`~/.pi/`,
  `~/.gemini/`, `~/.codex/`, `~/.claude/`), edit Git-tracked `AGENTS.md`, `CLAUDE.md` or
  `.gitignore` without explicit user approval, start/stop jobs, run cleanup, migrate a
  live board silently, or commit/push during setup, update or uninstall. Reading or
  installing a skill never authorizes invoking it.
- **Response language:** reply (including confirmation questions, reports and quick-start
  guidance) in the language explicitly requested by the user's prompt—or, if unspecified,
  match the language the prompt is written in—while keeping file paths, CLI commands, and
  harness/skill identifiers verbatim.

## Harness and asset matrix

Pi, Antigravity and Codex share `AGENTS.md` + `.agents/skills/` by default; Claude Code
shares `AGENTS.md` when no `CLAUDE.md` exists (otherwise uses `.claude/rules/orbit.md`)
and uses `.claude/skills/`. All harnesses share one `ORBIT.md` + `.orbit/` root:

| Harness | Adapter | Router (`project.md`) | Zero-tracked-diff fallback | General skills | Optional `/task` | Reload & check |
|---|---|---|---|---|---|---|
| **Pi (`1.6.x`)** | [pi/README.md](orbit/adapters/pi/README.md) | `AGENTS.md` (marked merge; check `AGENTS.override.md`) | `.pi/APPEND_SYSTEM.md` (check `<agent-dir>` first) | `.agents/skills/<name>/` (needs `/trust` / `--approve`) | [prompts/task.md](orbit/adapters/pi/prompts/task.md) → `.pi/prompts/task.md` (`/task`) | `/reload`; inspect diagnostics & `/skill:<name>` |
| **Antigravity (`1.5.x`)** | [antigravity/README.md](orbit/adapters/antigravity/README.md) | `AGENTS.md` (marked merge, no frontmatter) | `.agents/rules/orbit.md` (`trigger: always_on`) | `.agents/skills/<name>/` (check CLI `~/.gemini/antigravity-cli/skills/`) | [skills/task/](orbit/adapters/antigravity/skills/task/SKILL.md) → `.agents/skills/task/` (`/task`) | `/skills reload` & `/skills` (`agy`) or **Customizations** |
| **Codex CLI** | [codex/README.md](orbit/adapters/codex/README.md) | `AGENTS.md` (marked merge; `AGENTS.override.md` shadows it) | Warn: `AGENTS.override.md` replaces `AGENTS.md`; ask first | `.agents/skills/<name>/` (include `agents/openai.yaml`) | [skills/task/](orbit/adapters/antigravity/skills/task/SKILL.md) → `.agents/skills/task/` (`$task`) | Fresh session; `/status` & `/skills` |
| **Claude Code (`v2.1.277+`)** | [claude-code/README.md](orbit/adapters/claude-code/README.md) | `AGENTS.md` (only if no `CLAUDE.md` / `CLAUDE.local.md`), else `.claude/rules/orbit.md` | `.claude/rules/orbit.md` (never `CLAUDE.local.md`) | `.claude/skills/<name>/` (ignores `.agents/`) | [skills/task/SKILL.md](orbit/adapters/antigravity/skills/task/SKILL.md) → `.claude/skills/task/SKILL.md` (`/task`) | Fresh session; `/doctor prompt-audit` |
| **Other** | [agent-specific/](orbit/adapters/README.md) | Verify official docs first | Verified untracked rule path | Verified skill dir | Optional | Per official docs |

### Marked router block in `AGENTS.md`

Wrap [orbit/system-prompts/project.md](orbit/system-prompts/project.md)
in HTML comment markers (plain Markdown, **no** YAML frontmatter) so updates and
uninstalls can locate orbit's section without disturbing project rules:

```markdown
<!-- orbit:router:start -->
<exact contents of orbit/system-prompts/project.md>
<!-- orbit:router:end -->
```

## Multi-harness coexistence

When a repository uses several harnesses (`pi`, `antigravity`, `codex`, `claude-code`):

1. **One coordination store:** share one `ORBIT.md` and `.orbit/` canonical root.
   Roles are harness-agnostic—any harness may act as Planner, Executor or Reviewer.
2. **One router load per harness:** keep the marked router block in `AGENTS.md` once when
   all active harnesses read it. Never install both `AGENTS.md` and a fallback for the
   same harness (`.pi/APPEND_SYSTEM.md`, `.agents/rules/orbit.md`, or
   `.claude/rules/orbit.md`). If `CLAUDE.md` exists, add `.claude/rules/orbit.md`
   for Claude Code without duplicating into `AGENTS.md`.
3. **Shared vs. Claude skills:** install general skills once in `.agents/skills/<name>/`
   (including `agents/openai.yaml`) for Pi + Antigravity + Codex (never duplicate into
   `.pi/skills/`); copy separately to `.claude/skills/<name>/` only when Claude Code is
   installed (since Claude Code ignores `.agents/`).
4. **Non-colliding `/task` helpers:** `.pi/prompts/task.md` (`/task` in Pi),
   `.agents/skills/task/` (`/task` in Antigravity, `$task` in Codex, `/skill:task` in Pi
   with zero startup overhead), and `.claude/skills/task/SKILL.md` (`/task` in Claude Code)
   coexist cleanly.

## Linked worktrees

Git's common `.git/info/exclude` is shared across linked worktrees and `coord.py`
automatically resolves the canonical main repo root via `--git-common-dir`, **but local
git-excluded files in the main checkout do not appear inside a newly created `task/<id>`
worktree**. When launching an agent directly inside a linked worktree:

1. **Never create a second `.orbit/shared/` or task board copy** in the worktree; run
   `<main-repo>/.orbit/tools/coord.py` (or copy `.orbit/tools/` locally—its
   auto-root still targets `<main-repo>`).
2. **Copy only the local router/skills needed for that worktree's harness** (regular local
   copies, e.g. `.agents/rules/orbit.md`, `.pi/APPEND_SYSTEM.md`,
   `.claude/rules/orbit.md`, and selected skills; already ignored by the shared
   `info/exclude` block).
3. **Optional pointer `ORBIT.md`:** if agents start in the worktree, place a tiny
   local pointer `ORBIT.md` naming the canonical `<main-repo>` root and workspace
   record path—never an independent active task index. Use `coord.py status --task <id> --format text`
   to print canonical board/stage paths directly from inside a linked worktree.
4. **Shared Git stash hazard:** linked worktrees share `refs/stash` and `.git/config`. Avoid
   `git stash` / `git stash pop` across concurrent worktrees (prefer local commits or
   `git stash create` + `git stash apply <sha>`).

## Setup procedure

### 1. Inspect

Resolve real canonical paths for `<orbit-checkout>` and `<target-repository>` (Git
top-level where available) and show both. Confirm the target harness(es) and read the
matching [adapter notes](orbit/adapters/README.md). Inspect existing
`AGENTS.override.md`, `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.agents/`, `.pi/`,
`ORBIT.md`, `.orbit/`, Git tracking/ignore status and global skill/rule paths
for collisions.

If a legacy single-board or v2 `.orbit/state/` workflow or active writer would be
affected, **stop** and propose [legacy board migration](#legacy-board-migration) first.
Never pair `/task-cleaner` or the v3 router with an unmigrated live board.

### 2. Select and explain

Using [orbit/README.md](orbit/README.md) and the selected adapter(s), list every file
to create, merge or preserve:

- Generic workflow assets: `ORBIT.md`, `.orbit/WORKFLOW.md`,
  `.orbit/project-profile.md`, `.orbit/shared/README.md`,
  `.orbit/tasks/README.md`, and `.orbit/tools/{coord.py,coord_lib/,README.md}`.
- Router destination: `AGENTS.md` by default. If `AGENTS.md` is already Git-tracked,
  **ask the user explicitly** before modifying it (since `info/exclude` cannot hide edits
  to tracked files), offering either the marked additive merge in `AGENTS.md` or the
  harness's untracked zero-tracked-diff fallback.
- Selected explicit skills (`task-cleaner`, `fork-task`, `update-orbit`,
  `learn-from-target`, `dream-reflect`) in `.agents/skills/<name>/` (or `.claude/skills/<name>/`
  for Claude Code) and, if wanted, the harness's optional `/task` helper.
- Canonical coordination root on a local POSIX filesystem across participating worktrees
  (see [coordination helper limits](orbit/tools/README.md)); never promise
  network/distributed filesystem locking guarantees.

### 3. Create or preserve

- Identical existing assets need no write. Existing boards remain byte-for-byte unchanged
  during ordinary or repeat setup.
- When creating or merging `AGENTS.md`, preserve every existing line in order and insert
  or update only the `<!-- orbit:router:start -->` ... `<!-- orbit:router:end -->`
  block (ask before reordering or removing anything). If using `.agents/rules/orbit.md`
  as an approved Antigravity fallback, prepend required `trigger: always_on` YAML frontmatter.
- Copy absent approved templates (`ORBIT.md`, `.orbit/project-profile.md` from
  [PROJECT_PROFILE.template.md](orbit/templates/PROJECT_PROFILE.template.md),
  `.orbit/shared/README.md`, `.orbit/tasks/README.md`),
  [WORKFLOW.md](orbit/WORKFLOW.md) and `.orbit/tools/`. Populate only
  verified root, doc, check, constraint and namespace pointers (confirming the repo's
  default Target B / reflection defaults in `.orbit/project-profile.md` so generic
  skills adapt to the adopting repo without editing installed `SKILL.md` copies); never
  invent owners, claims or tasks. Record setup provenance in `ORBIT.md`: source
  checkout/revision, installed harness(es), and exact installed asset paths.
- Create `.orbit/tasks/<task_id>/{state.md,README.md}` only when the user explicitly
  authorizes starting a specific task (`coord.py init-task`); use `coord.py` for
  subsequent coordination writes.
- Configure Git ignore rules for local-only coordination and harness assets:
  - **Project `.gitignore` (whole `/.orbit/` + `ORBIT.md`):** preserve existing
    lines and add missing rules inside a `# orbit:ignore:start` ...
    `# orbit:ignore:end` block: `/.orbit/` and `/ORBIT.md` (because per-task
    `runs/` and `shared/` harnesses live inside `/.orbit/`, no separate `/local_tests/`
    rule is needed unless preserving legacy outputs). Ignore the entire `/.orbit/`
    directory—do not list individual `.orbit/` subdirectories. If `.gitignore` is
    already Git-tracked, **ask the user explicitly** before modifying it—offering
    `.git/info/exclude` (still using whole `/.orbit/`) as the fallback when zero
    tracked diff is preferred.
  - **Local harness exclusions (`info/exclude`):** resolve
    `git -C <target-repository> rev-parse --path-format=absolute --git-path info/exclude`
    (resolving any relative fallback against `<target-repository>`, never against
    `<orbit-checkout>`; works in both regular checkouts and linked worktrees—verify no
    symlink on the exclude file or parent before creating). Preserve existing lines and
    append missing rules inside a `# orbit:exclude:start` ... `# orbit:exclude:end`
    block for untracked local-only harness assets: `/AGENTS.md` (only when newly created
    for local-only use), `/.agents/skills/task-cleaner/`,
    `/.agents/skills/fork-task/`, `/.agents/skills/update-orbit/`,
    `/.agents/skills/learn-from-target/`, `/.agents/skills/dream-reflect/`, `/.agents/skills/task/`, `/.pi/prompts/task.md`,
    `/.claude/skills/task-cleaner/`, `/.claude/skills/fork-task/`,
    `/.claude/skills/update-orbit/`, `/.claude/skills/learn-from-target/`,
    `/.claude/skills/dream-reflect/`, `/.claude/skills/task/`, or an approved fallback router (`/.pi/APPEND_SYSTEM.md`,
    `/.agents/rules/orbit.md`, `/.claude/rules/orbit.md`)—plus `/.orbit/` and
    `/ORBIT.md` here if the user chose the zero-tracked-diff fallback instead of
    `.gitignore`.
  - **Never blanket-ignore `.agents/`, `.pi/` or `.claude/`:** harness directories may
    hold tracked team configs. Report broader existing ignore rules or tracked
    coordination files as conflicts; never run `git rm`. Without Git, report that
    exclusion/versioning is unavailable without initializing a repository.

### 4. Verify and report

- Confirm regular files (no symlinks), valid Markdown links, canonical coordination root,
  matching lowercase-hyphen skill names/frontmatter, and absence of duplicate routers or
  duplicate skill names across `.agents/`, `.pi/` and global directories.
- Run `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> snapshot ORBIT.md`,
  `snapshot .orbit/shared/README.md`, `check --links --format text`, and
  `install-diff --source <orbit-checkout> --write-manifest --format text` to verify
  real-directory ancestry, valid claims-table formatting, schema/link consistency, and to
  write `.orbit/install-manifest.json` deterministically for future 3-way updates.
- Run `git check-ignore -v` to confirm `/.orbit/` (including `.orbit/tasks/` and
  `runs/`), `ORBIT.md`, and local harness copies are ignored while pre-existing
  tracked `.agents/`, `.claude/`, or project files remain unignored. Confirm any edit to
  tracked `.gitignore` or `AGENTS.md` matches the approved marked block only.
- Review `git status` and diffs: no unrelated edits, global settings changes, job actions,
  artifact deletions or commits. Report created, merged, preserved and skipped items,
  any unresolved conflicts, and exact reload steps (`/reload` in Pi; `/skills reload` and
  `/skills` in `agy` CLI or **Customizations** in Antigravity App/IDE). Do not claim
  interactive harness behavior that was not exercised.
- **Post-install quick-start (first-time setup only):** finish your Setup reply with a
  short, skimmable quick-start card (~15 lines, zero ongoing prompt cost, following the
  [Response language](#core-contract) rule—e.g. Simplified Chinese when prompted in
  Chinese) covering:
  - **Core concepts:** `Task` (one folder `.orbit/tasks/<id>/` co-locating `state.md`
    live board, `README.md` overview/deliverables, optional `stages/`, and `runs/`
    scratch); `Cowork` (default: `Planner` + `Executor` + optional `Reviewer`) vs `Solo`
    (opt-in single-session ownership); `Shared` (`.orbit/shared/` for `coord.py`
    exclusive claims plus reusable `scripts/` and `baselines/`).
  - **Starter actions:** inspect active work (`/task` or `python3 .orbit/tools/coord.py status --format text`);
    start a `cowork` task (*"Start task `<id>` as Planner to …"*, then `/task <id> executor`
    in a second session); start a `solo` task (*"Start solo task `<id>` to …"* or
    `/task <id> solo`); branch, clean, synthesize, reflect, or update (`/fork-task` for a
    parallel track with origin untouched; `/task-cleaner` for explicit `runs/` cleanup and
    board compaction; `/learn-from-target` to synthesize external skills/repos against your
    `.orbit/project-profile.md`; `/dream-reflect` for evidence-based reflection on task
    corrections & PR reviews; `/update-orbit` for safe future updates without
    copy-pasting the update prompt).
  - **Start fresh:** advise the user to open a **new session** for actual project work
    (clean context without setup noise, and guarantees the newly installed router/skills
    are loaded cleanly).
  - **Full reference:** point to `.orbit/WORKFLOW.md` (read on demand).
  - **Optional TUI cockpit (`orbit-ui`):** explicitly **ask the user** whether they want to
    install `orbit-ui` for the current user (requires Neovim `>= 0.10`; never modify
    `~/.local/bin/` or `~/.config/orbit/` without explicit approval). If they say yes, also
    ask their preferred default launch mode (**plain terminal** `popup = false`, default, or
    **`tmux >= 3.2` popup** `popup = true`) and optional command name (default `orbit-ui`, or
    a short alias such as `orbit` via `--name orbit`), then run `<orbit-checkout>/ui/orbit-ui/bin/orbit-ui --install`
    (with `--name <cmd>` if customized), `--sync`, `--init-config` (passing `--popup` / `--name <cmd>`
    as chosen), and `--checkhealth`. Afterward, inform the user that their global config
    lives at `~/.config/orbit/config.toml` where they can customize launch/UI/diff/keymaps
    anytime, while the out-of-the-box defaults are already tuned for new users.

## Update procedure

Installed copies change only through this explicit comparison, compatibility-audit, and merge flow:

1. **Inspect provenance, layout and task-asset compatibility:** resolve `<orbit-checkout>` and
   `<target-repository>`, read `ORBIT.md` setup provenance and inspect installed
   generic and harness paths (including `.orbit/tools/{coord.py,coord_lib/}`, legacy
   Pi `.pi/APPEND_SYSTEM.md`, `.pi/skills/`, v2 `.orbit/state/`, and superseded
   `local-tests-cleaner` skill directories). If no installation exists, stop and ask.
   Before changing any files, run a read-only compatibility audit across all existing task
   assets using the updated helper from source:
   `python3 <orbit-checkout>/orbit/tools/coord.py --root <canonical-root> check --links --format text`
   to detect legacy layout residue, missing v3 `state.md` fields/sections (`Goal`, `Mode`,
   `State`, `Stage`, `Workspace`, `Records`, `## Current state`, `## Decisions`,
   `## Handoffs`), non-bottom-latest chronological ordering, index/archive drift, or broken
   links.
2. **Compare and classify:** run `python3 <orbit-checkout>/orbit/tools/coord.py --root <canonical-root> install-diff --source <orbit-checkout> --format text`
   (or `.orbit/tools/coord.py install-diff` if already modular; uses optional
   `.orbit/install-manifest.json` base hashes when present and compares only the marked
   `AGENTS.md` router block) to classify each installed orbit asset against source—including
   detecting missing `.orbit/tools/coord_lib/` modules on upgrades from single-file `coord.py`:
   - *Identical (`unchanged`):* keep unchanged.
   - *Clean source update (`upstream_only` or missing `coord_lib/` modules):* propose update.
   - *Local modifications (`local_only` / `both_modified`), legacy Pi path migration, or `local-tests-cleaner` → `task-cleaner`
     rename:* propose an additive merge (removing superseded `.pi/` or `local-tests-cleaner`
     copies only after approval so nothing loads twice).
   - *Task-asset mismatches (from Step 1):* list every incompatible layout, active board,
     index/archive discrepancy, or broken link and propose the transfer plan below. Also
     surface any advisory `non-standard task-root items` warnings on active tasks (legacy
     durable files at task root such as `rfc.md`/`pr_draft.md` or legacy custom subfolders
     outside `{stages/, assets/, runs/}`) as an optional `assets/` tidy item.
3. **Apply, transfer incompatible task assets, and record:**
   - **No mixed-version state:** if Step 1 found incompatible task assets, **do not deploy
     new rules, tools or `/task-cleaner` onto unaligned active boards** (version mismatches
     cause evidence omission and wrong judgement). Require an explicit user-approved
     **paused-writer window** (confirm zero active claims and no running writers) and save a
     backup before transferring:
     - *Active tasks:* copy updated `.orbit/tools/` (`coord.py` + `coord_lib/`), verify
       `coord.py migrate-layout --dry-run` and run `coord.py migrate-layout --apply` for
       v2 → v3 upgrades (keep existing `local_tests/` paths in place unless
       `--move-local-tests` is explicitly approved), then apply **lossless, additive-only**
       normalization to any active `state.md` missing v3 fields/sections or using legacy
       newest-first ordering—**never** dropping or fabricating timestamps, attribution,
       decisions, handoffs, or evidence paths.
     - *Closed / archived tasks:* preserve historical prose, conclusions and evidence
       byte-for-byte (never rewrite closed-task bodies); reconcile only structural pointers
       (`ORBIT.md` Active Task Index ↔ `.orbit/tasks/README.md` Closed Task Archive)
       and report any broken links.
     - *Legacy durable outputs on active tasks (optional tidy, ask first):* if `coord.py check`
       reported non-standard task-root files or legacy subfolders on an active task (for
       example `rfc.md`, `pr_draft.md`, or `article/`), **ask the user** whether to keep
       them in place (backward-compatible) or move them into `.orbit/tasks/<id>/assets/`
       and update live path references in `state.md` (`Plan:` / `Retained artifacts`),
       `README.md`, and `stages/*.md` (leaving historical `## Handoffs` / `## Decisions`
       prose untouched). Never relocate files silently or touch closed tasks.
     - If writers cannot pause or the user declines transferring incompatible task assets,
       **abort the incompatible update** and keep existing installed assets untouched.
   - Copy updated generic/harness files (including full `.orbit/tools/coord_lib/`),
     preserve `ORBIT.md` index entries, `.orbit/project-profile.md` (if absent on
     an older install, offer to initialize it once from `PROJECT_PROFILE.template.md`),
     `.orbit/dream-log.md`, any `<!-- orbit:learned:start/end -->` block,
     boards/claims, task records and unrelated harness
     files; update `Setup provenance` with the new source revision and asset list; refresh
     `.gitignore` / `info/exclude` entries; and run
     `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> install-diff --source <orbit-checkout> --write-manifest --format text`
     to write/refresh `.orbit/install-manifest.json` (recording per-file upstream base
     SHA-256, `pre_existed` flags, and `marker_block`: `"orbit:router"` or
     `"yaml_frontmatter"`) so future updates get exact 3-way classification
     (`upstream_only` / `local_only` / `both_modified`).
4. **Mandatory post-transfer recheck and report:** after updating tools and completing any
   approved task-asset transfer, run all checks from [Step 4](#4-verify-and-report) and
   mechanically verify cross-task self-consistency under the new version:
   - `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> check --links --format text`
     — must report `Check: OK` with zero structural, schema, or link issues across all tasks
     (surface any remaining advisory warnings, such as compaction or 0 decisions, explicitly).
   - `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> status --all --format json`
     — confirm every active and closed task parses cleanly under the upgraded `coord.py` /
     `orbit-ui` schema.
   - **Linked worktree check:** inspect `git -C <target-repository> worktree list`; if any
     active linked worktrees exist, remind the user (and offer on approval) to refresh
     untracked local router/skill copies inside those worktrees as well.
   - **Optional `orbit-ui` terminal cockpit notice (install or update):**
     - *If `orbit-ui` (or the user's configured `launch.command`) is already installed on `PATH`:*
       check its symlink target against `<orbit-checkout>/ui/orbit-ui/bin/orbit-ui` and note that
       `git pull` updates the launcher and Lua modules automatically, while pinned plugins
       (`ui/orbit-ui/nvim/lazy-lock.json`) need `--sync`. Ask explicit user approval before running
       user-global commands to repair the symlink (if moved), run `<cmd> --sync` and
       `<cmd> --checkhealth`, and note any newly added optional keys in
       `~/.config/orbit/config.toml` (never overwriting user edits).
     - *If `orbit-ui` is newly available or not yet installed on `PATH`:* explicitly **ask the
       user** whether to install `orbit-ui` for the current user (never running user-global
       installs without explicit approval). If approved, ask their preferred default launch
       mode (**plain terminal** `popup = false` vs. **`tmux >= 3.2` popup** `popup = true`)
       and optional command name (default `orbit-ui`, or a short alias like `orbit` via
       `--name <cmd>`), run `<orbit-checkout>/ui/orbit-ui/bin/orbit-ui --install`, `--sync`,
       `--init-config`, and `--checkhealth`, then point them to `~/.config/orbit/config.toml`
       (noting they can customize it anytime, while the defaults already work great out of
       the box for new users). If declined or deferred, print the optional commands for later.
   Report applied, transferred/normalized, skipped and conflicting items with required reload
   commands (and advise starting a fresh session if the router or skills changed). Skip
   repeating the full first-time quick-start card; briefly note only newly added commands,
   skills or tools (for example `coord_lib/`, `coord.py check`, `/task-cleaner`, `/fork-task`,
   `/update-orbit`, `/learn-from-target`, `/dream-reflect`, `.orbit/project-profile.md`,
   `solo` mode, `migrate-layout`, and optional `orbit-ui`).

## Uninstall procedure

Removal reverses only orbit-installed assets; coordination history and evidence belong
to the project:

1. **Inventory first:** list orbit-installed files, marked `AGENTS.md` router block,
   `# orbit:ignore:start` ... `# orbit:ignore:end` rules in `.gitignore`, and
   `# orbit:exclude:start` ... `# orbit:exclude:end` rules in `info/exclude` from
   provenance and adapter locations (`.agents/skills/{task-cleaner,local-tests-cleaner,fork-task,update-orbit,learn-from-target,dream-reflect,task}`,
   `.claude/skills/{task-cleaner,local-tests-cleaner,fork-task,update-orbit,learn-from-target,dream-reflect,task}`, `.pi/prompts/task.md`,
   approved fallback router files, `.orbit/{WORKFLOW.md,tools/}`). Ask before touching
   anything without clear orbit provenance or with local edits.
2. **Remove only installed pieces:** delete approved orbit skill/prompt/helper/workflow
   copies; strip only the marked orbit block from `AGENTS.md` (deleting `AGENTS.md`
   only if it is untracked and becomes empty). In `.gitignore` / `info/exclude`, remove
   orbit-added lines for deleted assets while keeping ignore entries for still-present
   preserved untracked paths (`/.orbit/`, `/ORBIT.md`, legacy `/local_tests/`, or a
   retained local-only `/AGENTS.md`) so preserved state and `.lock` files do not surface
   as untracked noise unless the user asks to expose or delete them. Leave unrelated
   `.agents/`, `.pi/` and `.claude/` files untouched.
3. **Preserve project history by default:** keep `ORBIT.md`, `.orbit/shared/`,
   `.orbit/tasks/` (including `state.md`, `README.md`, `stages/`, and `runs/`), legacy
   `local_tests/` and all evidence unless the user separately and explicitly approves
   deleting specific coordination/scratch paths. Never stop running jobs or release active
   claims silently.
4. **Verify and report:** check `git status` and diffs, confirm preserved boards/records
   and any approved `.gitignore` state are intact, and report removed, preserved and
   leftover items plus harness reload steps.

## Optional: Terminal Cockpit (`orbit-ui`)

`orbit-ui` ([ui/orbit-ui/bin/orbit-ui](ui/orbit-ui/bin/orbit-ui)) is an optional, isolated Neovim `0.10+` terminal
cockpit (`NVIM_APPNAME=orbit`) that works across all orbit-enabled repositories without
modifying personal `~/.config/nvim` or project `.orbit/` files.

Because installing `orbit-ui` touches user-global paths (`~/.local/ui/orbit-ui/bin/orbit-ui`,
`~/.local/share/orbit/`, and optional `~/.config/orbit/config.toml`), **agents must ask
explicit user approval** before running these commands (or simply print them for the user):

```bash
# Prerequisites: Neovim >= 0.10, Python 3.10+, git (tmux >= 3.2 optional)
<orbit-checkout>/ui/orbit-ui/bin/orbit-ui --install               # symlinks ~/.local/ui/orbit-ui/bin/orbit-ui (add --name orbit for a short command)
orbit-ui --sync                                           # deterministic pinned plugin restore
orbit-ui --init-config                                    # generate ~/.config/orbit/config.toml (supports --popup, --name <cmd>)
orbit-ui --checkhealth                                    # verify nvim, python3, git, tmux
```

When an agent installs `orbit-ui` with user approval, it asks whether the user prefers plain
terminal (`popup = false`) or `tmux` popup (`popup = true`) by default and whether to keep
`orbit-ui` or install a custom command name (e.g., `--name blue`, guarded against shadowing
existing `PATH` binaries), runs `--init-config` accordingly, and informs the user that
`~/.config/orbit/config.toml` is available for future customization (while the default
settings are already ergonomic for new users).

Daily use: run `orbit-ui` (or your chosen `--name` command) inside any adopting project root
(`j/k` navigate, `Enter`/`Space` fold/unfold, `1/2/3` or `<Space>1/2/3` switch
`[Board]`/`[Files]`/`[Diff]`, `e` edit; in `[Diff]`, `Enter` opens full-width diff and closes
left panel, `Tab` re-opens left panel, `w` toggles synced line wrapping, `z` toggles
changed-hunks diff; `?` help, `q` quit). To remove the user-global symlink later, run
`<orbit-checkout>/ui/orbit-ui/bin/orbit-ui --uninstall` (pass `--name <cmd>` if customized).

## Legacy board migration

Migrating an older single-board or v2 `.orbit/state/` installation into task-centric
v3 `.orbit/tasks/<id>/` workspaces is a separate, human-approved operation—never a
silent side effect:

1. Agree a paused-writer window (confirm zero active claims and no running producer/cleaner
   touching changing paths); if work cannot pause, defer migration and keep existing
   installed assets untouched.
2. For v2 → v3 upgrades, inspect `python3 .orbit/tools/coord.py migrate-layout --dry-run`
   first, then apply `coord.py migrate-layout --apply` after approval (preserve existing
   `local_tests/` paths unless `--move-local-tests` is explicitly requested). For older
   single-board layouts, save a backup outside scratch and split shared claims and task
   state without losing attribution, constraints, timestamps or evidence paths.
3. Convert any legacy newest-first history into bottom-latest order once (never fabricate
   timestamps).
4. Merge updated prompts, `.orbit/tools/` (`coord.py` + `coord_lib/`) and `/task-cleaner`
   together, run `coord.py check --links --format text` and `coord.py status --all --format json`
   (plus `git check-ignore -v`) to verify self-consistency with zero structural/link issues,
   and reload/rebind participating sessions before resuming writers.
