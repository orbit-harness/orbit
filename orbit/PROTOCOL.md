# Orbit Extension & Integration Protocol

This document defines the stable contract exposed by **`orbit/`** (core) so **`skills/`**, **`crates/orbit-tui`** (and future UIs), and harness **`adapters/`** stay cleanly decoupled and independently installable or extensible.

---

## 1. Core Source of Truth (SSOT)

Orbit keeps all live coordination state in plain Markdown on a local POSIX filesystem under one canonical root:

- `ORBIT.md` — small project entry point & Active Task Index
- `.orbit/WORKFLOW.md` — on-demand workflow guide
- `.orbit/shared/README.md` — exclusive claims (`<!-- orbit:claims:start/end -->`) + shared scripts/baselines
- `.orbit/tasks/README.md` — task workspace guide & Closed Task Archive
- `.orbit/tasks/<task_id>/state.md` — live task board
- `.orbit/tasks/<task_id>/{records.md,history.md,stages/,assets/,runs/}` — durable records/summary (legacy `README.md` supported), archives, plans, artifacts, and run logs
- `.orbit/tools/{coord.py,coord_lib/,README.md}` — stdlib Python 3.10+ coordination CLI
- `.orbit/install-manifest.json` — component & skill install manifest (3-way diff)
- `.orbit/project-profile.md` — optional local repo customization preserved across updates
- `.orbit/dream-log.md` — optional reflection provenance ledger
- `.orbit/.locks/` — persistent advisory `flock` files (never unlink)

**Invariant:** Core remains zero-daemon and stdlib-only. No UI or skill may require a background server inside `orbit/`.

---

## 2. UI Client Contract

Any UI (`crates/orbit-tui`, or a future web UI / IDE extension / TUI) is a **stateless lens** over `.orbit/` communicating exclusively through `orbit` / `coord.py`:

### 2.1 `coord.py` Discovery Priority

UIs MUST NOT hardcode legacy repository paths. Resolve `coord.py` in strict order:
1. `ORBIT_COORD_SCRIPT` environment variable (explicit override)
2. `<target_repo>/.orbit/tools/coord.py` (project-installed helper — matches the project's schema)
3. `<orbit_repo>/orbit/tools/coord.py` (bundled fallback from the Orbit checkout)

### 2.2 Read & Write Contract

- **Reads:**
  - `python3 <coord.py> --root <root> status --all --format json` → returns JSON with `"schema_version": 1`, `"tasks"` (each with `id`, `state`, `stage`, `mode`, `board_revision`, `workspace`, `next`, `attention`, etc.), and `"claims"`.
  - `python3 <coord.py> --root <root> status --task <id> --format json` → single-task read (zero sibling board reads).
  - `python3 <coord.py> --root <root> check [--task <id>] [--links] --format json` → structural & link audit.
- **Writes (CAS + advisory `flock`):**
  - Never edit `ORBIT.md`, `.orbit/shared/README.md`, `.orbit/tasks/README.md`, or `.orbit/tasks/*/state.md` directly.
  - Route all mutations through `coord.py` (`handoff`, `decide`, `init-task`, `fork-task`, `close-task`, `claim`, `annotate`, `release`) passing `--expected <board_revision>` where supported and piping free-form text via `--msg-file -` (stdin).
- **Standard Exit Codes:**
  - `0` — success (JSON on stdout)
  - `2` — invalid input, schema error, or check failure (JSON error on stderr)
  - `3` — stale CAS revision (`stale_board_revision`), closed-task guard, ownership mismatch, or active claim conflict → UI MUST refresh state and warn (never blind retry)
  - `4` — busy advisory lock (`--timeout`) → transient retryable notice
- **Read-Only Protected Files:** UIs opening buffers in a project MUST protect `ORBIT.md`, `.orbit/shared/README.md`, `.orbit/tasks/README.md`, `.orbit/tasks/*/state.md`, and `.orbit/tasks/*/runs/**` against accidental direct writes, while leaving `stages/*.md`, `tasks/<id>/records.md` (and legacy `README.md`), and repo code editable.

---

## 3. Skills Plugin Contract (`skills/*`)

Skills are opt-in, self-contained directories under `skills/<name>/` (each containing `SKILL.md` and optional `agents/openai.yaml`).

### 3.1 Declarative Catalog (`skills/manifest.json`)

- All plugin metadata lives in `skills/manifest.json` (in the Orbit checkout, **never** copied into `.agents/skills/` or `.claude/skills/`).
- Installed `SKILL.md` frontmatter MUST remain clean and harness-compatible (`name`, `description`, `disable-model-invocation: true`) with zero extra custom keys and zero token bloat.
- Each catalog entry declares:
  - `name` (`string`): lowercase-hyphen skill ID matching directory name
  - `tier` (`"core-lifecycle" | "orbit-enhanced" | "standalone"`):
    - `core-lifecycle`: requires `orbit` core (`fork-task`, `task-cleaner`, `update-orbit`)
    - `orbit-enhanced`: enhanced by `.orbit/` history/profile (`dream-reflect`)
    - `standalone`: usable with or without `orbit` core (`learn-from-target`)
  - `requires` (`string[]`): required components (e.g. `["orbit"]` or `[]`)
  - `path` (`string`): canonical source path relative to Orbit repo root (`skills/<name>/SKILL.md`)
  - `optional_files` (`string[]`): optional local files read when present (e.g. `.orbit/project-profile.md`)
  - `harnesses` (`string[]`): supported harness IDs from `orbit/adapters/harnesses.json`

### 3.2 Component-Aware Install Manifest (`.orbit/install-manifest.json`, `schema_version: 2`)

- Records `"schema_version": 2`, `"components"` (e.g. `["orbit"]`), `"skills"` (the exact list of opted-in skill names installed locally), `"source_root"`, `"source_revision"`, and `"files"` (per-file `source`, `sha256`, `pre_existed`, optional `marker_block`).
- `coord.py install-diff` checks **only** installed components and opted-in skills—unchosen skills are NOT flagged as `missing_local`, and are instead reported separately under `"available_skills"`.
- Adding a new skill to `skills/` requires only adding the skill directory + one entry in `skills/manifest.json` (zero edits to `coord_lib/audit.py`).

---

## 4. Harness Adapter Contract (`orbit/adapters/harnesses.json`)

`orbit/adapters/harnesses.json` maps each supported harness (`pi`, `antigravity`, `codex`, `claude-code`) to its:
- `router_default` and `router_fallback` (with `marker_block`: `"orbit:router"` or `"yaml_frontmatter"`)
- `skills_dir` (`.agents/skills` or `.claude/skills`)
- `task_helper` (optional local destination & canonical source path)
- `adapter_doc` (path to human guide)

Both `orbit/` (router installation) and `skills/` (skill installation) share this single adapter map.

---

## 5. Legacy Compatibility (`blueberry v0.1.2` → `orbit v0.2.0`)

- `coord.py migrate-layout` upgrades v3 (`COWORKERS.md` + `.coworkers/`, and legacy v2 `.coworkers/state/`) losslessly to v4 (`ORBIT.md` + `.orbit/`), gated on zero active claims (`exit 3`).
- `coord.py install-diff` reads both v1 and v2 manifests, recognizes legacy `blueberry:*` markers, and aliases legacy `toolkit/general/...`, `toolkit/specific/agent-specific/...`, `update-blueberry`, and `.agents/rules/blueberry.md` / `.claude/rules/blueberry.md` to their canonical `orbit/` and `skills/` sources.
