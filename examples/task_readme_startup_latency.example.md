# Cut Cold-Start Model Load Latency (Example Task Record)

Task ID: `startup_latency` · Outcome: solved

## At a glance

Cold-start model loading took **18.4s** because `src/loader/weights.py` eagerly read and
copied every shard header into host memory before model init. Switching to an
mmap-backed lazy shard index cut median cold-start latency to **9.7s (-47%)** across 3
GPU runs while keeping corrupt-shard fail-fast validation intact (`14/14` unit tests pass,
independently reviewed).

## Problem and scope

- Startup latency exceeded the 12s service-readiness target on GPU 0.
- Scope: `src/loader/weights.py` and `tests/test_loader.py`; non-goal: altering checkpoint
  file format or multi-node sharding protocol.

## Cause and solution

- **Verified cause:** Profiling (`run_001`) showed 6.5s spent in synchronous host-buffer
  copies plus 2.2s in redundant tensor metadata parsing.
- **Solution:** Planner (`planner/agy-1`) implemented lazy mmap shard indexing with
  upfront header-checksum verification (`8c41f2a`) so corrupt shards still raise
  `ValueError` immediately.
- **Rejected alternative:** Background async prefetch thread pool (added shutdown race
  complexity without beating 9.7s).

## Stages and revisions

| Stage | Plan / findings | Tested code revision | Outcome |
|---|---|---|---|
| `01_profile` | Identified 8.7s eager load bottleneck | `4b10e9c` (baseline) | done |
| `02_verify` | Lazy mmap loader + negative test + 3-run GPU bench | `8c41f2a` | accepted |

## Validation

| Check | Code / config / environment | Baseline | Result | Acceptance / exception |
|---|---|---|---|---|
| `pytest -q tests/test_loader.py` | `8c41f2a`, Python 3.12 CPU | 13/14 (new negative test failed as intended) | **14/14 pass** | Accepted |
| `python3 scripts/bench_startup.py --device 0 --runs 3` | `8c41f2a`, GPU 0 | 18.4s median | **9.7s median** (-47%) | Accepted (< 12s) |
| Independent diff audit | `reviewer/claude-1` on `8c41f2a` | — | No blocking findings | Accepted |

## Reproduce

```bash
git checkout 8c41f2a
pytest -q tests/test_loader.py
python3 scripts/bench_startup.py --device 0 --runs 3
```

## Evidence manifest

| Artifact / real workspace | Retained or removed | Provenance / checksum | Purpose |
|---|---|---|---|
| `.orbit/tasks/startup_latency/runs/run_001/profile.txt` | Intentionally removed (after summary) | `4b10e9c` baseline profile | Superseded by summary above |
| `.orbit/tasks/startup_latency/runs/run_002/bench.log` | Retained (protected in `shared/README.md`) | `8c41f2a`, 3-run GPU 0 log | PR review evidence |

## Limitations and follow-up

- Validated on single-GPU local NVMe storage; network-mounted model weights were not
  benchmarked in this task.

## Closure

- Acceptance & exceptions: Accepted by `planner/agy-1`; no exceptions.
- Keep / promote / delete / defer disposition: `run_001` deleted via explicit task
  cleanup; `run_002` retained until PR merge.
- Cross-task dependencies & retained evidence: none outside `startup_latency`.
- Owned jobs stopped / claims released: GPU 0 & port 8000 claims released prior to closure.
- Publication status: local branch `feat/lazy-weight-loader` ready for user-approved push.
