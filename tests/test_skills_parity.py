"""Acceptance tests for Stage 04: pre-pr-review skill, hardened report-issue skill, and 5-way skill parity."""

import json
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
SKILLS = ROOT / "skills"


class PrePrReviewSkillTests(unittest.TestCase):
    def test_pre_pr_review_skill_and_manifest_contract(self):
        skill_path = SKILLS / "pre-pr-review/SKILL.md"
        yaml_path = SKILLS / "pre-pr-review/agents/openai.yaml"
        self.assertTrue(skill_path.is_file(), "missing skills/pre-pr-review/SKILL.md")
        self.assertTrue(yaml_path.is_file(), "missing skills/pre-pr-review/agents/openai.yaml")

        text = skill_path.read_text(encoding="utf-8")
        words = len(text.split())
        self.assertLessEqual(words, 380, f"pre-pr-review SKILL.md exceeded 380 words ({words})")
        self.assertTrue(text.startswith("---\n"))
        meta = text.split("---", 2)[1]
        self.assertIn("name: pre-pr-review\n", meta)
        self.assertIn("disable-model-invocation: true", meta)

        for required in (
            "Usage: /pre-pr-review",
            "Signed-off-by",
            "git diff --check",
            "check_commit_msg.py",
            "check_docs_site.py",
            "PULL_REQUEST_TEMPLATE.md",
            "PASS",
            "BLOCK",
            "git push",
            "gh pr create",
        ):
            self.assertIn(required, text, f"pre-pr-review SKILL.md missing {required!r}")

        self.assertIn("allow_implicit_invocation: false", yaml_path.read_text(encoding="utf-8"))

        manifest = json.loads((SKILLS / "manifest.json").read_text(encoding="utf-8"))
        entries = [e for e in manifest["skills"] if e["name"] == "pre-pr-review"]
        self.assertEqual(len(entries), 1, "pre-pr-review must be registered once in skills/manifest.json")
        self.assertEqual(entries[0]["tier"], "standalone")
        self.assertEqual(entries[0]["requires"], [])
        self.assertEqual(entries[0]["path"], "skills/pre-pr-review/SKILL.md")
        self.assertEqual(entries[0]["openai_yaml"], "skills/pre-pr-review/agents/openai.yaml")
        self.assertEqual(set(entries[0]["harnesses"]), {"pi", "antigravity", "codex", "claude-code"})


class HardenedReportIssueSkillTests(unittest.TestCase):
    def test_report_issue_fixes_all_stage01_simulated_user_defects(self):
        text = (SKILLS / "report-issue/SKILL.md").read_text(encoding="utf-8")
        words = len(text.split())
        self.assertLessEqual(words, 380, f"report-issue SKILL.md exceeded 380 words ({words})")

        # R1: v5 records.md preferred over README.md
        self.assertIn("records.md", text)
        # R4/R8: Orbit version + Python + harness/transport instead of leaking user repo SHA
        self.assertIn("orbit --version", text)
        self.assertIn("python3 --version", text)
        self.assertIn("harness", text.lower())
        # R5: No untracked .orbit/ pollution in standalone repos
        self.assertIn("~/.config/orbit/findings.md", text)
        # R6: Explicit default target repo orbit-harness/orbit
        self.assertIn("orbit-harness/orbit", text)
        # R7: Fallback when gh is missing or unauthenticated
        self.assertIn("gh auth status", text)
        self.assertIn("issues/new", text)
        # R10: Explicit redaction of $HOME / private paths / private repo SHAs
        self.assertIn("$HOME", text)
        self.assertIn("redact", text.lower())
        # Existing contracts preserved
        for required in (
            "Usage: /report-issue",
            ".orbit/shared/findings.md",
            "gh issue list",
            "gh issue create",
            "explicit approval",
        ):
            self.assertIn(required, text)


class FiveWaySkillParityTests(unittest.TestCase):
    def test_five_way_skill_parity_disk_manifest_bundle_wizard_uninstall(self):
        disk_skills = sorted(
            p.name for p in SKILLS.iterdir() if p.is_dir() and p.name != "templates"
        )
        self.assertIn("pre-pr-review", disk_skills)
        self.assertGreaterEqual(len(disk_skills), 8)

        manifest = json.loads((SKILLS / "manifest.json").read_text(encoding="utf-8"))
        manifest_skills = sorted(e["name"] for e in manifest["skills"])
        self.assertEqual(manifest_skills, disk_skills, "manifest.json != skills/ on disk")

        bundle_text = (ROOT / "crates/orbit-core/src/bundle.rs").read_text(encoding="utf-8")
        bundle_block = bundle_text.split("pub const EMBEDDED_SKILLS:", 1)[1].split("];", 1)[0]
        bundle_skills = sorted(re.findall(r'name:\s*"([a-z0-9-]+)"', bundle_block))
        self.assertEqual(bundle_skills, disk_skills, "bundle.rs EMBEDDED_SKILLS != skills/ on disk")

        wizard_text = (ROOT / "crates/orbit-tui/src/wizard.rs").read_text(encoding="utf-8")
        wizard_fn = wizard_text.split("pub fn skill_description(", 1)[1].split("\n}\n", 1)[0]
        wizard_en = sorted(set(re.findall(r'\("([a-z0-9-]+)",\s*UiLang::En\)', wizard_fn)))
        wizard_zh = sorted(set(re.findall(r'\("([a-z0-9-]+)",\s*UiLang::Zh\)', wizard_fn)))
        self.assertEqual(wizard_en, disk_skills, "wizard.rs En skill_description != skills/ on disk")
        self.assertEqual(wizard_zh, disk_skills, "wizard.rs Zh skill_description != skills/ on disk")

        uninstall_text = (ROOT / "scripts/uninstall.sh").read_text(encoding="utf-8")
        m = re.search(r"for skill in ([^;]+);", uninstall_text)
        self.assertIsNotNone(m, "missing `for skill in ...;` loop in scripts/uninstall.sh")
        uninstall_skills = set(m.group(1).split())
        for skill in disk_skills:
            self.assertIn(skill, uninstall_skills, f"scripts/uninstall.sh missing active skill {skill!r}")

    def test_no_stale_hardcoded_seven_skill_counts(self):
        stale_re = re.compile(
            r"(?:Skills Kit \(7 Skills\)|技能集（7 个技能）|7 个显式技能|7 个按需|all 7 (?:workflow )?skills|全部 7 个|All 7 (?:explicit|Opt-in)|7 Opt-in Explicit Skills|7 explicit skills)",
            re.IGNORECASE,
        )
        targets = [
            ROOT / "mkdocs.yml",
            ROOT / "skills/README.md",
            ROOT / "docs/index.md",
            ROOT / "docs/index.zh.md",
            ROOT / "docs/getting-started/install.md",
            ROOT / "docs/getting-started/install.zh.md",
            ROOT / "docs/guides/skills.md",
            ROOT / "docs/guides/skills.zh.md",
            ROOT / "crates/orbit-tui/src/wizard.rs",
            ROOT / "README.md",
            ROOT / "README.zh-CN.md",
            ROOT / "QUICKSTART.md",
            ROOT / "QUICKSTART.zh-CN.md",
        ]
        for path in targets:
            text = path.read_text(encoding="utf-8")
            match = stale_re.search(text)
            with self.subTest(file=str(path.relative_to(ROOT))):
                self.assertIsNone(
                    match,
                    f"{path.relative_to(ROOT)} still has stale hardcoded 7-skill count: {match.group(0) if match else ''!r}",
                )


if __name__ == "__main__":
    unittest.main()
