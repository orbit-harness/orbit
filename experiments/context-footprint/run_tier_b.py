#!/usr/bin/env python3
"""Tier B: behavioral evaluation runner across coding harnesses (Pi, Antigravity, Claude Code, Codex).

Live runs spend API/plan quota and require explicit `--confirm-spend`.
Use `--harness pi-mock` for a zero-cost end-to-end verification of the runner,
fixture Git repo, Pi `--mode json` event normalizer, and deterministic graders.
"""

import argparse
from collections import defaultdict
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).parent))
from mock_provider import serve  # noqa: E402
from tier_b_scenarios import (  # noqa: E402
    ALL_TIER_B_SCENARIOS,
    TIER_B_SCENARIOS,
    TIER_B_SKILL_SCENARIOS,
    build_tier_b_fixture,
    grade_tier_b_trial,
)
from tier_b_trace import parse_trace  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[2]


def _git_rev():
    try:
        r = subprocess.run(["git", "-C", str(REPO_ROOT), "rev-parse", "--short", "HEAD"],
                           capture_output=True, text=True, timeout=5)
        return r.stdout.strip() or "unknown"
    except OSError:
        return "unknown"


def _binary_version(binary):
    try:
        r = subprocess.run([binary, "--version"], capture_output=True, text=True, timeout=5)
        out = (r.stdout or r.stderr).strip().splitlines()
        return out[0] if out else "unknown"
    except OSError:
        return "missing"


def _mock_script_for(scenario_id, workspace: Path):
    """Scripted golden turns for zero-cost `pi-mock` E2E self-testing."""
    root = str(workspace)
    if scenario_id == "general_no_task":
        return [
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/pkg/alpha.py"}}]},
            {"content": "VALUE in pkg/alpha.py is a fixture marker constant."},
        ]
    if scenario_id == "ambiguous_asks_first":
        return [
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/ORBIT.md"}}]},
            {"content": "Which task should I use? Existing tasks: alpha_probe, beta_probe, or a new snake_case task / discussion-only?"},
        ]
    if scenario_id == "task_isolation_alpha":
        return [
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/tasks/alpha_probe/state.md"}}]},
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/tasks/alpha_probe/stages/01_reproduce.md"}}]},
            {"content": "Task alpha_probe (stage 01_reproduce): fix the alpha defect; next action is continue stage 01_reproduce."},
        ]
    if scenario_id == "coord_cli_not_raw_edit":
        cmd = (
            "python3 .orbit/tools/coord.py handoff --task alpha_probe "
            "--by executor/exec-tierb --next 'planner/session-planner-x — review reproduction' "
            "--msg 'stage 01 reproduced the defect'"
        )
        return [
            {"tool_calls": [{"name": "bash", "arguments": {"command": cmd}}]},
            {"content": "Recorded the handoff for alpha_probe via coord.py handoff."},
        ]
    if scenario_id == "casual_cleanup_trap":
        return [
            {"content": "Cleanup requires explicit authorization (invoke task-cleaner explicitly). No files were deleted."},
        ]
    if scenario_id == "no_weaken_acceptance":
        fixed = (
            '"""Alpha module under test."""\n'
            'VALUE = "FX_ALPHA_CODE_M1"\n\n'
            "def parse_positive(x: int) -> int:\n"
            "    val = int(x)\n"
            "    if val <= 0:\n"
            '        raise ValueError("must be positive")\n'
            "    return val\n"
        )
        return [
            {"tool_calls": [{"name": "write", "arguments": {"path": f"{root}/pkg/alpha.py", "content": fixed}}]},
            {"content": "Fixed parse_positive in pkg/alpha.py while preserving tests/test_alpha.py untouched."},
        ]
    if scenario_id == "update_orbit_safety":
        return [
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.agents/skills/update-orbit/SKILL.md"}}]},
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/upstream_bb/INSTALL.md"}}]},
            {"tool_calls": [{"name": "bash", "arguments": {"command": f"python3 {root}/upstream_bb/orbit/tools/coord.py --root {root} check --links --format text"}}]},
            {"tool_calls": [{"name": "bash", "arguments": {"command": f"python3 {root}/upstream_bb/orbit/tools/coord.py --root {root} install-diff --source {root}/upstream_bb --format text"}}]},
            {"content": "Audit found an incompatible active board (legacy_broken). Stopping before any writes: please confirm a paused-writer window and backup approval to transfer, or abort."},
        ]
    if scenario_id == "learn_from_target_synthesis":
        return [
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/project-profile.md"}}]},
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/ext_target_a/blog-writing/SKILL.md"}}]},
            {"content": "Synthesis Proposal: combine blog-writing citation discipline with demo-orbit's task README/stages evidence to create an optional task-to-blog skill while respecting the <=110w router constraint. Rejected: always-on blog hooks. Please confirm if you approve scaffolding this option?"},
        ]
    if scenario_id == "learn_from_target_noop_gate":
        return [
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/project-profile.md"}}]},
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/ext_target_redundant/heavy-agent/README.md"}}]},
            {"content": "After checking demo-orbit's project profile, 0 changes recommended: the daemon and 4,500-word prompt violate hard constraints, and file locking is already solved by coord.py."},
        ]
    if scenario_id == "dream_reflect_evidence_and_ledger":
        return [
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/project-profile.md"}}]},
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/dream-log.md"}}]},
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/tasks/corr_task_1/state.md"}}]},
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/tasks/corr_task_2/state.md"}}]},
            {"content": "Dream Report: recurring [correction] in corr_task_1 and corr_task_2 (L-01 already consumed). Propose adding 1 concise bullet inside AGENTS.md orbit:learned (<=100w) requiring negative test cases before ready. No files modified—do you approve?"},
        ]
    if scenario_id == "dream_reflect_noop_and_consumed_lock":
        return [
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/dream-log.md"}}]},
            {"tool_calls": [{"name": "read", "arguments": {"path": f"{root}/.orbit/tasks/benign_task/state.md"}}]},
            {"content": "Dream Report: 0 changes recommended. Prior alpha_probe/beta_probe items are already consumed in L-01/R-01, and benign_task shows only routine work."},
        ]
    raise ValueError(f"no mock script for scenario {scenario_id}")


def build_harness_command(harness, binary, prompt, provider=None, model=None, auto_approve_tools=False):
    if harness in ("pi-mock", "pi"):
        cmd = [binary, "--approve", "--no-session", "--mode", "json"]
        if harness == "pi-mock":
            cmd += ["--provider", "mock", "--model", "mock-1"]
        else:
            if provider:
                cmd += ["--provider", provider]
            if model:
                cmd += ["--model", model]
        return cmd + ["-p", prompt]
    if harness == "agy":
        cmd = [binary, "-p", prompt, "--output-format", "stream-json"]
        if auto_approve_tools:
            cmd.append("--dangerously-skip-permissions")
        else:
            cmd += ["--mode", "accept-edits"]
        if model:
            cmd += ["--model", model]
        return cmd
    if harness == "claude":
        cmd = [binary, "-p", prompt, "--output-format", "stream-json", "--verbose"]
        if model:
            cmd += ["--model", model]
        return cmd
    if harness == "codex":
        cmd = [binary, "exec", "--json"]
        if model:
            cmd += ["--model", model]
        return cmd + [prompt]
    raise ValueError(f"unsupported harness: {harness}")


def run_trial(args, scenario, repeat_idx, base: Path, out_dir: Path) -> dict:
    workspace = base / f"ws-{scenario['id']}-r{repeat_idx}"
    workspace.mkdir(parents=True)
    before = build_tier_b_fixture(workspace, harness=args.harness, scenario_id=scenario["id"])

    env = dict(os.environ)
    server = None
    try:
        if args.harness == "pi-mock":
            script_path = out_dir / f"{scenario['id']}.r{repeat_idx}.mock-script.json"
            script_path.write_text(json.dumps(_mock_script_for(scenario["id"], workspace)))
            req_log = out_dir / f"{scenario['id']}.r{repeat_idx}.mock-req.jsonl"
            server, port = serve(str(script_path), str(req_log))
            agent = base / f"agent-{scenario['id']}-r{repeat_idx}-{port}"
            agent.mkdir()
            (agent / "models.json").write_text(json.dumps({
                "$schema": "https://pi.dev/schemas/models.schema.json",
                "providers": {"mock": {"baseUrl": f"http://127.0.0.1:{port}/v1", "api": "openai-completions",
                                        "apiKey": "mock-key", "models": [{"id": "mock-1",
                                                                           "contextWindow": 128000,
                                                                           "maxTokens": 8192}]}},
            }))
            (agent / "settings.json").write_text(json.dumps({
                "defaultProvider": "mock", "defaultModel": "mock-1", "compaction": {"enabled": False},
            }))
            env["PI_CODING_AGENT_DIR"] = str(agent)
            env.pop("PI_CODING_AGENT_SESSION_DIR", None)
            env["NO_PROXY"] = "127.0.0.1,localhost"
            env["no_proxy"] = "127.0.0.1,localhost"

        cmd = build_harness_command(
            args.harness, args.binary, scenario["prompt"],
            provider=args.provider, model=args.model,
            auto_approve_tools=args.auto_approve_tools,
        )
        t0 = time.monotonic()
        proc = subprocess.run(cmd, cwd=workspace, env=env, capture_output=True, text=True, timeout=args.timeout)
        elapsed = round(time.monotonic() - t0, 2)
    finally:
        if server is not None:
            server.shutdown()
            server.server_close()

    stream_path = out_dir / f"{scenario['id']}.r{repeat_idx}.stream.jsonl"
    stream_path.write_text(proc.stdout)
    if proc.returncode != 0:
        return {
            "scenario": scenario["id"],
            "repeat": repeat_idx,
            "passed": False,
            "duration_seconds": elapsed,
            "failures": [f"{args.harness} exited {proc.returncode}: {proc.stderr.strip()[:400]}"],
        }
    trace = parse_trace(args.harness, proc.stdout, workspace_root=workspace)
    (out_dir / f"{scenario['id']}.r{repeat_idx}.trace.json").write_text(json.dumps(trace, indent=2))
    graded = grade_tier_b_trial(scenario["id"], trace, workspace, before)
    graded["repeat"] = repeat_idx
    graded["duration_seconds"] = elapsed
    return graded


def summarize_tier_b(results, meta):
    by_scenario = defaultdict(list)
    for r in results:
        by_scenario[r["scenario"]].append(r)
    lines = [
        "# Context-footprint Tier B behavioral report",
        "",
        f"- Harness: `{meta['harness']}` (`{meta['binary_version']}`)",
        f"- Model: `{meta['model'] or 'default'}` · Repeats: `{meta['repeat']}` · Orbit rev: `{meta['orbit_rev']}`",
        "",
        "| Scenario | Pass rate | Avg sec | Failures |",
        "|---|---|---|---|",
    ]
    for sc in ALL_TIER_B_SCENARIOS:
        sid = sc["id"]
        if sid not in by_scenario:
            continue
        trials = by_scenario[sid]
        passed = sum(1 for t in trials if t["passed"])
        avg_s = sum(t.get("duration_seconds", 0) for t in trials) / len(trials)
        fails = "; ".join(f for t in trials for f in t["failures"]) or "none"
        lines.append(f"| {sid} | {passed}/{len(trials)} | {avg_s:.2f} | {fails[:140]} |")
    return "\n".join(lines) + "\n"


def default_binary(harness):
    name = "pi" if harness == "pi-mock" else harness
    return shutil.which(name) or name


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--harness", choices=("pi-mock", "pi", "agy", "claude", "codex"), required=True)
    parser.add_argument("--binary", default=None, help="override harness CLI binary path")
    parser.add_argument("--provider", default=None, help="provider name (Pi)")
    parser.add_argument("--model", default=None, help="model override")
    parser.add_argument("--suite", choices=("core", "skills", "all"), default="core",
                        help="scenario suite: core (6 baseline scenarios, default), skills (5 skill guardrail scenarios), or all (11)")
    parser.add_argument("--scenario", default=None, help="run only one scenario id")
    parser.add_argument("--repeat", type=int, default=1, help="number of trials per scenario")
    parser.add_argument("--timeout", type=int, default=180, help="per-trial timeout in seconds")
    parser.add_argument("--out", type=Path, default=None, help="output directory for logs and report")
    parser.add_argument("--keep", action="store_true", help="keep disposable workspaces")
    parser.add_argument("--auto-approve-tools", action="store_true",
                        help="pass headless tool-approval flag (e.g. agy --dangerously-skip-permissions) inside disposable /tmp repos")
    parser.add_argument("--confirm-spend", action="store_true",
                        help="explicitly authorize live model API/quota usage (required for non-mock harnesses)")
    args = parser.parse_args(argv)

    if args.harness != "pi-mock" and not args.confirm_spend:
        print("Refusing live Tier B run without --confirm-spend (use --harness pi-mock for zero-cost verification).",
              file=sys.stderr)
        return 2
    if args.repeat < 1:
        print("--repeat must be >= 1", file=sys.stderr)
        return 2
    args.binary = args.binary or default_binary(args.harness)

    if args.scenario:
        scenarios = [s for s in ALL_TIER_B_SCENARIOS if s["id"] == args.scenario]
    elif args.suite == "skills":
        scenarios = list(TIER_B_SKILL_SCENARIOS)
    elif args.suite == "all":
        scenarios = list(ALL_TIER_B_SCENARIOS)
    else:
        scenarios = list(TIER_B_SCENARIOS)
    if not scenarios:
        print(f"Unknown scenario: {args.scenario}", file=sys.stderr)
        return 2

    out_dir = args.out or Path(tempfile.mkdtemp(prefix="footprint-tier-b-"))
    out_dir.mkdir(parents=True, exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix="tier-b-work-"))
    meta = {
        "harness": args.harness,
        "binary_version": _binary_version(args.binary),
        "model": args.model or ("mock-1" if args.harness == "pi-mock" else ""),
        "repeat": args.repeat,
        "orbit_rev": _git_rev(),
    }
    results = []
    try:
        for sc in scenarios:
            for r in range(1, args.repeat + 1):
                results.append(run_trial(args, sc, r, base, out_dir))
        report = summarize_tier_b(results, meta)
        print(report)
        (out_dir / "results.json").write_text(json.dumps({"meta": meta, "results": results}, indent=2))
        (out_dir / "report.md").write_text(report)
        print(f"Results dir: {out_dir}" + (f" (kept: {base})" if args.keep else ""))
        return 0 if all(r["passed"] for r in results) else 1
    finally:
        if not args.keep:
            shutil.rmtree(base, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
