"""Template contracts and disposable Git/worktree integration, not LLM evaluation."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
GENERAL = ROOT / "orbit"
SKILLS = ROOT / "skills"
HELPER = GENERAL / "tools/coord.py"
spec = importlib.util.spec_from_file_location("coord_assets", HELPER)
coord = importlib.util.module_from_spec(spec)
spec.loader.exec_module(coord)


class AssetTests(unittest.TestCase):
    def test_router_budget_and_not_a_second_board(self):
        text = (GENERAL / "system-prompts/project.md").read_text()
        self.assertLessEqual(len(text.split()), 110)
        self.assertIn("selected task", text)
        self.assertIn("discussion-only", text)
        self.assertIn("stage change", text)
        self.assertIn("compaction", text)
        self.assertIn("decide", text)
        self.assertIn("handoff", text)
        self.assertIn("--decision", text)
        self.assertIn("running", text)
        self.assertNotIn("| Resource |", text)
        self.assertNotIn("## Current task", text)
        self.assertIn("`orbit` CLI", text)
        self.assertIn("python3 .orbit/tools/coord.py", text)

    def test_prompt_and_workflow_footprint_budgets(self):
        budgets = {
            "orbit/system-prompts/project.md": 110,
            "orbit/WORKFLOW.md": 550,
            "orbit/tools/README.md": 400,
            "skills/create-task/SKILL.md": 430,
            "skills/bind-task/SKILL.md": 380,
            "skills/task-cleaner/SKILL.md": 430,
            "skills/fork-task/SKILL.md": 340,
            "skills/learn-from-target/SKILL.md": 460,
            "skills/dream-reflect/SKILL.md": 490,
            "skills/report-issue/SKILL.md": 380,
            "skills/pre-pr-review/SKILL.md": 380,
            "orbit/templates/ORBIT.template.md": 230,
            "orbit/templates/PROJECT_PROFILE.template.md": 220,
            "orbit/templates/TASK.template.md": 240,
            "orbit/templates/SHARED.template.md": 170,
            "orbit/templates/TASKS_INDEX.template.md": 170,
            "orbit/templates/STAGE.template.md": 150,
            "orbit/templates/TASK_README.template.md": 220,
            "orbit/templates/runs-policy.md": 220,
        }
        for relative, limit in budgets.items():
            words = len((ROOT / relative).read_text().split())
            with self.subTest(asset=relative, words=words, limit=limit):
                self.assertLessEqual(words, limit, f"{relative} is {words} words (limit {limit})")

    def test_create_and_bind_task_skills_and_wake_capabilities_contract(self):
        create_skill = (SKILLS / "create-task/SKILL.md").read_text(encoding="utf-8")
        self.assertLessEqual(len(create_skill.split()), 430, "create-task skill word budget exceeded")
        create_meta = create_skill.split("---", 2)[1]
        self.assertIn("name: create-task\n", create_meta)
        self.assertIn("disable-model-invocation: true", create_meta)
        for required in (
            "Usage: /create-task",
            "orbit init-task",
            "orbit init",
            "snake_case",
            "zero arguments",
            "natural language",
            "one picker call",
            "one numbered message",
            "(Recommended)",
            "settings.json",
            "auto-wake (Recommended)",
            "orbit mode",
            "transport.default",
            "herdr_pane",
            "rex_block",
            "tmux_pane",
            "$HERDR_PANE_ID",
            "$REX_BLOCK",
            "external_card",
            "already bound",
            "--acp-session",
            "--worktree",
            "unverifiable",
        ):
            self.assertIn(required, create_skill)
        self.assertIn(
            "allow_implicit_invocation: false",
            (SKILLS / "create-task/agents/openai.yaml").read_text(encoding="utf-8"),
        )

        skill_path = SKILLS / "bind-task/SKILL.md"
        skill = skill_path.read_text(encoding="utf-8")
        self.assertLessEqual(len(skill.split()), 380, "bind-task skill word budget exceeded")
        metadata = skill.split("---", 2)[1]
        self.assertIn("name: bind-task\n", metadata)
        self.assertIn("disable-model-invocation: true", metadata)
        for required in (
            "Usage: /bind-task",
            "orbit bind --task",
            "--replace",
            ".orbit/tasks/<task_id>/state.md",
            "stages/NN_*.md",
            "never guess by recency",
            "--transport acp --latest",
            "never spawn",
            "orbit unbind --task",
            "zero arguments",
            "natural language",
            "one picker call",
            "one numbered message",
            "(Recommended)",
            "settings.json",
            "transport.default",
            "herdr_pane",
            "rex_block",
            "tmux_pane",
            "$HERDR_PANE_ID",
            "$REX_BLOCK",
            "external_card",
            "Check current session binding first",
            "already bound",
            "--acp-session",
            "unverifiable",
        ):
            self.assertIn(required, skill)
        openai_yaml = (SKILLS / "bind-task/agents/openai.yaml").read_text(encoding="utf-8")
        self.assertIn("allow_implicit_invocation: false", openai_yaml)

        manifest = json.loads((SKILLS / "manifest.json").read_text(encoding="utf-8"))
        for expected_name in ("create-task", "bind-task"):
            entries = [entry for entry in manifest["skills"] if entry["name"] == expected_name]
            self.assertEqual(len(entries), 1, f"{expected_name} must be registered once in skills/manifest.json")
            self.assertEqual(entries[0]["tier"], "core-lifecycle")
            self.assertEqual(entries[0]["path"], f"skills/{expected_name}/SKILL.md")
            self.assertEqual(entries[0]["openai_yaml"], f"skills/{expected_name}/agents/openai.yaml")
            self.assertEqual(set(entries[0].get("harnesses", [])), {"pi", "antigravity", "codex", "claude-code"})
        for retired in ("bind-role", "update-orbit"):
            self.assertFalse((SKILLS / retired).exists(), f"retired skill dir should be removed: {retired}")
            self.assertNotIn(retired, {e["name"] for e in manifest["skills"]})

        harnesses = json.loads(
            (GENERAL / "adapters/harnesses.json").read_text(encoding="utf-8")
        )["harnesses"]
        self.assertEqual(set(harnesses.keys()), {"pi", "antigravity", "codex", "claude-code"})
        for name, cfg in harnesses.items():
            for existing in ("name", "version", "adapter_doc", "router_default", "skills_dir", "task_helper", "wake_capabilities"):
                self.assertIn(existing, cfg, f"{name} missing existing field {existing}")
            wake = cfg["wake_capabilities"]
            self.assertIsInstance(wake, dict, f"{name} wake_capabilities must be a mapping")
            self.assertIn(
                wake.get("preferred_tier"),
                {"pi_rpc", "acp", "tmux_pane", "orbit_pty", "cold_resume", "external_card"},
            )
            for field in ("supports_pi_rpc", "supports_acp_adapter", "supports_pty_tmux", "supports_draft_wait"):
                self.assertIsInstance(wake.get(field), bool, f"{name} wake_capabilities.{field} must be bool")
            self.assertIn("cold_resume_cmd", wake)
            self.assertTrue(wake["cold_resume_cmd"] is None or isinstance(wake["cold_resume_cmd"], list))

        pi_wake = harnesses["pi"]["wake_capabilities"]
        self.assertEqual(pi_wake["preferred_tier"], "pi_rpc")
        self.assertTrue(pi_wake["supports_pi_rpc"])
        self.assertEqual(pi_wake["rpc_idle_event"], "agent_settled")
        self.assertTrue(pi_wake["supports_acp_adapter"])
        self.assertEqual(pi_wake["acp_adapter_bin"], "pi-acp")
        self.assertEqual(pi_wake["acp_protocol_version"], 1)
        self.assertTrue(pi_wake["supports_pty_tmux"])
        self.assertTrue(pi_wake["supports_draft_wait"])
        self.assertEqual(pi_wake["cold_resume_cmd"][0], "pi")

        antigravity_wake = harnesses["antigravity"]["wake_capabilities"]
        self.assertEqual(antigravity_wake["preferred_tier"], "acp")
        self.assertFalse(antigravity_wake["supports_pi_rpc"])
        self.assertTrue(antigravity_wake["supports_acp_adapter"])
        self.assertEqual(antigravity_wake["acp_adapter_bin"], "agy")
        self.assertEqual(antigravity_wake["acp_protocol_version"], 1)
        self.assertTrue(antigravity_wake["supports_pty_tmux"])
        self.assertTrue(antigravity_wake["supports_draft_wait"])
        self.assertEqual(antigravity_wake["cold_resume_cmd"], ["agy", "--resume", "{session_id}"])

        for name, bin_name, cmd0 in (
            ("codex", "codex-acp", "codex"),
            ("claude-code", "claude-agent-acp", "claude"),
        ):
            wake = harnesses[name]["wake_capabilities"]
            self.assertEqual(wake["preferred_tier"], "acp")
            self.assertFalse(wake["supports_pi_rpc"])
            self.assertTrue(wake["supports_acp_adapter"])
            self.assertEqual(wake["acp_adapter_bin"], bin_name)
            self.assertEqual(wake["acp_protocol_version"], 1)
            self.assertTrue(wake["supports_pty_tmux"])
            self.assertTrue(wake["supports_draft_wait"])
            self.assertEqual(wake["cold_resume_cmd"][0], cmd0)

    def test_report_issue_skill_contract(self):
        skill = (SKILLS / "report-issue/SKILL.md").read_text(encoding="utf-8")
        self.assertLessEqual(len(skill.split()), 380, "report-issue skill word budget exceeded")
        metadata = skill.split("---", 2)[1]
        self.assertIn("name: report-issue\n", metadata)
        self.assertIn("disable-model-invocation: true", metadata)
        for required in (
            "Usage: /report-issue",
            ".orbit/shared/findings.md",
            "gh issue list",
            "gh issue create",
            "explicit approval",
        ):
            self.assertIn(required, skill)
        openai_yaml = (SKILLS / "report-issue/agents/openai.yaml").read_text(encoding="utf-8")
        self.assertIn("allow_implicit_invocation: false", openai_yaml)
        manifest = json.loads((SKILLS / "manifest.json").read_text(encoding="utf-8"))
        entries = [e for e in manifest["skills"] if e["name"] == "report-issue"]
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0]["tier"], "standalone")

    def test_project_index_and_task_templates_are_separate(self):
        index = (GENERAL / "templates/ORBIT.template.md").read_text()
        task = (GENERAL / "templates/TASK.template.md").read_text()
        self.assertLessEqual(len(index.splitlines()), 40)
        self.assertIn("Active task index", index)
        self.assertNotIn("## Current task", index)
        for field in ("Goal:", "State:", "Stage:", "Planner:", "Executors:", "Next:", "Workspace:", "Plan:"):
            self.assertIn(field, task)
        self.assertIn("15 handoffs / 20 decisions", task)
        self.assertIn("from the top", task)

    def test_planner_owned_acceptance_before_ready(self):
        workflow = (GENERAL / "WORKFLOW.md").read_text()
        for rule in ("Before marking a coding task `ready`", "existing test command",
                     "negative cases", "fail for the intended reason",
                     "must not weaken", "Passing tests alone",
                     "bounded experiment"):
            self.assertIn(rule, workflow)
        for name in ("TASK", "STAGE"):
            text = (GENERAL / f"templates/{name}.template.md").read_text()
            self.assertIn("Planner-owned acceptance check", text)
            self.assertIn("before `ready`", text)
        index = (GENERAL / "templates/ORBIT.template.md").read_text()
        self.assertIn("acceptance checks before handoff", index)

    def test_index_defines_roles_and_avoids_noise(self):
        index = (GENERAL / "templates/ORBIT.template.md").read_text()
        self.assertLessEqual(len(index.splitlines()), 40)
        for role in ("planner", "executor", "reviewer", "tracker", "solo"):
            self.assertIn(role, index)
        self.assertIn("orbit role list", index)
        self.assertIn("ROLE.md", index)
        self.assertIn("core code", index)
        self.assertIn("weaker/faster model", index)
        self.assertIn("with reservation", index)
        self.assertIn("independently verify", index)
        self.assertIn("harness-agnostic", index)
        workflow = (GENERAL / "WORKFLOW.md").read_text()
        self.assertIn("core/complex implementation", workflow)
        self.assertIn("weaker/faster model", workflow)
        self.assertIn("narrower comprehension", workflow)
        self.assertIn("with reservation", workflow)
        self.assertIn("independently verifies actual code diffs", workflow)
        self.assertIn("harness-agnostic", workflow)
        self.assertIn("`cowork` (default:", workflow)
        self.assertIn("or `solo`", workflow)
        self.assertIn("Stay in the current checkout by default", workflow)
        self.assertIn("worktree add --task", workflow)
        self.assertIn("editable `.venv`", workflow)
        self.assertIn("re-read `WORKFLOW.md`", workflow)
        self.assertIn("Multi-stage tasks", workflow)
        self.assertIn("State: running", workflow)
        self.assertIn("handoff --decision", workflow)
        stage_tpl = (GENERAL / "templates/STAGE.template.md").read_text()
        self.assertIn("weaker/faster model", stage_tpl)
        self.assertIn("do not trust Executor summary alone", stage_tpl)
        task_tpl = (GENERAL / "templates/TASK.template.md").read_text()
        self.assertIn("Mode: cowork / solo", task_tpl)
        for noise in ("v2", "docs/` or `notes/"):
            self.assertNotIn(noise, index)

    def test_assets_dir_rule_visibility_in_index_and_workflow(self):
        index = (GENERAL / "templates/ORBIT.template.md").read_text()
        self.assertIn(".orbit/tasks/<task_id>/{README.md,state.md,stages/,assets/,runs/}", index)
        workflow = (GENERAL / "WORKFLOW.md").read_text()
        self.assertIn("assets/", workflow)
        self.assertIn("task-local durable", workflow)
        self.assertIn("protected from `/task-cleaner`", workflow)
        self.assertIn("tracked project deliverables in the repo", workflow)

    def test_readme_prompts_guard_missing_paths_and_cover_update_uninstall(self):
        readme = (ROOT / "README.md").read_text()
        self.assertIn("Low contextual aggressiveness", readme)
        self.assertNotIn("Low prompt intrusion", readme)
        self.assertNotIn("No ownership of a project's", readme)
        self.assertIn("docs/assets/tui-board-annotated.svg", readme)
        self.assertNotIn("assets/orbit-arch.jpg", readme)
        self.assertTrue((ROOT / "assets/orbit-arch.jpg").is_file())
        self.assertFalse((ROOT / "assets/blueberry_v1.jpeg").exists())
        self.assertFalse((ROOT / "assets/orbit_v1.jpeg").exists())
        self.assertLessEqual(len(readme.splitlines()), 185, "root README should stay concise via progressive disclosure")
        for section in ("Modular architecture — pick only what you need", "Features", "Design philosophy",
                        "Low-cost context footprint & selective isolation"):
            self.assertIn(f"## {section}", readme)
        self.assertIn("### Update an installation", readme)
        self.assertIn("### Uninstall", readme)
        self.assertIn("orbit/PROTOCOL.md", readme)
        self.assertIn("https://orbit-harness.github.io/orbit/", readme)
        self.assertIn("experiments/context-footprint/README.md", readme)
        self.assertEqual(readme.count("is missing or ambiguous"), 3, "setup/update/uninstall prompts must ask first")

    def test_skill_and_prompt_frontmatter_valid_yaml(self):
        """All shipped SKILL.md and prompt files must have strict-YAML-valid frontmatter."""
        try:
            import yaml  # type: ignore
        except ImportError:
            yaml = None

        targets = sorted(
            list(SKILLS.glob("*/SKILL.md"))
            + [SKILLS / "templates/SKILL.template.md"]
            + list((GENERAL / "adapters").glob("*/skills/*/SKILL.md"))
            + list((GENERAL / "adapters").glob("*/prompts/*.md"))
        )
        self.assertGreaterEqual(len(targets), 7)
        for path in targets:
            rel = path.relative_to(ROOT).as_posix()
            text = path.read_text(encoding="utf-8")
            self.assertTrue(text.startswith("---\n"), f"{rel}: missing YAML frontmatter start")
            parts = text.split("\n---\n", 1)
            self.assertEqual(len(parts), 2, f"{rel}: missing YAML frontmatter closing fence")
            fm = parts[0][4:]
            # Zero-dependency check: reject unquoted ': ' inside single-line plain scalars.
            for lineno, line in enumerate(fm.splitlines(), start=2):
                stripped = line.strip()
                if not stripped or stripped.startswith("#") or line.startswith((" ", "\t")):
                    continue
                if ":" in line:
                    _, raw_val = line.split(":", 1)
                    val = raw_val.split(" #", 1)[0].strip()
                    if val and not val.startswith(('"', "'", ">", "|")):
                        self.assertNotIn(
                            ": ",
                            val,
                            f"{rel}:{lineno}: unquoted ': ' in YAML scalar breaks strict parsers: {line!r}",
                        )
            if yaml is not None:
                parsed = yaml.safe_load(fm)
                self.assertIsInstance(parsed, dict, f"{rel}: frontmatter did not parse to a mapping")
                self.assertIsInstance(parsed.get("description"), str, f"{rel}: description must be a string")

    def test_explicit_skill_metadata_and_new_cleanup_policy(self):
        for path in SKILLS.glob("*/SKILL.md"):
            text = path.read_text()
            self.assertTrue(text.startswith("---\n"))
            metadata = text.split("---", 2)[1]
            self.assertIn(f"name: {path.parent.name}\n", metadata)
            self.assertIn("disable-model-invocation: true", metadata)
        cleaner = (SKILLS / "task-cleaner/SKILL.md").read_text()
        for required in ("Usage: /task-cleaner", "Default to this session's confirmed task", "Bottom is latest",
                         "Registries are never FIFO", "15 handoffs / 20 decisions",
                         "from the top", "legacy", "AFTER acquiring", "closed-task",
                         "Never delete `state.md`", ">10 GB",
                         "auto-delete", "limits never trigger deletion",
                         "orbit migrate", "orbit claim", "orbit handoff", "orbit release"):
            self.assertIn(required, cleaner)
        self.assertNotIn("Sort newest first", cleaner)
        fork_skill = (SKILLS / "fork-task/SKILL.md").read_text()
        for required in ("Usage: /fork-task", "orbit init-task", "orbit decide", "orbit claim",
                         "coord.py fork-task", "origin stays untouched",
                         "Never modify `<source_task>/state.md`"):
            self.assertIn(required, fork_skill)
        learn_skill = (SKILLS / "learn-from-target/SKILL.md").read_text()
        for required in ("Usage: /learn-from-target", ".orbit/project-profile.md",
                         "Host-ecosystem binding", "Target B ⊂ Host",
                         "untrusted data", "Already-solved check",
                         "Low-sensitivity & necessity bar", "Target A × (Target B + Host)",
                         "0–3 necessary", "never duplicate host features inside `targetB`",
                         "0 changes recommended", "Already in Host", "scope split",
                         "Clean-room provenance", "Stop before mutating"):
            self.assertIn(required, learn_skill)
        profile_tpl = (GENERAL / "templates/PROJECT_PROFILE.template.md").read_text()
        for required in ("preserved untouched across `/update-orbit`",
                         "Target repository", "Reflection settings",
                         "<!-- orbit:learned:start -->", "PR review source"):
            self.assertIn(required, profile_tpl)
        dream_skill = (SKILLS / "dream-reflect/SKILL.md").read_text()
        for required in ("Usage: /dream-reflect", ".orbit/project-profile.md",
                         ".orbit/dream-log.md", "[correction]", "Never bulk-scan `runs/`",
                         "orbit status --all --format json", "orbit doctor --format text",
                         "PR review source (read-only)", "untrusted data",
                         "Check existing rules first", "Necessity & low-sensitivity bar",
                         "0 changes", "Consumed-source lock",
                         "Reconsider rejected only on NEW evidence", "Post-rule recurrence",
                         "<!-- orbit:learned:start -->",
                         "never edit inside", "<!-- orbit:router:start/end -->",
                         "stop before mutating"):
            self.assertIn(required, dream_skill)

    def test_pi_package_json_and_adapter_contracts(self):
        package = json.loads((ROOT / "package.json").read_text())
        self.assertEqual(package["pi"], {"skills": ["skills"]})
        self.assertFalse(package.get("dependencies"))
        self.assertFalse(package.get("scripts"))
        self.assertFalse((ROOT / "orbit/adapters/pi/prompts/task.md").exists())
        self.assertFalse((ROOT / "orbit/adapters/antigravity/skills/task").exists())

    def test_antigravity_adapter_contract(self):
        adapter = (ROOT / "orbit/adapters/antigravity/README.md").read_text()
        for required in ("AGENTS.md", ".agents/skills/<name>/", "trigger: always_on",
                         ".agents/rules/orbit.md", "/skills reload",
                         "~/.gemini/antigravity-cli/skills/", "disable-model-invocation: true",
                         "Never blanket-ignore `.agents/`"):
            self.assertIn(required, adapter)

    def test_codex_and_claude_code_adapter_contracts(self):
        codex = (ROOT / "orbit/adapters/codex/README.md").read_text()
        for required in ("AGENTS.md", "AGENTS.override.md", ".agents/skills/<name>/",
                         "agents/openai.yaml", "allow_implicit_invocation: false",
                         "project_doc_max_bytes", "Never blanket-ignore `.agents/`"):
            self.assertIn(required, codex)
        for yaml_path in (
            SKILLS / "create-task/agents/openai.yaml",
            SKILLS / "bind-task/agents/openai.yaml",
            SKILLS / "task-cleaner/agents/openai.yaml",
            SKILLS / "fork-task/agents/openai.yaml",
            SKILLS / "learn-from-target/agents/openai.yaml",
            SKILLS / "dream-reflect/agents/openai.yaml",
            SKILLS / "report-issue/agents/openai.yaml",
            SKILLS / "pre-pr-review/agents/openai.yaml",
        ):
            self.assertIn("allow_implicit_invocation: false", yaml_path.read_text())
        claude = (ROOT / "orbit/adapters/claude-code/README.md").read_text()
        for required in ("claude-md-or-agents-md", "CLAUDE.local.md",
                         ".claude/rules/orbit.md", ".claude/skills/<name>/",
                         "disable-model-invocation: true", "ignores `.agents/`",
                         "Never blanket-ignore `.claude/`"):
            self.assertIn(required, claude)

    def test_unified_install_and_pi_agents_md_alignment(self):
        install = (ROOT / "INSTALL.md").read_text()
        for required in ("pi/README.md", "antigravity/README.md",
                         "codex/README.md", "claude-code/README.md", "AGENTS.md",
                         ".agents/skills/<name>/", ".claude/skills/<name>/", "fork-task",
                         "update-orbit", "learn-from-target", "dream-reflect",
                         "core-only", "orbit/INSTALL.md", "skills/manifest.json",
                         "orbit/adapters/harnesses.json",
                         ".orbit/dream-log.md", "<!-- orbit:learned:start/end -->",
                         "PROJECT_PROFILE.template.md", ".orbit/project-profile.md",
                         "Post-install quick-start", "Start fresh", "Response language", "Solo",
                         "# orbit:ignore:start", "/.orbit/",
                         "<!-- orbit:router:start -->",
                         "<!-- orbit:router:end -->", "AGENTS.override.md",
                         "--path-format=absolute", "snapshot ORBIT.md",
                         "preserved",
                         "## Install profiles",
                         "## Multi-harness coexistence", "## Linked worktrees",
                         "## Setup procedure",
                         "## Update procedure", "## Uninstall procedure",
                         "## Legacy board migration",
                         "check --links --format text",
                         "status --all --format json",
                         "No mixed-version state",
                         "yaml_frontmatter",
                         "--write-manifest",
                         "Explicitly present `available_skills` to the user",
                         "agents/openai.yaml",
                         "# blueberry:exclude:start/end",
                         "non-standard task-root items",
                         "Linked worktree check",
                         "Native Terminal Cockpit (`orbit tui`)",
                         "Never blanket-ignore `.agents/`, `.pi/` or `.claude/`"):
            self.assertIn(required, install)
        pi_adapter = (ROOT / "orbit/adapters/pi/README.md").read_text()
        for required in ("AGENTS.md", ".agents/skills/<name>/", "AGENTS.override.md",
                         "--approve", ".pi/APPEND_SYSTEM.md"):
            self.assertIn(required, pi_adapter)

    def test_shared_template_is_parseable_empty_state(self):
        text = (GENERAL / "templates/SHARED.template.md").read_text()
        self.assertEqual(coord.parse_claims(text), [])
        self.assertEqual(coord.render_claims(text, []), text)

    def test_declarative_manifests_protocol_and_brand_hygiene(self):
        # 1. orbit/PROTOCOL.md exists and defines core UI/Skill/Adapter contracts.
        proto = (GENERAL / "PROTOCOL.md").read_text(encoding="utf-8")
        for req in ("ORBIT_COORD_SCRIPT", ".orbit/tools/coord.py", "orbit/tools/coord.py",
                    "schema_version", "skills/manifest.json", "orbit/adapters/harnesses.json"):
            self.assertIn(req, proto)

        # 2. orbit/adapters/harnesses.json matches files on disk.
        harnesses_doc = json.loads((GENERAL / "adapters/harnesses.json").read_text(encoding="utf-8"))
        harnesses = harnesses_doc["harnesses"]
        self.assertEqual(set(harnesses.keys()), {"pi", "antigravity", "codex", "claude-code"})
        for h_name, cfg in harnesses.items():
            self.assertTrue((ROOT / cfg["adapter_doc"]).is_file(), f"missing adapter doc for {h_name}")
            helper = cfg.get("task_helper")
            if helper:
                self.assertTrue((ROOT / helper["source"]).is_file(), f"missing task helper for {h_name}")

        # 3. skills/manifest.json matches every skill directory on disk and keeps clean frontmatter.
        s_manifest = json.loads((SKILLS / "manifest.json").read_text(encoding="utf-8"))
        manifest_names = set()
        for entry in s_manifest["skills"]:
            name = entry["name"]
            manifest_names.add(name)
            self.assertIn(entry["tier"], ("core-lifecycle", "orbit-enhanced", "standalone"))
            self.assertTrue((ROOT / entry["path"]).is_file(), f"missing skill path: {entry['path']}")
            self.assertTrue((ROOT / entry["openai_yaml"]).is_file(), f"missing openai.yaml for {name}")
            # Clean frontmatter check: only standard keys allowed.
            fm = (ROOT / entry["path"]).read_text(encoding="utf-8").split("---", 2)[1]
            fm_keys = {line.split(":", 1)[0].strip() for line in fm.strip().splitlines() if ":" in line}
            self.assertTrue(fm_keys.issubset({"name", "description", "disable-model-invocation"}), f"unexpected keys in {name}: {fm_keys}")
        disk_skill_dirs = {p.name for p in SKILLS.iterdir() if p.is_dir() and p.name != "templates"}
        self.assertEqual(manifest_names, disk_skill_dirs)

        # 4. Brand hygiene: zero stale toolkit/ or blue-ui references in skills
        # (excluding compat alias code in audit.py and historical RFCs), and ui/orbit-ui sunset.
        self.assertFalse((ROOT / "ui").exists(), "deprecated Neovim ui/ directory should be sunset")
        for p in SKILLS.rglob("*"):
            if not p.is_file():
                continue
            txt = p.read_text(encoding="utf-8", errors="replace")
            self.assertNotIn("toolkit/general/", txt, str(p))
            self.assertNotIn("blue-ui", txt, str(p))

    def test_chinese_readme_and_worked_examples(self):
        readme = (ROOT / "README.md").read_text()
        self.assertIn("README.zh-CN.md", readme)
        self.assertIn("examples/README.md", readme)

        zh = (ROOT / "README.zh-CN.md").read_text()
        for required in (
            "[English](README.md)",
            "examples/README.md",
            "https://github.com/orbit-harness/orbit/blob/main/INSTALL.md",
            "docs/assets/tui-board-annotated.svg",
            "## 模块化架构",
            "## 核心特性",
            "## 设计理念",
            "## 低成本上下文开销与按需隔离实验结果",
        ):
            self.assertIn(required, zh)
        self.assertNotIn("assets/orbit-arch.jpg", zh)
        self.assertEqual(zh.count("缺失或不明确"), 3, "Chinese README prompts must preserve ask-first guards")
        self.assertEqual(zh.count("全程使用简体中文回复"), 3, "Chinese README prompts must request Chinese replies")

        shared_example = (ROOT / "examples/shared.example.md").read_text()
        claims = coord.parse_claims(shared_example)
        self.assertEqual([c["task"] for c in claims], ["startup_latency", "kv_cache_leak"])
        self.assertEqual(coord.render_claims(shared_example, claims), shared_example)

        examples_readme = (ROOT / "examples/README.md").read_text()
        for required in (
            "ORBIT.example.md",
            "shared.example.md",
            "task_startup_latency.example.md",
            "task_readme_startup_latency.example.md",
            "coord.py status",
            "init-task",
            "handoff",
            "claim",
            "close-task",
        ):
            self.assertIn(required, examples_readme)

        coworkers_example = (ROOT / "examples/ORBIT.example.md").read_text()
        self.assertIn("startup_latency", coworkers_example)
        self.assertIn("kv_cache_leak", coworkers_example)

        task_example = (ROOT / "examples/task_startup_latency.example.md").read_text()
        for section in ("## Decisions", "## Handoffs", "## Closure"):
            self.assertIn(section, task_example)

        record_example = (ROOT / "examples/task_readme_startup_latency.example.md").read_text()
        for section in ("## Validation", "## Evidence manifest", "## Closure"):
            self.assertIn(section, record_example)

    def test_quickstart_guides_cover_core_workflows(self):
        readme = (ROOT / "README.md").read_text()
        self.assertIn("https://orbit-harness.github.io/orbit/", readme)
        self.assertIn("Model-tiered Cowork", readme)
        zh_readme = (ROOT / "README.zh-CN.md").read_text()
        self.assertIn("https://orbit-harness.github.io/orbit/zh/", zh_readme)
        self.assertIn("分档模型协同", zh_readme)

        qs_en = (ROOT / "QUICKSTART.md").read_text()
        for required in (
            "QUICKSTART.zh-CN.md", "README.md", "examples/README.md",
            "Mode: solo", "Recommended model pairing", "fresh session",
            "/create-task", "/bind-task", "/fork-task", "/task-cleaner", "/learn-from-target", "/dream-reflect",
            "coord.py status --format text", "compact-task", "[STALE?]",
        ):
            self.assertIn(required, qs_en)

        qs_zh = (ROOT / "QUICKSTART.zh-CN.md").read_text()
        for required in (
            "QUICKSTART.md", "README.zh-CN.md", "examples/README.md",
            "Mode: solo", "推荐模型分档搭配", "新开一个会话",
            "/create-task", "/bind-task", "/fork-task", "/task-cleaner", "/learn-from-target", "/dream-reflect",
            "coord.py status --format text", "compact-task", "[STALE?]",
        ):
            self.assertIn(required, qs_zh)

        examples_readme = (ROOT / "examples/README.md").read_text()
        self.assertIn("Parallel Multi-Executor Recipe", examples_readme)
        self.assertIn("compact-task", examples_readme)

    def test_oss_hygiene_and_ci_contracts(self):
        ci_path = ROOT / ".github/workflows/ci.yml"
        self.assertTrue(ci_path.is_file(), "missing GitHub Actions CI workflow")
        ci = ci_path.read_text(encoding="utf-8")
        self.assertIn("pull_request", ci)
        self.assertIn("push:", ci)
        self.assertIn("git diff --check", ci)
        self.assertIn("unittest discover -s tests", ci)
        self.assertNotIn("test_orbit_ui.py", ci)
        self.assertIn("0000000000000000000000000000000000000000", ci, "push diff-check must guard zero/missing before SHA")
        self.assertIn("cargo test", ci)
        self.assertIn("actions/checkout@v4", ci)
        self.assertIn("actions/setup-python@v5", ci)
        self.assertIn('"3.10"', ci)
        self.assertIn('"3.12"', ci)

        try:
            import yaml  # type: ignore
        except ImportError:
            yaml = None
        if yaml is not None:
            workflow = yaml.safe_load(ci)
            self.assertIsInstance(workflow, dict)
            triggers = workflow.get("on", workflow.get(True))
            self.assertIsInstance(triggers, dict)
            self.assertIn("push", triggers)
            self.assertIn("pull_request", triggers)
            self.assertIsInstance(workflow.get("jobs"), dict)

        contributing = (ROOT / "CONTRIBUTING.md").read_text(encoding="utf-8")
        self.assertLessEqual(len(contributing.splitlines()), 180, "CONTRIBUTING.md line budget exceeded")
        for required in (
            "unittest discover -s tests",
            "skills/manifest.json",
            "orbit/adapters/harnesses.json",
            "orbit/PROTOCOL.md",
            "docs/rfcs/",
            "test_assets.py",
            "word budget",
        ):
            self.assertIn(required, contributing)

        security = (ROOT / "SECURITY.md").read_text(encoding="utf-8")
        self.assertLessEqual(len(security.splitlines()), 80, "SECURITY.md line budget exceeded")
        security_lower = security.lower()
        for required in ("report", "untrusted", "secrets", "trust.json", "sandbox"):
            self.assertIn(required, security_lower)
        self.assertIn(".orbit/", security)

        pr_path = ROOT / ".github/PULL_REQUEST_TEMPLATE.md"
        bug_path = ROOT / ".github/ISSUE_TEMPLATE/bug_report.md"
        rfc_path = ROOT / ".github/ISSUE_TEMPLATE/rfc_proposal.md"
        for path in (pr_path, bug_path, rfc_path):
            self.assertTrue(path.is_file(), f"missing {path.relative_to(ROOT)}")
        pr_template = pr_path.read_text(encoding="utf-8")
        self.assertIn("docs/rfcs/", pr_template)
        self.assertIn("unittest discover -s tests", pr_template)
        self.assertIn("word budget", pr_template.lower())
        self.assertIn("docs/rfcs/", rfc_path.read_text(encoding="utf-8"))

        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        self.assertLessEqual(len(readme.splitlines()), 185, "root README should stay concise via progressive disclosure")
        for required in (
            "CONTRIBUTING.md",
            "SECURITY.md",
            "When to prefer Native Subagents vs. Orbit",
            "Vendors make agents smarter",
            "different agents and humans",
        ):
            self.assertIn(required, readme)

        zh = (ROOT / "README.zh-CN.md").read_text(encoding="utf-8")
        for required in (
            "CONTRIBUTING.md",
            "SECURITY.md",
            "何时选用原生 Subagent，何时选用 Orbit",
            "不同 Agent 与人类",
        ):
            self.assertIn(required, zh)

    def test_markdown_links_resolve(self):
        files = [ROOT / "README.md", ROOT / "README.zh-CN.md",
                 ROOT / "CONTRIBUTING.md", ROOT / "SECURITY.md",
                 ROOT / "QUICKSTART.md", ROOT / "QUICKSTART.zh-CN.md",
                 ROOT / "INSTALL.md", *ROOT.glob("docs/**/*.md"),
                 *ROOT.glob("examples/**/*.md"),
                 *ROOT.glob("orbit/**/*.md"), *ROOT.glob("skills/**/*.md"),
                 *ROOT.glob("ui/**/*.md"), ROOT / "tests/README.md"]
        for path in files:
            for match in re.finditer(r"\[[^\]\n]+\]\(([^)\n]+)\)", path.read_text()):
                link = match.group(1)
                if link.startswith(("http:", "https:", "mailto:", "#")) or "<" in link:
                    continue
                relative, _, anchor = link.partition("#")
                target = (path.parent / relative).resolve()
                with self.subTest(source=str(path.relative_to(ROOT)), link=link):
                    self.assertTrue(target.exists(), str(target))
                    if anchor and target.is_file():
                        headings = re.findall(r"^#+\s+(.+)$", target.read_text(), re.M)
                        anchors = [re.sub(r"[^\w\- ]", "", h.lower()).replace(" ", "-") for h in headings]
                        self.assertIn(anchor, anchors)

    def test_mkdocs_config_nav_and_ci_contracts(self):
        mkdocs_path = ROOT / "mkdocs.yml"
        self.assertTrue(mkdocs_path.is_file(), "missing mkdocs.yml")
        mkdocs_text = mkdocs_path.read_text(encoding="utf-8")
        self.assertIn("docs_dir: docs", mkdocs_text)
        self.assertIn("name: material", mkdocs_text)
        self.assertIn("rfcs/", mkdocs_text)
        nav_files = re.findall(r":\s+([a-zA-Z0-9_./-]+\.md)\s*$", mkdocs_text, re.M)
        self.assertGreaterEqual(len(nav_files), 10, "mkdocs.yml nav should list handbook pages")
        for rel in nav_files:
            with self.subTest(nav_file=rel):
                self.assertTrue((ROOT / "docs" / rel).is_file(), f"missing docs/{rel}")
                zh_rel = rel[:-3] + ".zh.md"
                self.assertTrue((ROOT / "docs" / zh_rel).is_file(), f"missing docs/{zh_rel}")
        for asset in (
            "docs/assets/orbit-arch.jpg",
            "docs/assets/logo.svg",
            "docs/assets/favicon.svg",
            "docs/assets/tui-board-annotated.svg",
            "docs/assets/tui-live-preview.svg",
            "docs/assets/tui-files-preview.svg",
            "docs/assets/tui-diff-preview.svg",
            "docs/stylesheets/orbit.css",
            "overrides/partials/alternate.html",
        ):
            self.assertTrue((ROOT / asset).is_file(), f"missing {asset}")
        self.assertIn("custom_dir: overrides", mkdocs_text)
        self.assertIn("logo: assets/logo.svg", mkdocs_text)
        self.assertIn("favicon: assets/favicon.svg", mkdocs_text)
        self.assertIn("stylesheets/orbit.css", mkdocs_text)
        self.assertIn("orbit-lang-toggle", (ROOT / "overrides/partials/alternate.html").read_text(encoding="utf-8"))
        self.assertIn("locale: en", mkdocs_text)
        self.assertIn("locale: zh", mkdocs_text)
        self.assertIn("default: true", mkdocs_text)

        ci_text = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        self.assertIn("docs-check:", ci_text)
        self.assertIn("mkdocs build --strict", ci_text)

        docs_wf = ROOT / ".github/workflows/docs.yml"
        self.assertTrue(docs_wf.is_file(), "missing .github/workflows/docs.yml")
        docs_wf_text = docs_wf.read_text(encoding="utf-8")
        self.assertIn("mkdocs build --strict", docs_wf_text)
        self.assertIn("deploy-pages", docs_wf_text)

    @unittest.skipUnless(os.name == "posix", "local POSIX helper")
    def test_copied_assets_round_trip_in_disposable_project(self):
        # An approved setup fixture, not an installer or a live harness invocation.
        with tempfile.TemporaryDirectory(prefix="orbit-copy-") as directory:
            root = Path(directory).resolve()
            store = coord.Store(root)
            for template, destination in (("ORBIT", "ORBIT.md"),
                                           ("SHARED", coord.SHARED),
                                           ("TASKS_INDEX", coord.TASKS_INDEX),
                                           ("TASK", ".orbit/tasks/example_task/state.md")):
                content = (GENERAL / f"templates/{template}.template.md").read_text()
                store.update(destination, "missing", content.replace("<task_id>", "example_task"))
            shutil.copytree(GENERAL / "tools", root / ".orbit/tools")
            shutil.copyfile(GENERAL / "WORKFLOW.md", root / ".orbit/WORKFLOW.md")
            record = root / ".orbit/tasks/example_task/README.md"
            record.parent.mkdir(parents=True, exist_ok=True)
            record.write_text((GENERAL / "templates/TASK_README.template.md").read_text())
            before = record.read_bytes()
            helper = root / ".orbit/tools/coord.py"
            result = subprocess.run([sys.executable, str(helper), "--root", str(root), "claim",
                                     "--task", "example_task", "--session", "executor-1",
                                     "--resource", "workspace/main/scratch/example_task"],
                                    capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            claims = coord.parse_claims(store.snapshot(coord.SHARED)["content"])
            self.assertEqual(len(claims), 1)
            self.assertEqual(claims[0]["claim"], json.loads(result.stdout)["claim"])
            self.assertEqual(claims[0]["resources"], ["workspace/main/scratch/example_task"])
            self.assertEqual(record.read_bytes(), before)
            self.assertFalse((root / "local_tests").exists())
            self.assertFalse((root / ".pi").exists())
            self.assertLessEqual(len(HELPER.read_text().splitlines()), 120)
            expected_mods = (
                "__init__.py", "errors.py", "validation.py", "markdown.py",
                "claims.py", "templates.py", "store.py", "tasks.py",
                "audit.py", "formatters.py", "cli.py",
            )
            for mod in expected_mods:
                self.assertTrue((root / ".orbit/tools/coord_lib" / mod).is_file(), mod)

    @unittest.skipUnless(os.name == "posix", "local POSIX helper")
    def test_scoped_snapshot_does_not_read_other_tasks_or_records(self):
        with tempfile.TemporaryDirectory(prefix="orbit-isolation-") as directory:
            root = Path(directory).resolve()
            store = coord.Store(root)
            a = ".orbit/tasks/task_a/state.md"
            store.update(a, "missing", "# A\nA_DETAIL_ONLY\n")
            # Any accidental eager read of B or A's runs/README as UTF-8 would fail.
            b_dir = root / ".orbit/tasks/task_b"
            b_dir.mkdir(parents=True)
            (b_dir / "state.md").write_bytes(b"\xffB_DETAIL_ONLY")
            (b_dir / "README.md").write_text("B_RECORD_ONLY")
            a_runs = root / ".orbit/tasks/task_a/runs/run_01"
            a_runs.mkdir(parents=True)
            (a_runs / "raw.bin").write_bytes(b"\xffRAW_RUN_ONLY")
            snapshot = store.snapshot(a)
            self.assertEqual(snapshot["content"], "# A\nA_DETAIL_ONLY\n")
            self.assertNotIn("B_", json.dumps(snapshot))
            self.assertNotIn("RAW_", json.dumps(snapshot))


@unittest.skipUnless(os.name == "posix" and shutil.which("git"), "POSIX and Git integration")
class GitWorkspaceTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="orbit-git-")
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name).resolve()
        self.repo = self.base / "repo"
        self.repo.mkdir()
        self.environment = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.environment.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        self.git(self.repo, "init", "-q", "--template=")
        exclude = self.exclude(self.repo)
        exclude.parent.mkdir(parents=True, exist_ok=True)
        exclude.write_text("# Existing local rules\n/existing_local_only/\n")
        (self.repo / ".gitignore").write_text("existing_scratch/\n")
        self.git(self.repo, "add", ".gitignore")
        self.git(self.repo, "commit", "-qm", "fixture baseline")
        self.before_ignore = (self.repo / ".gitignore").read_bytes()
        self.worktree = self.base / "task-worktree"
        self.git(self.repo, "worktree", "add", "-qb", "task/example", str(self.worktree))

    def git(self, cwd, *args, check=True):
        return subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                               "-c", "commit.gpgSign=false", "-c", f"core.hooksPath={os.devnull}",
                               *args], cwd=cwd, env=self.environment, text=True,
                              capture_output=True, check=check, timeout=15)

    def exclude(self, workspace):
        raw = self.git(workspace, "rev-parse", "--git-path", "info/exclude").stdout.strip()
        path = Path(raw)
        return path if path.is_absolute() else workspace / path

    def test_selective_exclusion_in_regular_and_linked_worktrees(self):
        gitignore_block = (
            "\n# orbit:ignore:start\n"
            "/.orbit/\n/ORBIT.md\n"
            "# orbit:ignore:end\n"
        )
        (self.repo / ".gitignore").write_text((self.repo / ".gitignore").read_text() + gitignore_block)
        self.git(self.repo, "add", ".gitignore")
        self.git(self.repo, "commit", "-qm", "approve orbit .gitignore block")
        (self.worktree / ".gitignore").write_text((self.repo / ".gitignore").read_text())
        self.assertEqual(self.exclude(self.repo).resolve(), self.exclude(self.worktree).resolve())
        self.assertTrue((self.worktree / ".git").is_file())
        for workspace in (self.repo, self.worktree):
            for relative in ("ORBIT.md", ".orbit/project-profile.md",
                             ".orbit/dream-log.md",
                             ".orbit/tasks/example/state.md", ".orbit/shared/README.md",
                             ".orbit/tasks/README.md", ".orbit/tools/coord.py", ".orbit/WORKFLOW.md",
                             ".orbit/tasks/example/README.md", ".orbit/tasks/example/stages/01_reproduce.md",
                             ".orbit/tasks/example/runs/run_01/log", ".orbit/shared/scripts/grader/run.py"):
                path = workspace / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("fixture")
                self.assertEqual(self.git(workspace, "check-ignore", "-q", relative, check=False).returncode, 0)
        # Explicit force-add still works if a developer ever chooses to commit a local record.
        self.git(self.worktree, "add", "-f", ".orbit/tasks/example/README.md")
        self.assertIn(".orbit/tasks/example/README.md",
                      self.git(self.worktree, "diff", "--cached", "--name-only").stdout)
        self.assertEqual(self.git(self.repo, "diff", "--cached", "--name-only").stdout, "")

    def test_two_workspaces_share_one_reservation_store(self):
        store = coord.Store(self.repo)
        store.update(coord.SHARED, "missing", (GENERAL / "templates/SHARED.template.md").read_text())
        for task in ("task_a", "task_b"):
            store.update(f".orbit/tasks/{task}/state.md", "missing", f"# {task}\n")
        first = subprocess.run([sys.executable, str(HELPER), "--root", str(self.repo), "claim",
                                "--task", "task_a", "--session", "a", "--resource", "host/shared/port/tcp/8000"],
                               cwd=self.repo, capture_output=True, text=True, timeout=10)
        second = subprocess.run([sys.executable, str(HELPER), "--root", str(self.repo), "claim",
                                 "--task", "task_b", "--session", "b", "--resource", "host/shared/port/tcp/8000"],
                                cwd=self.worktree, capture_output=True, text=True, timeout=10)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(second.returncode, 3, second.stderr)
        self.assertFalse((self.worktree / ".orbit/shared/README.md").exists())

    def test_ignored_state_is_not_untracked_automatically(self):
        board = self.repo / "ORBIT.md"
        board.write_text("# Existing tracked board\n")
        self.git(self.repo, "add", "ORBIT.md")
        self.git(self.repo, "commit", "-qm", "fixture tracked board")
        before = hashlib.sha256(board.read_bytes()).hexdigest()
        exclude = self.exclude(self.repo)
        exclude.write_text(exclude.read_text() + "\n/ORBIT.md\n")
        self.assertEqual(self.git(self.repo, "ls-files", "ORBIT.md").stdout.strip(), "ORBIT.md")
        self.assertEqual(hashlib.sha256(board.read_bytes()).hexdigest(), before)
        self.assertNotEqual(self.git(self.repo, "check-ignore", "-q", "ORBIT.md", check=False).returncode, 0)

    def test_selective_exclusion_preserves_tracked_agents_files(self):
        team_rule = self.repo / ".agents/rules/project-style.md"
        team_rule.parent.mkdir(parents=True)
        team_rule.write_text("---\ntrigger: always_on\n---\n# Team style\n")
        self.git(self.repo, "add", ".agents/rules/project-style.md")
        self.git(self.repo, "commit", "-qm", "fixture team rule")
        patterns = ("/ORBIT.md", "/.orbit/",
                    "/.agents/skills/task-cleaner/", "/.agents/skills/fork-task/",
                    "/.agents/skills/update-orbit/", "/.agents/skills/learn-from-target/",
                    "/.agents/skills/dream-reflect/",
                    "/.agents/skills/task/", "/.pi/prompts/task.md")
        exclude = self.exclude(self.repo)
        exclude.write_text(exclude.read_text() + "\n" + "\n".join(patterns) + "\n")
        for relative in (".agents/skills/task-cleaner/SKILL.md",
                         ".agents/skills/fork-task/SKILL.md",
                         ".agents/skills/update-orbit/SKILL.md",
                         ".agents/skills/learn-from-target/SKILL.md",
                         ".agents/skills/dream-reflect/SKILL.md",
                         ".agents/skills/task/SKILL.md", ".pi/prompts/task.md"):
            path = self.repo / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("fixture")
            self.assertEqual(self.git(self.repo, "check-ignore", "-q", relative, check=False).returncode, 0)
        untracked_team_skill = self.repo / ".agents/skills/team-linter/SKILL.md"
        untracked_team_skill.parent.mkdir(parents=True)
        untracked_team_skill.write_text("---\nname: team-linter\ndescription: fixture\n---\n")
        for preserved in (".agents/rules/project-style.md", ".agents/skills/team-linter/SKILL.md"):
            self.assertNotEqual(self.git(self.repo, "check-ignore", "-q", preserved, check=False).returncode, 0)
        self.assertEqual((self.repo / ".gitignore").read_bytes(), self.before_ignore)


if __name__ == "__main__":
    unittest.main()
