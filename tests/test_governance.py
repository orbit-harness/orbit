"""Acceptance tests for Stage 02: commit/PR hygiene, DCO, pre-commit, and GitHub templates."""

from pathlib import Path
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CHECK_COMMIT = ROOT / "scripts/check_commit_msg.py"


class CommitMsgScriptTests(unittest.TestCase):
    def run_check(self, *args, cwd=None):
        self.assertTrue(CHECK_COMMIT.is_file(), f"missing {CHECK_COMMIT}")
        return subprocess.run(
            [sys.executable, str(CHECK_COMMIT), *args],
            cwd=cwd or ROOT,
            capture_output=True,
            text=True,
            timeout=15,
        )

    def check_msg_text(self, message: str):
        with tempfile.TemporaryDirectory(prefix="orbit-cmsg-") as tmp:
            msg_file = Path(tmp) / "COMMIT_EDITMSG"
            msg_file.write_text(message, encoding="utf-8")
            return self.run_check(str(msg_file))

    def test_valid_conventional_commit_with_dco_passes(self):
        cases = [
            "feat(ci,docs): enforce strict MkDocs validation\n\nSigned-off-by: Alice Dev <alice@example.com>\n",
            "fix(orbit-cli)!: fail closed on missing signature\n\nSupports multi-stage pipelines without staging artifacts.\n\nSigned-off-by: Bob <bob@example.org>\n",
            "docs: clarify sliced transfer limits in guide\n\nSigned-off-by: Carol <carol@example.net>\n",
            'Revert "feat(ci): temporary test"\n\nThis reverts commit 1234567.\n\nSigned-off-by: Alice Dev <alice@example.com>\n',
            "Merge pull request #42 from orbit-harness/fix-docs\n",
            "Merge branch 'main' into feat/ci-opt\n",
        ]
        for msg in cases:
            with self.subTest(msg=msg.splitlines()[0]):
                res = self.check_msg_text(msg)
                self.assertEqual(res.returncode, 0, f"expected pass:\nstdout={res.stdout}\nstderr={res.stderr}")

    def test_missing_or_malformed_dco_fails(self):
        cases = [
            "feat(ci): add check without signoff\n",
            "fix(core): bad email\n\nSigned-off-by: Alice Dev\n",
            "fix(core): empty name\n\nSigned-off-by: <alice@example.com>\n",
            "fix(core): invalid email\n\nSigned-off-by: Alice Dev <not-an-email>\n",
        ]
        for msg in cases:
            with self.subTest(msg=msg.splitlines()[0]):
                res = self.check_msg_text(msg)
                self.assertNotEqual(res.returncode, 0, f"expected failure for {msg!r}")
                combined = (res.stdout + res.stderr).lower()
                self.assertIn("signed-off-by", combined)

    def test_non_conventional_subject_fails(self):
        res = self.check_msg_text(
            "update CI workflow files\n\nSigned-off-by: Alice Dev <alice@example.com>\n"
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("conventional", (res.stdout + res.stderr).lower())

    def test_internal_orbit_stage_slice_labels_rejected(self):
        bad_messages = [
            "feat(ci): Stage 02 add pre-commit config\n\nSigned-off-by: Alice <a@example.com>\n",
            "fix(cli): implement Slice 4A install guard\n\nSigned-off-by: Alice <a@example.com>\n",
            "docs(tui): Phase 1A layout polish\n\nSigned-off-by: Alice <a@example.com>\n",
            "feat(core): [1A] add lock check\n\nSigned-off-by: Alice <a@example.com>\n",
            "feat(ci): add hygiene check\n\nCompleted Stage 02 acceptance.\n\nSigned-off-by: Alice <a@example.com>\n",
        ]
        for msg in bad_messages:
            with self.subTest(msg=msg.splitlines()[0]):
                res = self.check_msg_text(msg)
                self.assertNotEqual(res.returncode, 0, f"expected label rejection for {msg!r}")

    def test_pr_title_mode_checks_format_and_labels_without_dco(self):
        ok = self.run_check("--pr-title", "feat(ci,docs): harden MkDocs and DCO workflow")
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)

        bad_fmt = self.run_check("--pr-title", "Update CI and docs")
        self.assertNotEqual(bad_fmt.returncode, 0)

        bad_lbl = self.run_check("--pr-title", "feat(ci): Slice 2B harden CI")
        self.assertNotEqual(bad_lbl.returncode, 0)

    def test_git_range_mode_checks_every_commit(self):
        with tempfile.TemporaryDirectory(prefix="orbit-cmsg-git-") as tmp:
            repo = Path(tmp)
            env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
            env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

            def git(*args):
                return subprocess.run(
                    [
                        "git",
                        "-c",
                        "user.name=Tester",
                        "-c",
                        "user.email=tester@example.com",
                        "-c",
                        "commit.gpgSign=false",
                        "-c",
                        f"core.hooksPath={os.devnull}",
                        *args,
                    ],
                    cwd=repo,
                    env=env,
                    capture_output=True,
                    text=True,
                    check=True,
                    timeout=15,
                )

            git("init", "-q", "--template=")
            git("commit", "--allow-empty", "-m", "legacy base commit without dco")
            base = git("rev-parse", "HEAD").stdout.strip()

            git("commit", "--allow-empty", "-s", "-m", "feat(ci): add signed commit")
            head_ok = git("rev-parse", "HEAD").stdout.strip()
            res_ok = self.run_check("--git-range", f"{base}..{head_ok}", cwd=repo)
            self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)

            git("commit", "--allow-empty", "-m", "fix(ci): unsigned commit")
            head_bad = git("rev-parse", "HEAD").stdout.strip()
            res_bad = self.run_check("--git-range", f"{base}..{head_bad}", cwd=repo)
            self.assertNotEqual(res_bad.returncode, 0)
            self.assertIn("signed-off-by", (res_bad.stdout + res_bad.stderr).lower())


class GovernanceAssetsTests(unittest.TestCase):
    def test_pre_commit_config_contract(self):
        cfg_path = ROOT / ".pre-commit-config.yaml"
        self.assertTrue(cfg_path.is_file(), "missing .pre-commit-config.yaml")
        text = cfg_path.read_text(encoding="utf-8")
        for required in (
            "check-merge-conflict",
            "detect-private-key",
            "forbid-orbit-local-state",
            "rustfmt",
            "shell-syntax",
            "orbit-asset-contracts",
            "orbit-commit-msg",
            "scripts/check_commit_msg.py",
            "commit-msg",
            "pre-push",
            "cargo clippy",
        ):
            self.assertIn(required, text, f".pre-commit-config.yaml missing {required!r}")

        try:
            import yaml  # type: ignore
        except ImportError:
            yaml = None
        if yaml is not None:
            parsed = yaml.safe_load(text)
            self.assertIsInstance(parsed, dict)
            self.assertIsInstance(parsed.get("repos"), list)

    def test_ci_has_commit_and_pr_hygiene_job(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        for required in (
            "commit-and-pr-hygiene:",
            "scripts/check_commit_msg.py",
            "--git-range",
            "--pr-title",
            "bash -n scripts/*.sh",
            ".orbit/",
        ):
            self.assertIn(required, ci, f"ci.yml missing {required!r}")

    def test_templates_and_contributing_dco_contract(self):
        pr_tpl = (ROOT / ".github/PULL_REQUEST_TEMPLATE.md").read_text(encoding="utf-8")
        for required in (
            "cargo fmt",
            "cargo clippy",
            "cargo test",
            "mkdocs build --strict",
            "Signed-off-by",
            "orbit doctor",
            "docs/rfcs/",
            "unittest discover -s tests",
        ):
            self.assertIn(required, pr_tpl, f"PULL_REQUEST_TEMPLATE.md missing {required!r}")
        self.assertNotIn("coord.py check", pr_tpl)

        bug_tpl = (ROOT / ".github/ISSUE_TEMPLATE/bug_report.md").read_text(encoding="utf-8")
        for required in ("orbit --version", "orbit doctor", "tmux_pane"):
            self.assertIn(required, bug_tpl, f"bug_report.md missing {required!r}")

        rfc_tpl = (ROOT / ".github/ISSUE_TEMPLATE/rfc_proposal.md").read_text(encoding="utf-8")
        self.assertIn("crates/", rfc_tpl)
        self.assertNotIn("`ui/`", rfc_tpl)

        issue_cfg = ROOT / ".github/ISSUE_TEMPLATE/config.yml"
        self.assertTrue(issue_cfg.is_file(), "missing .github/ISSUE_TEMPLATE/config.yml")
        cfg_text = issue_cfg.read_text(encoding="utf-8")
        self.assertIn("SECURITY.md", cfg_text)
        self.assertIn("https://orbit-harness.github.io/orbit/", cfg_text)

        contributing = (ROOT / "CONTRIBUTING.md").read_text(encoding="utf-8")
        self.assertLessEqual(len(contributing.splitlines()), 180, "CONTRIBUTING.md exceeded 180-line limit")
        for required in ("Signed-off-by", "git commit -s", ".pre-commit-config.yaml", "pre-commit install"):
            self.assertIn(required, contributing, f"CONTRIBUTING.md missing {required!r}")


if __name__ == "__main__":
    unittest.main()
