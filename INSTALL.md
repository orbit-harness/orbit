# Unified installation and lifecycle

Agent-executable procedure for installing, updating, migrating, and removing **Orbit**
(`orbit/` core, opt-in `skills/`, and optional `ui/orbit-ui/`) across supported coding
harnesses. There is no blind installer script: deployment uses explicit local copies and
human-reviewed merges.

- **Module maps:** [orbit/README.md](orbit/README.md) (`core-only` guide: [orbit/INSTALL.md](orbit/INSTALL.md)) · [skills/README.md](skills/README.md) · [ui/orbit-ui/README.md](ui/orbit-ui/README.md) · [orbit/PROTOCOL.md](orbit/PROTOCOL.md) · [SECURITY.md](SECURITY.md) · [CHANGELOG.md](CHANGELOG.md)

## One-command Rust CLI & guided global install (v0.3.3)

For the single-binary Rust `orbit` CLI (bundling native 4-tab `orbit tui`, embedded skills/templates, ACP v1 diagnostics, and optional `orbitd`):

```bash
# 1. Install the binary (all channels verify SHA256SUMS before writing):
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.3
# Windows PowerShell: irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
# Or: brew install orbit-harness/tap/orbit  |  cargo binstall orbit-cli

# 2. Run the bilingual EN/ZH interactive guided installer:
orbit install --global
# Non-interactive examples:
orbit install --global --yes --profile full --lang en
orbit install --global --yes --profile core --lang zh --harnesses antigravity,pi

# 3. Initialize any repository in ~1 second (canonical worktree & non-Git aware):
orbit init                          # add --vendor to also drop standalone .orbit/tools/coord.py

# 4. Optional: verify ACP v1 adapters & start the background wake daemon:
orbit acp use antigravity pi --format text
orbit acp doctor --format text
orbit trust add --root .            # explicit opt-in for always-on wake & hooks
orbit daemon start --background --root .

# 5. Update safely with SHA256SUMS + CHANGELOG.md delta:
orbit update --dry-run && orbit update --apply
```

See the full [Install & Setup Guide](docs/getting-started/install.md), [Configuration Files](docs/reference/configuration.md), and [ACP Always-On Guide](docs/guides/acp-always-on.md).

> **Trust boundary (`~/.config/orbit/trust.json`):** `orbit init` never auto-trusts a repo. Passive reads and `manual` handoffs work immediately; `always-on` wake and `.orbit/hooks/*` require explicit `orbit trust add` (an **input-loading consent gate, not an OS kernel sandbox**; inspect offline with `orbit guide trust`).

The agent-executable file-copy procedures below remain fully supported for vendored/Python-only or custom manual installs.

## Core contract

- **Ask first on ambiguity:** if `<orbit-checkout>`, `<target-repository>`, install profile,
  or target harness (`pi`, `antigravity`, `codex`, `claude-code`, multiple, or another
  harness) is missing or ambiguous, stop and ask. Never install into Orbit itself unless
  explicitly requested.
- **Local copies only:** copy regular files; never create symlinks or follow symlink
  parents/destinations when writing. Installed copies never auto-update on `git pull`.
- **Preserve-first:** inspect existing project instructions, boards, `.orbit/` (or legacy
  `.coworkers/`), `.agents/`, `.pi/`, `.claude/`, running work, reservations and evidence
  before changing anything. Unrelated harness settings, extensions, hooks, MCP configs,
  skills and prompts remain untouched; report collisions instead of removing or overriding.
- **No side-effect execution:** never change user-global configuration (`~/.pi/`,
  `~/.gemini/`, `~/.codex/`, `~/.claude/`, `~/.local/bin/`, `~/.config/orbit/`), edit
  Git-tracked `AGENTS.md`, `CLAUDE.md` or `.gitignore` without explicit user approval,
  start/stop jobs, run cleanup, migrate a live board silently, or commit/push during setup,
  update or uninstall. Reading or installing a skill never authorizes invoking it.
- **Response language:** reply (including confirmation questions, reports and quick-start
  guidance) in the language explicitly requested by the user's prompt—or, if unspecified,
  match the language the prompt is written in—while keeping file paths, CLI commands, and
  harness/skill identifiers verbatim.

## Install profiles (modular selection)

When guiding a user interactively (via `orbit install --global` TTY wizard or an agent's question picker), use structured **single-choice** and **multi-choice** prompts rather than open-ended prose:
1. **Language *(single-choice)*:** `English` / `中文 (Chinese)` — conduct all subsequent setup prompts in the chosen language while keeping file paths, CLI commands, and protocol keys verbatim.
2. **Profile *(single-choice)*:** `Full` *(recommended — CLI + native `orbit tui` + all skills)*, `Core`, `Minimal`, or `Custom` *(if `Custom`, follow with a **multi-choice** skill picker showing a concise description for every skill)*.
3. **Target harnesses *(multi-choice)*:** pre-check detected harnesses (`antigravity`, `pi`, `codex`, `claude-code`), and persist chosen harnesses as default ACP config.
4. **UI / TUI *(single-choice)*:** `Native orbit tui` *(recommended)*, `Native orbit tui + tmux popup shortcut`, or `CLI only` (with conditional global router enabled by default).

Confirm which modular profile the user wants before copying files:

| Profile | Modules installed | Best for |
|---|---|---|
| **`core-only`** | `orbit/` + harness adapter (+ optional `/task`) | Lightest shared-board setup ([orbit/INSTALL.md](orbit/INSTALL.md)) |
| **`core + selected skills`** *(recommended)* | `orbit/` + chosen skills from [skills/manifest.json](skills/manifest.json) | Full workflow with only the skills you actually use |
| **`standalone skills`** | Selected standalone skills (e.g. `skills/learn-from-target/`) | Adopting individual skills without `.orbit/` |
| **`+ ui/orbit-ui`** *(optional, user-global)* | `ui/orbit-ui/bin/orbit-ui --install` (asks approval first) | Visual multi-task triage & diff audit over SSH |

## Harness and asset matrix

Machine-readable source: [orbit/adapters/harnesses.json](orbit/adapters/harnesses.json).
Pi, Antigravity and Codex share `AGENTS.md` + `.agents/skills/`; Claude Code shares
`AGENTS.md` when no `CLAUDE.md` exists (otherwise uses `.claude/rules/orbit.md`) and uses
`.claude/skills/`. All harnesses share one `ORBIT.md` + `.orbit/` root:

| Harness | Adapter | Router (`project.md`) | Zero-tracked-diff fallback | Opt-in skills (`skills/`) | Optional `/task` | Reload & check |
|---|---|---|---|---|---|---|
| **Pi (`1.6.x`)** | [pi/README.md](orbit/adapters/pi/README.md) | `AGENTS.md` (marked merge; check `AGENTS.override.md`) | `.pi/APPEND_SYSTEM.md` (check `<agent-dir>` first) | `.agents/skills/<name>/` (needs `/trust` / `--approve`) | [prompts/task.md](orbit/adapters/pi/prompts/task.md) → `.pi/prompts/task.md` (`/task`) | `/reload`; inspect diagnostics & `/skill:<name>` |
| **Antigravity (`1.5.x`)** | [antigravity/README.md](orbit/adapters/antigravity/README.md) | `AGENTS.md` (marked merge, no frontmatter) | `.agents/rules/orbit.md` (`trigger: always_on`) | `.agents/skills/<name>/` (check CLI `~/.gemini/antigravity-cli/skills/`) | [skills/task/](orbit/adapters/antigravity/skills/task/SKILL.md) → `.agents/skills/task/` (`/task`) | `/skills reload` & `/skills` (`agy`) or **Customizations** |
| **Codex CLI** | [codex/README.md](orbit/adapters/codex/README.md) | `AGENTS.md` (marked merge; `AGENTS.override.md` shadows it) | Warn: `AGENTS.override.md` replaces `AGENTS.md`; ask first | `.agents/skills/<name>/` (include `agents/openai.yaml`) | [skills/task/](orbit/adapters/antigravity/skills/task/SKILL.md) → `.agents/skills/task/` (`$task`) | Fresh session; `/status` & `/skills` |
| **Claude Code (`v2.1.277+`)** | [claude-code/README.md](orbit/adapters/claude-code/README.md) | `AGENTS.md` (only if no `CLAUDE.md` / `CLAUDE.local.md`), else `.claude/rules/orbit.md` | `.claude/rules/orbit.md` (never `CLAUDE.local.md`) | `.claude/skills/<name>/` (ignores `.agents/`) | [skills/task/SKILL.md](orbit/adapters/antigravity/skills/task/SKILL.md) → `.claude/skills/task/SKILL.md` (`/task`) | Fresh session; `/doctor prompt-audit` |
| **Other** | [adapters/](orbit/adapters/README.md) | Verify official docs first | Verified untracked rule path | Verified skill dir | Optional | Per official docs |

### Marked router block in `AGENTS.md`

Wrap [orbit/system-prompts/project.md](orbit/system-prompts/project.md) in HTML comment
markers (plain Markdown, **no** YAML frontmatter) so updates and uninstalls can locate
Orbit's section cleanly:

```markdown
<!-- orbit:router:start -->
<exact contents of orbit/system-prompts/project.md>
<!-- orbit:router:end -->
```

## Multi-harness coexistence

1. **One coordination store:** share one `ORBIT.md` and `.orbit/` canonical root; roles are
   harness-agnostic.
2. **One router load per harness:** keep the marked router block in `AGENTS.md` once when
   all active harnesses read it. Never install both `AGENTS.md` and a fallback for the same
   harness (`.pi/APPEND_SYSTEM.md`, `.agents/rules/orbit.md`, or `.claude/rules/orbit.md`).
   If `CLAUDE.md` exists, add `.claude/rules/orbit.md` for Claude Code without duplicating
   into `AGENTS.md`.
3. **Shared vs. Claude skills:** install opted-in skills once in `.agents/skills/<name>/`
   (including `agents/openai.yaml`) for Pi + Antigravity + Codex (never duplicate into
   `.pi/skills/`); copy separately to `.claude/skills/<name>/` only when Claude Code is
   installed.
4. **Non-colliding `/task` helpers:** `.pi/prompts/task.md`, `.agents/skills/task/`, and
   `.claude/skills/task/SKILL.md` coexist cleanly.

## Linked worktrees

Git's common `.git/info/exclude` is shared across linked worktrees and `coord.py` resolves
the canonical main repo root via `--git-common-dir`, **but git-excluded files in the main
checkout do not appear inside a newly created worktree**:

1. **Never create a second `.orbit/shared/` or task board copy** in the worktree; run
   `<main-repo>/.orbit/tools/coord.py` (or copy `.orbit/tools/` locally—its auto-root
   targets `<main-repo>`).
2. **Copy only the local router/skills needed** for that worktree's harness (already
   ignored by shared `info/exclude`).
3. **Optional pointer `ORBIT.md`:** if agents start in the worktree, place a tiny local
   pointer `ORBIT.md` naming `<main-repo>`; use `coord.py status --task <id> --format text`
   to print canonical board/stage paths.
4. **Shared Git stash hazard:** linked worktrees share `refs/stash` and `.git/config`;
   prefer local commits or `git stash create` + `git stash apply <sha>`.

## Setup procedure

### 1. Inspect

Resolve canonical paths for `<orbit-checkout>` and `<target-repository>` (Git top-level
where available) and show both. Confirm the target harness(es) and install profile, and
read the matching [adapter notes](orbit/adapters/README.md). Inspect existing
`AGENTS.override.md`, `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.agents/`, `.pi/`,
`.claude/`, `ORBIT.md`, `.orbit/`, legacy `COWORKERS.md` / `.coworkers/`, Git tracking
status, and global skill/rule paths for collisions.

If a legacy Blueberry v2 (`.coworkers/state/`) or v3 (`COWORKERS.md` + `.coworkers/`)
layout or active writer would be affected, **stop** and propose
[legacy board migration](#legacy-board-migration) first. Never pair `/task-cleaner` or the
v4 router with an unmigrated live board.

### 2. Select and explain

Using [orbit/README.md](orbit/README.md), [skills/manifest.json](skills/manifest.json),
and the selected adapter(s), list every file to create, merge or preserve:

- **Core assets (`orbit/`):** `ORBIT.md`, `.orbit/WORKFLOW.md`, optional
  `.orbit/project-profile.md` (when installing `learn-from-target` or `dream-reflect`),
  `.orbit/shared/README.md`, `.orbit/tasks/README.md`, and
  `.orbit/tools/{coord.py,coord_lib/,README.md}`.
- **Router destination:** `AGENTS.md` by default. If `AGENTS.md` is already Git-tracked,
  **ask explicitly** before modifying it, offering either the marked additive merge or the
  harness's untracked zero-tracked-diff fallback.
- **Opt-in skills (`skills/`):** copy only the user's selected skills (`fork-task`,
  `task-cleaner`, `update-orbit`, `learn-from-target`, `dream-reflect`) into
  `.agents/skills/<name>/` (or `.claude/skills/<name>/`) plus optional `/task`.
- **Canonical coordination root:** local POSIX filesystem across worktrees (see
  [coordination helper limits](orbit/tools/README.md)).

### 3. Create or preserve

- Identical existing assets need no write; existing boards stay byte-for-byte unchanged.
- Merge `AGENTS.md` inside `<!-- orbit:router:start -->` ... `<!-- orbit:router:end -->`
  preserving every existing line in order. If using `.agents/rules/orbit.md`, prepend
  required `trigger: always_on` YAML frontmatter.
- Copy approved templates (`ORBIT.md`, `.orbit/project-profile.md` from
  [PROJECT_PROFILE.template.md](orbit/templates/PROJECT_PROFILE.template.md),
  `.orbit/shared/README.md`, `.orbit/tasks/README.md`), [WORKFLOW.md](orbit/WORKFLOW.md),
  and `.orbit/tools/`. Populate only verified pointers and record setup provenance in
  `ORBIT.md` (source revision, profile, harness(es), installed paths).
- Create `.orbit/tasks/<task_id>/{state.md,README.md}` only when the user explicitly
  authorizes starting a specific task (`coord.py init-task`).
- Configure Git ignore rules:
  - **Project `.gitignore` (whole `/.orbit/` + `/ORBIT.md`):** add missing rules inside
    `# orbit:ignore:start` ... `# orbit:ignore:end`. Ignore the entire `/.orbit/` directory
    (do not list subdirs). If `.gitignore` is Git-tracked, **ask explicitly** before editing,
    offering `.git/info/exclude` as the zero-tracked-diff fallback.
  - **Local harness exclusions (`info/exclude`):** resolve
    `git -C <target-repository> rev-parse --path-format=absolute --git-path info/exclude`
    (verify no symlink on the file or parent). Append missing rules inside
    `# orbit:exclude:start` ... `# orbit:exclude:end` for untracked local-only harness files:
    `/AGENTS.md` (only when newly created local-only), selected `/.agents/skills/<name>/`
    (`fork-task`, `task-cleaner`, `update-orbit`, `learn-from-target`, `dream-reflect`,
    `task`), `/.pi/prompts/task.md`, selected `/.claude/skills/<name>/` (`fork-task`,
    `task-cleaner`, `update-orbit`, `learn-from-target`, `dream-reflect`, `task`), or an
    approved fallback router (`/.pi/APPEND_SYSTEM.md`, `/.agents/rules/orbit.md`,
    `/.claude/rules/orbit.md`)—plus `/.orbit/` and `/ORBIT.md` if chosen for zero-tracked-diff.
  - **Never blanket-ignore `.agents/`, `.pi/` or `.claude/`:** harness directories often
    contain tracked team configs. Report broader ignore rules or tracked state as conflicts;
    never run `git rm`.

### 4. Verify and report

- Confirm regular files (no symlinks), valid Markdown links, canonical root, matching
  skill frontmatter, and no duplicate routers or skill names across local/global dirs.
- Run:
  - `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> snapshot ORBIT.md`
  - `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> snapshot .orbit/shared/README.md`
  - `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> check --links --format text`
  - `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> install-diff --source <orbit-checkout> --write-manifest --format text`
    *(writes `.orbit/install-manifest.json` `schema_version: 2` recording installed `components` & opted-in `skills`)*
  - `git check-ignore -v` (confirming `/.orbit/`, `ORBIT.md`, and local harness copies are
    ignored while pre-existing tracked files remain unignored).
- Report created, merged, preserved and skipped items, unresolved conflicts, and exact
  reload steps.
- **Post-install quick-start (first-time setup only):** finish with a short, skimmable
  quick-start card (~15 lines, matching [Response language](#core-contract)) covering
  `Task` / `Cowork` vs `Solo` / `Shared`, starter actions (`/task`, `coord.py status`,
  any installed skills), **Start fresh** (advise opening a **new session** for clean
  context), `.orbit/WORKFLOW.md` pointer, and **asking explicitly** whether the user wants
  to install the optional `ui/orbit-ui` terminal cockpit (before installing, check
  `~/.local/bin` / `PATH` for any legacy `blue-ui` or alias symlinks pointing to retired
  `bin/blue-ui` and ask before removing them; if approved, ask plain terminal vs. `tmux`
  popup default and optional `--name` alias, then run `--install`, `--sync`,
  `--init-config`, `--checkhealth`, and note `~/.config/orbit/config.toml`).

## Update procedure

Installed copies change only through this explicit comparison, compatibility-audit, and merge flow:

1. **Inspect provenance, layout and task-asset compatibility:** resolve `<orbit-checkout>`
   and `<target-repository>`, inspect installed paths (including `.orbit/tools/{coord.py,coord_lib/}`,
   legacy Blueberry `COWORKERS.md` / `.coworkers/` / `update-blueberry` / `.agents/rules/blueberry.md` /
   `.claude/rules/blueberry.md`, legacy `.pi/APPEND_SYSTEM.md`, `.pi/skills/`, v2
   `.coworkers/state/`, and `local-tests-cleaner`). If no installation exists, stop and ask.
   Run read-only audits using the **upstream** helper first:
   ```bash
   python3 <orbit-checkout>/orbit/tools/coord.py --root <canonical-root> check --links --format text
   python3 <orbit-checkout>/orbit/tools/coord.py --root <canonical-root> install-diff --source <orbit-checkout> --format text
   ```
2. **Compare and classify:** `install-diff` reads `orbit/adapters/harnesses.json` and
   `skills/manifest.json`, automatically aliases legacy Blueberry `toolkit/` / `blueberry`
   paths in v1 manifests (zero `missing_upstream`), classifies installed assets (including
   skill `agents/openai.yaml` companions) as `unchanged`, `upstream_only`, `local_only`,
   `both_modified`, or `missing_local`, and lists unchosen skills separately under
   `available_skills`. **Explicitly present `available_skills` to the user** (highlighting
   new `core-lifecycle` skills such as `update-orbit`, plus optional `learn-from-target` /
   `dream-reflect`) and ask which new skills to opt into—never forcing unchosen skills
   silently, and never skipping asking. Surface any `non-standard task-root items`
   warnings as optional `assets/` tidy items.
3. **Apply, transfer incompatible task assets, and record:**
   - **No mixed-version state:** if Step 1 found incompatible layouts (including legacy
     Blueberry v2/v3 `.coworkers/` → Orbit v4 `.orbit/`) or active board schema/order
     mismatches, **do not deploy new rules/tools onto unaligned active boards**. Require an
     explicit user-approved **paused-writer window** (zero active claims/writers) + backup:
     - Run `coord.py migrate-layout --dry-run` → `--apply` (losslessly migrates
       `COWORKERS.md` + `.coworkers/` → `ORBIT.md` + `.orbit/`, converts active board
       pointers & `claims` markers without mutating append-only `Decisions`/`Handoffs`
       prose, preserves closed task bodies byte-for-byte, and copies any Git-tracked
       `.coworkers/` files into `.orbit/` without deleting tracked originals).
     - On `v3 -> v4` upgrades, if `.orbit/project-profile.md` still references legacy
       Blueberry paths/markers (`COWORKERS.md`, `.coworkers/`, `blueberry:learned`),
       surface the `coord.py check` warning and ask before updating those paths/markers
       while keeping user-authored repository context intact.
     - Normalize any active `state.md` missing required fields/sections or using legacy
       newest-first ordering additively without dropping or fabricating history.
     - Ask before relocating any legacy non-standard task-root files into `assets/`.
     - If writers cannot pause or transfer is declined, **abort untouched**.
   - Copy updated files (including full `coord_lib/`, any newly opted-in skills and their
     `agents/openai.yaml` companions), preserve `ORBIT.md` index entries,
     `.orbit/project-profile.md`, `.orbit/dream-log.md`, any `<!-- orbit:learned:start/end -->`
     block, boards/claims, and unrelated harness files; refresh provenance & ignore rules
     (**consolidating any `# blueberry:exclude:start/end` or `# blueberry:ignore:start/end`
     block into `# orbit:exclude:start/end` / `# orbit:ignore:start/end`** on `v3 -> v4`
     migration—migrating active Orbit-managed harness excludes and dropping dead
     `/COWORKERS.md` / `/.coworkers/` lines once no untracked legacy files remain); and run
     `coord.py install-diff --source <orbit-checkout> --write-manifest --format text`
     (records `schema_version: 2`, `components`, `skills`, `pre_existed`, and
     `marker_block`: `"orbit:router"` or `"yaml_frontmatter"`).
4. **Mandatory post-transfer recheck and report:**
   - `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> check --links --format text`
     — must report `Check: OK`.
   - `python3 <target-repository>/.orbit/tools/coord.py --root <canonical-root> status --all --format json`
     — confirm every active and closed task parses cleanly.
   - **Linked worktree check:** inspect `git -C <target-repository> worktree list` and offer
     to refresh local router/skill copies in any active linked worktrees.
   - **Optional `orbit-ui` terminal cockpit notice:** check `~/.local/bin` and `PATH` for
     both `orbit-ui` and any legacy `blue-ui` / alias symlinks pointing to retired
     `bin/blue-ui` (plus optional `~/.cache/blue*` / `~/.config/blue*`). If a legacy
     `blue-ui` symlink exists, ask approval before removing it prior to installing
     `orbit-ui`. If `orbit-ui` is installed on `PATH`, check its symlink target against
     `<orbit-checkout>/ui/orbit-ui/bin/orbit-ui` and ask approval before repairing symlinks
     or running `--sync` / `--checkhealth` (never overwrite `~/.config/orbit/config.toml`).
     If not installed, ask whether to install it (and if approved, confirm plain terminal
     vs. `tmux` popup default and optional `--name` alias).
   Report applied, transferred, skipped and conflicting items plus reload steps (advise a
   fresh session if router or skills changed).

## Uninstall procedure

Removal reverses only Orbit-installed assets; coordination history and evidence belong to the project:

1. **Inventory first:** list Orbit-installed files, marked `AGENTS.md` router block,
   `# orbit:ignore:start` ... `# orbit:ignore:end` in `.gitignore`, and
   `# orbit:exclude:start` ... `# orbit:exclude:end` in `info/exclude` (covering installed
   skills under `.agents/skills/{task-cleaner,local-tests-cleaner,fork-task,update-orbit,learn-from-target,dream-reflect,task}`,
   `.claude/skills/{task-cleaner,local-tests-cleaner,fork-task,update-orbit,learn-from-target,dream-reflect,task}`,
   `.pi/prompts/task.md`, fallback routers, and `.orbit/{WORKFLOW.md,tools/}`). Ask before
   touching anything ambiguous or locally edited.
2. **Remove only installed pieces:** delete approved skill/prompt/helper/workflow copies;
   strip only the marked Orbit block from `AGENTS.md` (deleting `AGENTS.md` only if
   untracked and empty). Revert ignore lines only for deleted assets while keeping preserved
   untracked paths (`/.orbit/`, `/ORBIT.md`, legacy `/local_tests/`, or retained local
   `/AGENTS.md`) excluded. Leave unrelated `.agents/`, `.pi/`, `.claude/` files untouched.
3. **Preserve project history by default:** keep `ORBIT.md`, `.orbit/shared/`,
   `.orbit/tasks/` (including `state.md`, `README.md`, `stages/`, `assets/`, `runs/`), and
   all evidence unless separately and explicitly approved. Never stop jobs or release claims.
4. **Verify and report:** check `git status` and diffs, confirm preserved boards are intact,
   and report removed, preserved and leftover items plus reload steps.

## Optional: Terminal Cockpit (`ui/orbit-ui`)

> **Deprecated in v0.3 → removed in v0.4:** Prefer native Rust **`orbit tui`** (`orbit install --global`), which keeps identical keymaps with zero Neovim dependency. Migrate anytime with `<orbit-checkout>/ui/orbit-ui/bin/orbit-ui --uninstall && orbit install --global && orbit tui`.

`orbit-ui` ([ui/orbit-ui/README.md](ui/orbit-ui/README.md)) is an optional, isolated Neovim
`0.10+` terminal cockpit (`NVIM_APPNAME=orbit`) consuming only `coord.py` JSON/CAS. Because
installing touches user-global paths (`~/.local/bin/orbit-ui`, `~/.local/share/orbit/`,
`~/.config/orbit/config.toml`), **agents must ask explicit user approval** first—and verify
whether any legacy `blue-ui` symlink exists in `~/.local/bin` / `PATH` (asking before
removing it) prior to installing `orbit-ui`:

```bash
<orbit-checkout>/ui/orbit-ui/bin/orbit-ui --install   # optional: --name orbit
orbit-ui --sync                                       # pinned plugin restore
orbit-ui --init-config                                # optional: --popup, --name <cmd>
orbit-ui --checkhealth                                # verify nvim, python3, git, tmux
```

Remove later with `<orbit-checkout>/ui/orbit-ui/bin/orbit-ui --uninstall`.

## Legacy board migration

Migrating an older Blueberry single-board, v2 (`.coworkers/state/`), or v3 (`COWORKERS.md`
+ `.coworkers/`) installation to Orbit v4 (`ORBIT.md` + `.orbit/`) is an explicit,
human-approved operation—never a silent side effect:

1. Agree a **paused-writer window** (confirm zero active claims and no running writers);
   if work cannot pause, defer migration and keep existing assets untouched.
2. Inspect `python3 <orbit-checkout>/orbit/tools/coord.py migrate-layout --dry-run` first,
   then run `coord.py migrate-layout --apply` after approval (pass `--move-local-tests`
   only if explicitly requested). Closed task bodies and append-only `Decisions`/`Handoffs`
   prose remain intact, and any Git-tracked files under `.coworkers/` are copied into
   `.orbit/` without deleting the tracked originals (`git status` stays clean).
3. Convert any legacy newest-first active board history into bottom-latest order once
   without fabricating timestamps, and review `.orbit/project-profile.md` (asking before
   updating any stale `COWORKERS.md` / `.coworkers/` / `blueberry:learned` references).
4. Deploy updated router (`<!-- orbit:router:start/end -->`), `.orbit/tools/` (`coord.py` +
   `coord_lib/`), and opted-in skills (`update-orbit`, etc.), run
   `coord.py install-diff --source <orbit-checkout> --write-manifest`,
   `coord.py check --links --format text`, `coord.py status --all --format json`, and
   `git check-ignore -v`, then reload participating sessions before resuming writers.
