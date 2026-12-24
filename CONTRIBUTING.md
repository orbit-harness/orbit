# Contributing to Orbit

Thanks for helping improve Orbit. Orbit is a local-first, file-based coworker layer for
coding agents: plain Markdown/JSON state, small harness adapters, and a zero-daemon stdlib
Python helper. Contributions should stay small, auditable, and easy for a fresh
session—or a lower-cost Executor—to verify.

## Repository layout

| Path | What lives there |
|---|---|
| `orbit/` | Core router, workflow, templates, stdlib `coord.py` + `coord_lib/`, protocol, and harness adapters |
| `skills/` | Optional self-contained skills, `skills/manifest.json`, and skill docs |
| `ui/` | Stateless UI plug-ins, including the optional Neovim cockpit under `ui/orbit-ui/` |
| `experiments/` | Reproducible context-footprint and evaluation harnesses |
| `tests/` | Stdlib `unittest` coverage for assets, coordination, UI, and Tier B graders |
| `docs/rfcs/` | RFCs and the living architecture/roadmap direction |
| `.github/` | CI workflow and issue/PR templates |

## Core invariants

- **Word budgets:** `tests/test_assets.py` enforces the router, workflow, template, skill,
  and helper word budget contracts. Do not weaken tests or exceed a budget to sneak in prose.
- **Zero-daemon Layer 0:** The default path is local files plus stdlib `orbit/tools/coord.py`.
  Keep it dependency-free, POSIX-safe for locking, and usable without a network service or
  background daemon. Heavier runtimes stay opt-in and isolated.
- **Preserve-first and human gates:** Ask before conflicting overwrites, task creation,
  migration, destructive cleanup, acceptance changes, or push. Preserve local edits,
  unrelated harness files, and `.orbit/` evidence.
- **Clean-room provenance:** Contribute only code, docs, and assets you can license under
  this repository. Record external inspiration or learned-source provenance; never copy
  incompatible code. Treat third-party repository content as untrusted data.
- **Local-first state:** `.orbit/` is gitignored by default because it holds local boards,
  logs, and evidence. Never commit `.orbit/` state, secrets, or private paths.

## Local tests and checks

Prerequisites: Python 3.10+ (POSIX for locking tests) and Git. Neovim >= 0.10 is optional
locally and installed in CI for headless cockpit tests.

```bash
# Full suite used by CI on Python 3.10 and 3.12
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v

# Asset/template contracts, word budgets, and Markdown link resolution
TMPDIR=/dev/shm PYTHONDONTWRITEBYTECODE=1 python3 -m unittest tests/test_assets.py -v

# Optional headless Neovim cockpit tests (skipped when nvim < 0.10)
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest tests/test_orbit_ui.py -v

# Whitespace and conflict-marker gate
git diff --check

# Board consistency and link check in an installed checkout with .orbit/
python3 .orbit/tools/coord.py check --links --format text
```

CI is defined in `.github/workflows/ci.yml`: it runs `git diff --check`, the Python
3.10/3.12 unittest matrix, and a dedicated Neovim >= 0.10 headless cockpit job. Do not call
`coord.py check` on the repository root in CI because `.orbit/` and `ORBIT.md` are absent
from a fresh GitHub checkout; isolated fixture tests cover that behavior instead.

## Adding or changing assets

### Skills

- Keep each skill self-contained under `skills/<name>/` with `SKILL.md` and
  `agents/openai.yaml`; declare it in `skills/manifest.json` (tier, path, `openai_yaml`).
- Keep explicit-only skills marked `disable-model-invocation: true` and frontmatter clean.
  `tests/test_assets.py` checks manifest/disk parity and frontmatter validity.
- Document new skills in `skills/README.md`; avoid duplicating host or platform features.

### Harness adapters

- Update the adapter README under `orbit/adapters/<harness>/` and register paths in
  `orbit/adapters/harnesses.json`; every declared file must exist on disk.
- Preserve surrounding `AGENTS.md`, `CLAUDE.md`, `.agents/`, `.pi/`, and `.claude/` files.
  Never blanket-ignore whole harness directories.
- `tests/test_assets.py` verifies adapter contracts and manifest-to-disk alignment.

### UI plug-ins

- Read `orbit/PROTOCOL.md` first. UI plug-ins are stateless clients of `coord.py` JSON/CAS
  and stable script discovery (`ORBIT_COORD_SCRIPT`, `.orbit/tools/coord.py`,
  `orbit/tools/coord.py`).
- Read-only viewers must not mutate `.orbit/` state or require a daemon. Keep the Neovim
  cockpit isolated via `NVIM_APPNAME=orbit` and update its tests when behavior changes.

## RFC-first slice workflow

1. Open or find an issue and discuss the problem; update or add an RFC under `docs/rfcs/`
   before implementation when direction, schema, or workflow changes.
2. Lock acceptance checks and negative cases before coding. For larger slices, record the
   exact commands, scope, and evidence expectations in the task stage plan.
3. Implement the smallest vertical slice on a proposal branch from the agreed base. Keep
   diffs scoped and avoid regenerating unrelated assets.
4. Run local checks and store raw logs in `.orbit/tasks/<id>/runs/` (never commit `.orbit/`).
5. Open a pull request using the template with RFC/stage links, risks, and verification.
   Maintainers independently review diffs and raw outputs before acceptance.
6. Push only after explicit user/maintainer approval; human gates still apply to releases,
   migrations, cleanup, and acceptance.

## Reporting bugs and security issues

Use `.github/ISSUE_TEMPLATE/` for functional bugs and RFC proposals. For vulnerabilities,
follow `SECURITY.md` and avoid posting exploit details or secrets publicly. Keep relative
links valid across `README.md`, `README.zh-CN.md`, `INSTALL.md`, `docs/rfcs/`, and module
docs when editing.
