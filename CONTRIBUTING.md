# Contributing to Orbit

Thanks for helping improve Orbit. Orbit is a local-first, file-based coworker layer for
coding agents: plain Markdown/JSON state, small harness adapters, and a zero-daemon stdlib
Python helper. Contributions should stay small, auditable, and easy for a fresh
session—or a lower-cost Executor—to verify.

## Repository layout

| Path | What lives there |
|---|---|
| `crates/` | Pure-Rust 6-crate workspace: `orbit-core`, `orbit-actions`, `orbit-protocol` (zero Orbit deps), `orbit-cli`, `orbit-tui` (native 4-tab Ratatui cockpit), and `orbitd` (optional auto-wake daemon) |
| `orbit/` | Core router, workflow, templates, stdlib `coord.py` + `coord_lib/`, protocol, and harness adapters |
| `skills/` | Optional self-contained skills (`create-task`, `bind-task`, etc.), `skills/manifest.json`, and skill docs |
| `docs/` | Bilingual EN/ZH MkDocs handbook and `docs/rfcs/` architecture records |
| `experiments/` | Reproducible context-footprint and evaluation harnesses |
| `tests/` | Stdlib `unittest` coverage for assets, coordination, installer scripts, and Tier B graders |
| `.github/` | CI, Docs (GitHub Pages), and Release workflows plus issue/PR templates |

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

Prerequisites: Rust stable toolchain (`cargo`), Python 3.10+ (POSIX for locking tests), and Git.

```bash
# Rust workspace checks, crate boundaries & tests
cargo fmt --all --check
python3 scripts/check_crate_deps.py
cargo clippy -p orbit-cli --no-default-features -- -D warnings
cargo clippy -p orbit-cli --no-default-features --features tui -- -D warnings
cargo clippy -p orbit-cli --no-default-features --features daemon -- -D warnings
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Full Python asset, coordination & installer test suite
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v

# Asset/template contracts, word budgets, and Markdown link resolution
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest tests/test_assets.py -v

# Whitespace and conflict-marker gate
git diff --check

# Board consistency and link check in an installed checkout with .orbit/
orbit doctor --format text
```

CI is defined in `.github/workflows/ci.yml`: it runs `git diff --check`, the Rust
fmt/crate-dependency/feature-matrix/clippy/test suite, Windows smoke tests, the Python
3.10/3.12 unittest matrix, commit/PR hygiene, and `mkdocs build --strict`.
Do not call `coord.py check` on the repository root in CI because `.orbit/` and `ORBIT.md`
are absent from a fresh GitHub checkout; isolated fixture tests cover that behavior instead.

## Commits, DCO and pre-commit

- **DCO sign-off:** every non-merge commit needs a `Signed-off-by: Name <email>`
  trailer; create commits with `git commit -s` to add it automatically.
- **Conventional Commits:** use a `type(scope): summary` subject (for example
  `feat(ci): ...`, `fix(core): ...`); standard `Revert "..."` subjects are accepted.
- **No internal workflow labels:** never put internal stage/slice/phase numbers or
  `[1A]`-style markers in commit messages or PR titles.
- **Enforce locally:** install the layered hooks defined in `.pre-commit-config.yaml`:
  `pre-commit install --hook-type pre-commit --hook-type commit-msg --hook-type pre-push`
  (commit-msg runs `scripts/check_commit_msg.py`; pre-push runs clippy and MkDocs strict).
- CI re-runs the same checks in the `commit-and-pr-hygiene` job on every pull request.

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

### Terminal cockpit (`crates/orbit-tui`) & UI clients

- Read `orbit/PROTOCOL.md` first. UI clients remain stateless lenses over `.orbit/` using
  atomic CAS writes and never mutate `.orbit/` in read-only views.
- Keep `crates/orbit-tui` pure Rust Ratatui with zero hardcoded `Color::` in views and full
  `--ascii` fallback support.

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
