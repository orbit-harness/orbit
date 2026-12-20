# Shared coordination (Example)

One authoritative copy under the canonical coordination root. Refresh before claiming
resources or cleaning; verify live occupancy separately.

## Resource namespaces

| Stable namespace | Real host / workspace / scope | Verification runbook |
|---|---|---|
| `host/gpu_node_1/device/0` | GPU 0 on local workstation | `nvidia-smi -i 0` |
| `host/gpu_node_1/device/1` | GPU 1 on local workstation | `nvidia-smi -i 1` |
| `host/gpu_node_1/port/tcp/8000` | Local HTTP serving port 8000 | `ss -tlnp \| grep :8000` |
| `workspace/main` | `/workspace/demo-serving-engine` (`files/<path>`, `scratch/<task_id>`) | `git status --short` |

Slash-separated, case-sensitive IDs; parent/child scopes conflict (aliases are not
matched). Claims are exclusive and all-or-nothing.

## Claims — helper managed

Use `coord.py` `claim`/`annotate`/`release` only; never edit rows or unlink lock files.

<!-- orbit:claims:start -->
| Claim | Task | Session | Resources | Since | Job |
|---|---|---|---|---|---|
| a1b2c3d4e5f60718293a4b5c6d7e8f90 | startup_latency | exec-codex-1 | host/gpu_node_1/device/0, host/gpu_node_1/port/tcp/8000 | 2026-11-28 14:10 | PID 41822; log .orbit/tasks/startup_latency/runs/run_002/bench.log |
| 11223344556677889900aabbccddeeff | kv_cache_leak | exec-pi-2 | host/gpu_node_1/device/1, workspace/main/scratch/kv_cache_leak | 2026-11-28 14:25 | PID 42015; 30m memory soak on GPU 1 |
<!-- orbit:claims:end -->

## Shared scripts, baselines and cross-task dependencies

| Added | Path (`shared/scripts/` or `shared/baselines/`) | Purpose & CLI usage | Consumers / owner | Release condition |
|---|---|---|---|---|
| 2026-11-28 | `.orbit/shared/scripts/bench_cold_start/bench_startup.py` | Reusable 3-run cold-start & corrupt-shard verifier (`python3 ... --device 0`) | `startup_latency`, `kv_cache_leak` | Project-wide harness |
| 2026-11-28 | `.orbit/tasks/startup_latency/runs/run_002/bench.log` | Accepted cold-start baseline for PR review | `startup_latency` (`planner/agy-1`) | After PR merges |

Hold the workspace scratch-scope claim while adding/removing cross-task dependencies.
Protect shared baselines, accepted evidence and uncertain paths. No auto-expiry or FIFO.

## Cross-task decisions

- 2026-11-28 14:05 planner/agy-1 — Keep `startup_latency` on GPU 0 and `kv_cache_leak` on GPU 1 so benchmarks do not contend on VRAM.
