"""Acceptance tests for Stage 03: MkDocs strict validation, site HTML verification, and CI/Docs/Release hardening."""

from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CHECK_DOCS = ROOT / "scripts/check_docs_site.py"


def _minimal_mkdocs_fixture(base: Path, *, include_validation: bool = True, include_orphan: bool = False, missing_zh: bool = False, missing_nav_tr: bool = False):
    """Build a tiny self-contained MkDocs repo + rendered site fixture."""
    docs = base / "docs"
    (docs / "guides").mkdir(parents=True)
    (docs / "assets").mkdir(parents=True)
    (docs / "rfcs").mkdir(parents=True)
    (base / "assets").mkdir(parents=True)
    (base / "overrides/partials").mkdir(parents=True)
    (base / ".github/workflows").mkdir(parents=True)

    (docs / "index.md").write_text("# Home\n", encoding="utf-8")
    (docs / "index.zh.md").write_text("# 首页\n", encoding="utf-8")
    (docs / "guides/intro.md").write_text("# Intro\n", encoding="utf-8")
    if not missing_zh:
        (docs / "guides/intro.zh.md").write_text("# 介绍\n", encoding="utf-8")
    if include_orphan:
        (docs / "guides/orphan.md").write_text("# Orphan\n", encoding="utf-8")
        (docs / "guides/orphan.zh.md").write_text("# 孤立页\n", encoding="utf-8")
    # RFCs are excluded and must NOT trigger orphan errors.
    (docs / "rfcs/0001-example.md").write_text("# RFC\n", encoding="utf-8")

    (docs / "assets/orbit-arch.jpg").write_bytes(b"IMG")
    (base / "assets/orbit-arch.jpg").write_bytes(b"IMG")
    (base / "overrides/partials/alternate.html").write_text("<a class='orbit-lang-toggle'></a>\n", encoding="utf-8")

    validation_block = """
validation:
  nav:
    omitted_files: warn
    not_found: warn
    absolute_links: warn
  links:
    not_found: warn
    anchors: warn
    unrecognized_links: warn
""" if include_validation else ""

    intro_tr = "" if missing_nav_tr else "            Intro: 介绍\n"

    (base / "mkdocs.yml").write_text(
        f"""site_name: Orbit
docs_dir: docs
exclude_docs: |
  rfcs/
{validation_block}
theme:
  name: material
  custom_dir: overrides

plugins:
  - search
  - i18n:
      docs_structure: suffix
      languages:
        - locale: en
          default: true
          name: English
          build: true
        - locale: zh
          name: 简体中文
          build: true
          nav_translations:
            Home: 首页
            Guides: 使用指南
{intro_tr}
nav:
  - Home: index.md
  - Guides:
      - Intro: guides/intro.md
""",
        encoding="utf-8",
    )

    (base / ".github/workflows/docs.yml").write_text(
        """name: Docs
on:
  push:
    branches: [main]
    paths:
      - "mkdocs.yml"
      - "docs/**"
      - "overrides/**"
      - "docs/requirements.txt"
      - ".github/workflows/docs.yml"
""",
        encoding="utf-8",
    )

    # Render matching HTML site fixture
    site = base / "site"
    (site / "guides/intro").mkdir(parents=True)
    (site / "zh/guides/intro").mkdir(parents=True)
    (site / "assets").mkdir(parents=True)
    (site / "assets/logo.svg").write_text("<svg/>", encoding="utf-8")

    html_ok = (
        "<html><body><a class='orbit-lang-toggle'>中文</a>"
        "<img src='assets/logo.svg'/><article><h1>Hello</h1></article></body></html>"
    )
    html_sub = (
        "<html><body><a class='orbit-lang-toggle'>EN</a>"
        "<img src='../../assets/logo.svg'/><article><h1>Intro</h1></article></body></html>"
    )
    html_zh_sub = (
        "<html><body><a class='orbit-lang-toggle'>EN</a>"
        "<img src='../../../assets/logo.svg'/><article><h1>介绍</h1></article></body></html>"
    )
    (site / "index.html").write_text(html_ok, encoding="utf-8")
    (site / "zh/index.html").write_text(
        "<html><body><a class='orbit-lang-toggle'>EN</a><img src='../assets/logo.svg'/><article><h1>首页</h1></article></body></html>",
        encoding="utf-8",
    )
    (site / "guides/intro/index.html").write_text(html_sub, encoding="utf-8")
    (site / "zh/guides/intro/index.html").write_text(html_zh_sub, encoding="utf-8")
    return site


class CheckDocsSiteScriptTests(unittest.TestCase):
    def run_check(self, *args, cwd=None):
        self.assertTrue(CHECK_DOCS.is_file(), f"missing {CHECK_DOCS}")
        return subprocess.run(
            [sys.executable, str(CHECK_DOCS), *args],
            cwd=cwd or ROOT,
            capture_output=True,
            text=True,
            timeout=15,
        )

    def test_real_repo_passes_source_only_check(self):
        res = self.run_check("--source-only")
        self.assertEqual(res.returncode, 0, f"real repo failed:\n{res.stdout}\n{res.stderr}")

    def test_fixture_passes_full_site_changed_files_and_summary(self):
        with tempfile.TemporaryDirectory(prefix="orbit-docs-ok-") as tmp:
            base = Path(tmp)
            site = _minimal_mkdocs_fixture(base)
            summary = base / "summary.md"
            changed = base / "changed.txt"
            changed.write_text("docs/guides/intro.md\ndocs/guides/intro.zh.md\ndocs/rfcs/0001-example.md\n", encoding="utf-8")

            res = self.run_check(
                "--root", str(base),
                "--site-dir", str(site),
                "--changed-files-file", str(changed),
                "--summary-file", str(summary),
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            summary_text = summary.read_text(encoding="utf-8")
            self.assertIn("guides/intro", summary_text)
            self.assertIn("zh/guides/intro", summary_text)

    def test_orphan_doc_not_in_nav_fails(self):
        with tempfile.TemporaryDirectory(prefix="orbit-docs-orphan-") as tmp:
            base = Path(tmp)
            _minimal_mkdocs_fixture(base, include_orphan=True)
            res = self.run_check("--root", str(base), "--source-only")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("orphan.md", res.stdout + res.stderr)

    def test_missing_zh_pair_fails(self):
        with tempfile.TemporaryDirectory(prefix="orbit-docs-nozh-") as tmp:
            base = Path(tmp)
            _minimal_mkdocs_fixture(base, missing_zh=True)
            res = self.run_check("--root", str(base), "--source-only")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("intro.zh.md", res.stdout + res.stderr)

    def test_missing_nav_translation_fails(self):
        with tempfile.TemporaryDirectory(prefix="orbit-docs-notr-") as tmp:
            base = Path(tmp)
            _minimal_mkdocs_fixture(base, missing_nav_tr=True)
            res = self.run_check("--root", str(base), "--source-only")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Intro", res.stdout + res.stderr)

    def test_missing_validation_block_fails(self):
        with tempfile.TemporaryDirectory(prefix="orbit-docs-noval-") as tmp:
            base = Path(tmp)
            _minimal_mkdocs_fixture(base, include_validation=False)
            res = self.run_check("--root", str(base), "--source-only")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("validation", (res.stdout + res.stderr).lower())

    def test_missing_rendered_html_or_broken_asset_or_missing_toggle_fails(self):
        with tempfile.TemporaryDirectory(prefix="orbit-docs-html-") as tmp:
            base = Path(tmp)
            site = _minimal_mkdocs_fixture(base)

            # 1. Delete rendered ZH page -> must fail
            (site / "zh/guides/intro/index.html").unlink()
            res1 = self.run_check("--root", str(base), "--site-dir", str(site))
            self.assertNotEqual(res1.returncode, 0)

            # 2. Restore without orbit-lang-toggle -> must fail
            (site / "zh/guides/intro/index.html").write_text(
                "<html><body><article><h1>介绍</h1></article></body></html>",
                encoding="utf-8",
            )
            res2 = self.run_check("--root", str(base), "--site-dir", str(site))
            self.assertNotEqual(res2.returncode, 0)
            self.assertIn("orbit-lang-toggle", res2.stdout + res2.stderr)

            # 3. Restore with broken local image -> must fail
            (site / "zh/guides/intro/index.html").write_text(
                "<html><body><a class='orbit-lang-toggle'>EN</a><img src='../../../assets/missing.png'/><article><h1>介绍</h1></article></body></html>",
                encoding="utf-8",
            )
            res3 = self.run_check("--root", str(base), "--site-dir", str(site))
            self.assertNotEqual(res3.returncode, 0)
            self.assertIn("missing.png", res3.stdout + res3.stderr)

            # 4. Literal href/src inside <script>/<code>/<pre> must NOT false-fail
            (site / "zh/guides/intro/index.html").write_text(
                "<html><body><a class='orbit-lang-toggle'>EN</a>"
                "<script>var demo = 'src=\"nonexistent.png\" href=\"nope.html\"';</script>"
                "<pre><code><a href=\"example-missing.html\">demo</a></code></pre>"
                "<article><h1>介绍</h1></article></body></html>",
                encoding="utf-8",
            )
            res4 = self.run_check("--root", str(base), "--site-dir", str(site))
            self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)

    def test_diverged_arch_image_fails(self):
        with tempfile.TemporaryDirectory(prefix="orbit-docs-img-") as tmp:
            base = Path(tmp)
            _minimal_mkdocs_fixture(base)
            (base / "docs/assets/orbit-arch.jpg").write_bytes(b"DIFFERENT")
            res = self.run_check("--root", str(base), "--source-only")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("orbit-arch.jpg", res.stdout + res.stderr)


class DocsAndCiWorkflowContractsTests(unittest.TestCase):
    def test_mkdocs_requirements_and_validation_config(self):
        req = ROOT / "docs/requirements.txt"
        self.assertTrue(req.is_file(), "missing docs/requirements.txt")
        req_text = req.read_text(encoding="utf-8")
        self.assertIn("mkdocs-material", req_text)
        self.assertIn("mkdocs-static-i18n", req_text)

        mkdocs = (ROOT / "mkdocs.yml").read_text(encoding="utf-8")
        for required in ("validation:", "omitted_files: warn", "not_found: warn", "anchors: warn"):
            self.assertIn(required, mkdocs, f"mkdocs.yml missing {required!r}")

    def test_ci_workflow_concurrency_caching_and_docs_verification(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        for required in (
            "concurrency:",
            "cancel-in-progress:",
            "Swatinem/rust-cache@v2",
            "docs/requirements.txt",
            "scripts/check_docs_site.py",
            "--site-dir site",
            "GITHUB_STEP_SUMMARY",
            "actions/upload-artifact@v4",
            "mkdocs-site-preview",
        ):
            self.assertIn(required, ci, f"ci.yml missing {required!r}")

    def test_docs_workflow_triggers_overrides_and_verifies_site(self):
        docs_wf = (ROOT / ".github/workflows/docs.yml").read_text(encoding="utf-8")
        for required in (
            "overrides/**",
            "docs/requirements.txt",
            "scripts/check_docs_site.py",
            "--site-dir site",
        ):
            self.assertIn(required, docs_wf, f"docs.yml missing {required!r}")

    def test_release_workflow_verifies_tag_matches_cargo_version(self):
        rel = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        self.assertIn("Cargo.toml", rel)
        self.assertIn("version", rel)
        self.assertIn("mismatch", rel.lower())


if __name__ == "__main__":
    unittest.main()
