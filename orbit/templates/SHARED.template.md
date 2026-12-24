# Shared coordination

One authoritative copy under `.orbit/shared/README.md`. Refresh before claiming
resources, reusing shared tools/baselines, or cleaning; verify live occupancy separately.

## Resource namespaces

| Stable namespace | Real host / workspace / scope | Verification runbook |
|---|---|---|

Slash-separated, case-sensitive IDs; parent/child scopes conflict (aliases not matched).
Examples: `host/worker_a/device/0`, `host/worker_a/port/tcp/8000`, `workspace/main/files/src`,
`workspace/main/scratch/example_task`. Claims are exclusive and all-or-nothing.

## Claims — helper managed

Use `orbit claim`/`orbit release` (vendored fallback: `python3 .orbit/tools/coord.py claim|annotate|release`) only; never edit rows or unlink lock files.

<!-- orbit:claims:start -->
| Claim | Task | Session | Resources | Since | Job |
|---|---|---|---|---|---|
<!-- orbit:claims:end -->

## Shared scripts, baselines and cross-task dependencies

| Added | Path (`shared/scripts/` or `shared/baselines/`) | Purpose & CLI usage | Consumers / owner | Release condition |
|---|---|---|---|---|

Promote reusable eval scripts to `.orbit/shared/scripts/<name>/` and golden datasets
to `.orbit/shared/baselines/<name>/`. Hold the workspace claim while editing
dependencies. Protected from auto-deletion; no auto-expiry or FIFO.

## Cross-task decisions

Append timestamped entries at bottom; preserve constraints before oldest-excess cleanup (20).
