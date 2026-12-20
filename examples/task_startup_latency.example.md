# Task: startup_latency (Example)

## Current state

- Goal: Cut cold-start model load latency below 12s without regressing accuracy or corrupt-shard safety.
- Mode: cowork
- State: review
- Stage: 02_verify
- Planner: planner/agy-1
- Executors: executor/exec-codex-1 (GPU cold-start benchmark & soak check)
- Reviewer: reviewer/claude-1
- Next: planner/agy-1 — accept final verdict and run `coord.py close-task`
- Workspace: /workspace/demo-serving-engine; branch feat/lazy-weight-loader; rev 8c41f2a
- Records: .orbit/tasks/startup_latency/README.md
- Plan: .orbit/tasks/startup_latency/stages/02_verify.md

## Scope and acceptance

- Write scope & non-goals: `src/loader/`, `tests/test_loader.py`; non-goal: changing on-disk checkpoint format.
- Acceptance: cold-start latency < 12.0s on GPU 0 (baseline 18.4s), all unit tests green, corrupt shard still raises `ValueError`.
- Planner-owned acceptance check (before `ready`): `pytest -q tests/test_loader.py` including `test_corrupt_shard_fails_fast` (confirmed failing on broken baseline before fix); GPU benchmark `python3 scripts/bench_startup.py --device 0 --runs 3`.
- Dependencies: shared verifier `.orbit/shared/scripts/bench_cold_start/bench_startup.py` (registered in `.orbit/shared/README.md`).

## Open questions

- (none)

## Decisions

- 2026-11-28 13:15 planner/agy-1 — Use mmap-backed lazy shard index instead of eager deserialization; avoids 6.5s CPU copy at startup; baseline profile in `.orbit/tasks/startup_latency/runs/run_001/profile.txt`.
- 2026-11-28 14:40 reviewer/claude-1 — Approved core loader diff (`8c41f2a`); verified `test_corrupt_shard_fails_fast` was not weakened and checksum guard still executes before first tensor read.

## Handoffs

- 2026-11-28 13:45 planner/agy-1 — Implemented core lazy loader in `src/loader/weights.py` and added negative test in `tests/test_loader.py` (`8c41f2a`); CPU unit tests 14/14 pass; next: `executor/exec-codex-1` run GPU 0 cold-start benchmark.
- 2026-11-28 14:22 executor/exec-codex-1 — GPU 0 cold-start latency dropped 18.4s → 9.7s median across 3 runs (-47%), peak host RAM -2.1 GB; released GPU 0 claim; evidence in `.orbit/tasks/startup_latency/runs/run_002/bench.log`; next: `reviewer/claude-1` audit diff & evidence.
- 2026-11-28 14:42 reviewer/claude-1 — Independent diff + test audit passed with no blocking findings; next: `planner/agy-1` finalize task README and close task.

## Retained artifacts

| Added | Path | Purpose / reproduction | Consumers / protection | Last used |
|---|---|---|---|---|
| 2026-11-28 | `.orbit/tasks/startup_latency/runs/run_002/bench.log` | 3-run GPU 0 cold-start proof (`8c41f2a`) | `startup_latency` (protected in `shared/README.md`) | 2026-11-28 |

## Closure

- Acceptance / exceptions: Pending final `coord.py close-task` by `planner/agy-1`.
- Task README & cleanup disposition: `run_001` superseded (eligible for explicit cleanup); `run_002` retained until PR merge.
- Owned jobs stopped & claims released: verified none active.
- Publication: local branch `feat/lazy-weight-loader`; push requires user approval.
