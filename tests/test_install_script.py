"""Slice 4B release installer, packaging, docs and trust-boundary contracts.

These are deterministic offline contracts (no network calls): installer tests stage
local tar.gz archives + SHA256SUMS under a TemporaryDirectory and invoke the real
POSIX `scripts/install.sh`.
"""

import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest

try:
    import yaml  # type: ignore
except ImportError:  # pragma: no cover - optional in minimal Python envs
    yaml = None

ROOT = Path(__file__).resolve().parents[1]
INSTALL_SH = ROOT / "scripts/install.sh"
INSTALL_PS1 = ROOT / "scripts/install.ps1"
UPDATE_SH = ROOT / "scripts/update.sh"
UNINSTALL_SH = ROOT / "scripts/uninstall.sh"
RELEASE_YML = ROOT / ".github/workflows/release.yml"
HOMEBREW_TEMPLATE = ROOT / "packaging/homebrew/orbit.rb.template"
CHANGELOG = ROOT / "CHANGELOG.md"
SECURITY = ROOT / "SECURITY.md"
UI_README = ROOT / "ui/orbit-ui/README.md"

TARGET = "x86_64-unknown-linux-musl"


def _make_tarball_archive(staging: Path, asset_name: str, binary_bytes: bytes) -> str:
    """Create `<staging>/<asset_name>` containing an `orbit` binary; return archive sha256."""
    archive_path = staging / asset_name
    with tarfile.open(archive_path, "w:gz") as archive:
        info = tarfile.TarInfo("orbit")
        info.size = len(binary_bytes)
        info.mode = 0o755
        info.mtime = 1_700_000_000
        archive.addfile(info, io.BytesIO(binary_bytes))
    return hashlib.sha256(archive_path.read_bytes()).hexdigest()


def _write_sums(staging: Path, lines: list[str]) -> Path:
    path = staging / "SHA256SUMS"
    path.write_text("".join(f"{line}\n" for line in lines), encoding="utf-8")
    return path


class InstallScriptTests(unittest.TestCase):
    def _run_install(self, args, *, tmpdir: Path, check=False):
        env = os.environ.copy()
        env["TMPDIR"] = str(tmpdir)
        return subprocess.run(
            ["sh", str(INSTALL_SH), *args],
            cwd=str(ROOT),
            env=env,
            capture_output=True,
            text=True,
            check=check,
        )

    @unittest.skipUnless(os.name == "posix", "POSIX install.sh E2E")
    def test_install_sh_posix_syntax_executable_and_help(self):
        self.assertTrue(INSTALL_SH.is_file(), "scripts/install.sh missing")
        self.assertTrue(
            os.access(INSTALL_SH, os.X_OK),
            "scripts/install.sh must be executable (0755)",
        )
        self.assertEqual(
            INSTALL_SH.read_text(encoding="utf-8").splitlines()[0],
            "#!/bin/sh",
        )
        syntax = subprocess.run(
            ["sh", "-n", str(INSTALL_SH)],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
        )
        self.assertEqual(syntax.returncode, 0, syntax.stderr)
        self.assertEqual(syntax.stderr, "")

        help_out = subprocess.run(
            ["sh", str(INSTALL_SH), "--help"],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
        )
        self.assertEqual(help_out.returncode, 0, help_out.stderr)
        self.assertIn("Orbit CLI installer", help_out.stdout)
        for flag in (
            "--version",
            "--prefix",
            "--source-dir",
            "--target",
            "--dry-run",
            "--no-setup",
            "--yes",
        ):
            self.assertIn(flag, help_out.stdout)

    @unittest.skipUnless(os.name == "posix", "POSIX install.sh E2E")
    def test_install_sh_dry_run_writes_nothing(self):
        with tempfile.TemporaryDirectory() as tmp_raw:
            tmp = Path(tmp_raw)
            staging = tmp / "staging"
            staging.mkdir()
            prefix = tmp / "prefix"
            payload = b"#!/bin/sh\necho staged-orbit-v0.3.0\n"
            asset = f"orbit-v0.3.0-{TARGET}.tar.gz"
            archive_sha = _make_tarball_archive(staging, asset, payload)
            _write_sums(staging, [f"{archive_sha}  {asset}"])

            result = self._run_install(
                [
                    "--version",
                    "v0.3.0",
                    "--target",
                    TARGET,
                    "--source-dir",
                    str(staging),
                    "--prefix",
                    str(prefix),
                    "--dry-run",
                    "--no-setup",
                ],
                tmpdir=tmp,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("Orbit installer (dry-run)", result.stdout)
            self.assertIn(f"target:   {TARGET}", result.stdout)
            self.assertIn(
                f"archive:  file://{staging / asset}",
                result.stdout,
            )
            self.assertIn(f"sums:     file://{staging / 'SHA256SUMS'}", result.stdout)
            self.assertIn(f"dest:     {prefix / 'orbit'}", result.stdout)
            self.assertFalse(prefix.exists(), "dry-run must not create prefix or binary")
            self.assertFalse((prefix / "orbit").exists())
            self.assertEqual(list(tmp.glob("orbit-install.*")), [])
            self.assertEqual((staging / asset).read_bytes()[:2], b"\x1f\x8b")
            self.assertTrue((staging / "SHA256SUMS").is_file())

    @unittest.skipUnless(os.name == "posix", "POSIX install.sh E2E")
    def test_install_sh_valid_archive_installs_executable_matching_staged_bytes(self):
        with tempfile.TemporaryDirectory() as tmp_raw:
            tmp = Path(tmp_raw)
            staging = tmp / "staging"
            staging.mkdir()
            prefix = tmp / "prefix"
            payload = b"#!/bin/sh\nprintf 'staged-orbit-payload-v0.3.0\\n'\n"
            asset = f"orbit-v0.3.0-{TARGET}.tar.gz"
            archive_sha = _make_tarball_archive(staging, asset, payload)
            _write_sums(
                staging,
                [
                    f"{'0' * 64}  orbit-v0.3.0-aarch64-unknown-linux-musl.tar.gz",
                    f"{archive_sha}  {asset}",
                ],
            )

            result = self._run_install(
                [
                    "--version",
                    "v0.3.0",
                    "--target",
                    TARGET,
                    "--source-dir",
                    str(staging),
                    "--prefix",
                    str(prefix),
                    "--no-setup",
                ],
                tmpdir=tmp,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(
                f"Installed orbit ({TARGET}, sha256={archive_sha})",
                result.stdout,
            )
            dest = prefix / "orbit"
            self.assertTrue(dest.is_file(), "installed orbit binary missing")
            self.assertEqual(dest.read_bytes(), payload)
            self.assertTrue(os.access(dest, os.X_OK), "installed orbit must be executable")
            self.assertEqual(
                sorted(p.name for p in prefix.iterdir()),
                ["orbit"],
                "installer must not leave staging temp files in prefix",
            )
            self.assertEqual(list(tmp.glob("orbit-install.*")), [])
            self.assertNotIn("Next step:", result.stdout)

    @unittest.skipUnless(os.name == "posix", "POSIX install.sh E2E")
    def test_install_sh_source_dir_latest_selects_newest_archive(self):
        with tempfile.TemporaryDirectory() as tmp_raw:
            tmp = Path(tmp_raw)
            staging = tmp / "staging"
            staging.mkdir()
            prefix = tmp / "prefix"
            old_payload = b"#!/bin/sh\necho old-v0.2.0\n"
            new_payload = b"#!/bin/sh\necho new-v0.3.0\n"
            old_asset = f"orbit-v0.2.0-{TARGET}.tar.gz"
            new_asset = f"orbit-v0.3.0-{TARGET}.tar.gz"
            old_sha = _make_tarball_archive(staging, old_asset, old_payload)
            new_sha = _make_tarball_archive(staging, new_asset, new_payload)
            _write_sums(
                staging,
                [
                    f"{old_sha}  {old_asset}",
                    f"{new_sha}  {new_asset}",
                ],
            )
            result = self._run_install(
                [
                    "--target",
                    TARGET,
                    "--source-dir",
                    str(staging),
                    "--prefix",
                    str(prefix),
                    "--no-setup",
                ],
                tmpdir=tmp,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(f"sha256={new_sha}", result.stdout)
            self.assertEqual((prefix / "orbit").read_bytes(), new_payload)

    @unittest.skipUnless(os.name == "posix", "POSIX install.sh E2E")
    def test_install_sh_tampered_checksum_fails_closed_exit3_preserving_binary(self):
        with tempfile.TemporaryDirectory() as tmp_raw:
            tmp = Path(tmp_raw)
            staging = tmp / "staging"
            staging.mkdir()
            prefix = tmp / "prefix"
            prefix.mkdir()
            existing_binary = prefix / "orbit"
            existing_bytes = b"#!/bin/sh\necho existing-orbit-v0.2.0\n"
            existing_binary.write_bytes(existing_bytes)
            existing_binary.chmod(0o755)
            keep_file = prefix / "keep.txt"
            keep_file.write_text("unrelated file", encoding="utf-8")

            payload = b"#!/bin/sh\necho tampered-orbit-v0.3.0\n"
            asset = f"orbit-v0.3.0-{TARGET}.tar.gz"
            archive_sha = _make_tarball_archive(staging, asset, payload)
            wrong_sha = ("0" if archive_sha[0] != "0" else "1") + archive_sha[1:]
            self.assertNotEqual(wrong_sha, archive_sha)
            _write_sums(staging, [f"{wrong_sha}  {asset}"])

            result = self._run_install(
                [
                    "--version",
                    "v0.3.0",
                    "--target",
                    TARGET,
                    "--source-dir",
                    str(staging),
                    "--prefix",
                    str(prefix),
                    "--no-setup",
                ],
                tmpdir=tmp,
            )
            self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
            self.assertIn("checksum mismatch", result.stderr.lower())
            self.assertIn(asset, result.stderr)
            self.assertEqual(existing_binary.read_bytes(), existing_bytes)
            self.assertTrue(os.access(existing_binary, os.X_OK))
            self.assertEqual(keep_file.read_text(encoding="utf-8"), "unrelated file")
            self.assertEqual(list(tmp.glob("orbit-install.*")), [])

    @unittest.skipUnless(os.name == "posix", "POSIX install.sh E2E")
    def test_install_sh_missing_checksum_entry_fails_closed_exit3(self):
        with tempfile.TemporaryDirectory() as tmp_raw:
            tmp = Path(tmp_raw)
            staging = tmp / "staging"
            staging.mkdir()
            prefix = tmp / "prefix"
            prefix.mkdir()
            existing_binary = prefix / "orbit"
            existing_bytes = b"existing-orbit-stays-put"
            existing_binary.write_bytes(existing_bytes)
            existing_binary.chmod(0o755)

            payload = b"#!/bin/sh\necho new-orbit\n"
            asset = f"orbit-v0.3.0-{TARGET}.tar.gz"
            _make_tarball_archive(staging, asset, payload)
            other_sha = hashlib.sha256(b"other").hexdigest()
            _write_sums(staging, [f"{other_sha}  orbit-v0.3.0-aarch64-apple-darwin.tar.gz"])

            result = self._run_install(
                [
                    "--version",
                    "v0.3.0",
                    "--target",
                    TARGET,
                    "--source-dir",
                    str(staging),
                    "--prefix",
                    str(prefix),
                    "--no-setup",
                ],
                tmpdir=tmp,
            )
            self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
            self.assertIn("missing checksum entry", result.stderr.lower())
            self.assertIn(asset, result.stderr)
            self.assertEqual(existing_binary.read_bytes(), existing_bytes)
            self.assertEqual(list(tmp.glob("orbit-install.*")), [])

    @unittest.skipUnless(os.name == "posix", "POSIX install.sh existing-install scan")
    def test_install_sh_skips_reinstall_when_same_version_installed_unless_force(self):
        with tempfile.TemporaryDirectory() as tmp_raw:
            tmp = Path(tmp_raw)
            staging = tmp / "staging"
            staging.mkdir()
            prefix = tmp / "prefix"
            cfg = tmp / "config"
            prefix.mkdir()
            cfg.mkdir()
            existing_bin = prefix / "orbit"
            existing_bytes = b"#!/bin/sh\necho 'orbit 0.3.2'\n"
            existing_bin.write_bytes(existing_bytes)
            existing_bin.chmod(0o755)
            (cfg / "settings.json").write_text('{"orbit_version":"0.3.2"}\n', encoding="utf-8")

            new_payload = b"#!/bin/sh\necho 'orbit 0.3.2 forced'\n"
            asset = f"orbit-v0.3.2-{TARGET}.tar.gz"
            archive_sha = _make_tarball_archive(staging, asset, new_payload)
            _write_sums(staging, [f"{archive_sha}  {asset}"])

            env = os.environ.copy()
            env["TMPDIR"] = str(tmp)
            env["ORBIT_CONFIG_DIR"] = str(cfg)
            skipped = subprocess.run(
                [
                    "sh",
                    str(INSTALL_SH),
                    "--version",
                    "v0.3.2",
                    "--target",
                    TARGET,
                    "--source-dir",
                    str(staging),
                    "--prefix",
                    str(prefix),
                ],
                cwd=str(ROOT),
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(skipped.returncode, 0, skipped.stderr)
            self.assertIn("already installed", skipped.stdout)
            self.assertIn("Global setup already exists", skipped.stdout)
            self.assertEqual(existing_bin.read_bytes(), existing_bytes)

            forced = subprocess.run(
                [
                    "sh",
                    str(INSTALL_SH),
                    "--version",
                    "v0.3.2",
                    "--target",
                    TARGET,
                    "--source-dir",
                    str(staging),
                    "--prefix",
                    str(prefix),
                    "--no-setup",
                    "--force",
                ],
                cwd=str(ROOT),
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(forced.returncode, 0, forced.stderr)
            self.assertEqual(existing_bin.read_bytes(), new_payload)

    @unittest.skipUnless(os.name == "posix", "POSIX update.sh & uninstall.sh E2E")
    def test_update_and_uninstall_sh_syntax_help_and_safe_fallback(self):
        for script in (UPDATE_SH, UNINSTALL_SH):
            self.assertTrue(script.is_file(), f"missing {script}")
            self.assertTrue(os.access(script, os.X_OK), f"{script} must be executable")
            syn = subprocess.run(["sh", "-n", str(script)], capture_output=True, text=True)
            self.assertEqual(syn.returncode, 0, syn.stderr)
            hlp = subprocess.run(["sh", str(script), "--help"], capture_output=True, text=True)
            self.assertEqual(hlp.returncode, 0, hlp.stderr)

        # Fallback shell uninstall (when binary is missing/non-orbit) preserves user AGENTS prose & config dir unless --purge.
        with tempfile.TemporaryDirectory() as tmp_raw:
            tmp = Path(tmp_raw)
            home = tmp / "home"
            prefix = home / ".local/bin"
            cfg = home / ".config/orbit"
            cache = home / ".cache/orbit"
            prefix.mkdir(parents=True)
            (cfg / "share").mkdir(parents=True)
            cache.mkdir(parents=True)
            (home / ".agents/skills/bind-role").mkdir(parents=True)
            (home / ".agents/skills/user-custom").mkdir(parents=True)
            (prefix / "orbit").write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
            (cfg / "settings.json").write_text("{}\n", encoding="utf-8")
            (home / ".agents/AGENTS.md").write_text(
                "# User Header\n\n<!-- orbit:global-router:start -->\norbit router\n<!-- orbit:global-router:end -->\n",
                encoding="utf-8",
            )
            env = {
                "PATH": "/usr/bin:/bin",
                "HOME": str(home),
                "ORBIT_PREFIX": str(prefix),
                "ORBIT_CONFIG_DIR": str(cfg),
                "ORBIT_CACHE_DIR": str(cache),
            }
            dry = subprocess.run(
                ["sh", str(UNINSTALL_SH), "--dry-run"],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(dry.returncode, 0, dry.stderr)
            self.assertTrue((prefix / "orbit").exists())

            applied = subprocess.run(
                ["sh", str(UNINSTALL_SH), "--yes"],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(applied.returncode, 0, applied.stderr)
            self.assertFalse((prefix / "orbit").exists())
            self.assertFalse((home / ".agents/skills/bind-role").exists())
            self.assertTrue((home / ".agents/skills/user-custom").is_dir())
            self.assertTrue((cfg / "settings.json").is_file(), "default uninstall preserves settings.json")
            self.assertFalse((cfg / "share").exists())
            agents_text = (home / ".agents/AGENTS.md").read_text(encoding="utf-8")
            self.assertIn("# User Header", agents_text)
            self.assertNotIn("orbit:global-router:start", agents_text)

            purged = subprocess.run(
                ["sh", str(UNINSTALL_SH), "--yes", "--purge"],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(purged.returncode, 0, purged.stderr)
            self.assertFalse(cfg.exists())


class ReleaseContractTests(unittest.TestCase):
    def test_release_workflow_yaml_triggers_five_targets_and_assets(self):
        self.assertTrue(RELEASE_YML.is_file())
        text = RELEASE_YML.read_text(encoding="utf-8")
        for required in (
            "name: Release",
            "workflow_dispatch",
            "x86_64-unknown-linux-musl",
            "aarch64-unknown-linux-musl",
            "aarch64-apple-darwin",
            "x86_64-apple-darwin",
            "x86_64-pc-windows-msvc",
            "musl-tools",
            "+crt-static",
            "cargo build --release --locked --target",
            "SHA256SUMS",
            "LC_ALL=C sha256sum",
            "packaging/homebrew/orbit.rb.template",
            "CHANGELOG.md",
            "softprops/action-gh-release@v2",
        ):
            self.assertIn(required, text)

        if yaml is not None:
            workflow = yaml.safe_load(text)
            self.assertIsInstance(workflow, dict)
            triggers = workflow.get("on", workflow.get(True))
            self.assertIsInstance(triggers, dict)
            self.assertIn("push", triggers)
            self.assertIn("v*", triggers["push"].get("tags", []))
            self.assertIn("workflow_dispatch", triggers)
            jobs = workflow.get("jobs")
            self.assertIsInstance(jobs, dict)
            self.assertIn("build", jobs)
            self.assertIn("release", jobs)
            build = jobs["build"]
            self.assertIn("matrix", build.get("strategy", {}))
            matrix = build["strategy"]["matrix"]["include"]
            targets = {row["target"]: row for row in matrix}
            self.assertEqual(
                set(targets),
                {
                    "x86_64-unknown-linux-musl",
                    "aarch64-unknown-linux-musl",
                    "aarch64-apple-darwin",
                    "x86_64-apple-darwin",
                    "x86_64-pc-windows-msvc",
                },
            )
            self.assertEqual(targets["x86_64-pc-windows-msvc"]["archive"], "zip")
            self.assertEqual(targets["x86_64-pc-windows-msvc"]["bin"], "orbit.exe")
            for target, row in targets.items():
                if target != "x86_64-pc-windows-msvc":
                    self.assertEqual(row["archive"], "tar.gz", target)
                    self.assertEqual(row["bin"], "orbit", target)
            build_steps = build.get("steps", [])
            build_text = "\n".join(str(step) for step in build_steps)
            self.assertIn("cargo build --release --locked --target", build_text)
            self.assertIn("tar -C", build_text)
            self.assertIn("Compress-Archive", build_text)
            self.assertTrue(
                any(
                    str(step.get("uses", "")).startswith("actions/upload-artifact@")
                    for step in build_steps
                )
            )
            release = jobs["release"]
            self.assertEqual(release.get("needs"), "build")
            release_steps = release.get("steps", [])
            release_text = "\n".join(str(step) for step in release_steps)
            self.assertIn("sha256sum", release_text)
            self.assertIn("orbit.rb.template", release_text)
            self.assertIn("CHANGELOG.md", release_text)
            self.assertTrue(
                any(
                    str(step.get("uses", "")).startswith("softprops/action-gh-release@")
                    for step in release_steps
                )
            )
            self.assertEqual(
                release.get("permissions", {}).get("contents"),
                "write",
            )

    def test_homebrew_formula_template_contract(self):
        self.assertTrue(HOMEBREW_TEMPLATE.is_file())
        template = HOMEBREW_TEMPLATE.read_text(encoding="utf-8")
        for required in (
            "class Orbit < Formula",
            'license "',
            'version "@VERSION@"',
            'bin.install "orbit"',
            "test do",
            "orbit --version",
            "orbit install --global",
            "orbit init",
            "orbit-@TAG@-aarch64-apple-darwin.tar.gz",
            "orbit-@TAG@-x86_64-apple-darwin.tar.gz",
            "orbit-@TAG@-aarch64-unknown-linux-musl.tar.gz",
            "orbit-@TAG@-x86_64-unknown-linux-musl.tar.gz",
        ):
            self.assertIn(required, template)
        for placeholder in (
            "@VERSION@",
            "@TAG@",
            "@SHA256_DARWIN_ARM64@",
            "@SHA256_DARWIN_X86_64@",
            "@SHA256_LINUX_ARM64@",
            "@SHA256_LINUX_X86_64@",
        ):
            self.assertIn(placeholder, template)
        self.assertEqual(template.count("@SHA256_"), 4)

    def test_windows_installer_checksum_and_options_contract(self):
        self.assertTrue(INSTALL_PS1.is_file())
        script = INSTALL_PS1.read_text(encoding="utf-8")
        lower = script.lower()
        for required in (
            '$ErrorActionPreference = "Stop"',
            "[string]$Version",
            "[string]$Prefix",
            "[string]$SourceDir",
            "[switch]$DryRun",
            "[switch]$NoSetup",
            "[switch]$Yes",
            'x86_64-pc-windows-msvc',
            "orbit-$Version-$Target.zip",
            "SHA256SUMS",
            "Get-FileHash",
            "-Algorithm SHA256",
            "Checksum mismatch",
            "Missing checksum entry",
            "Expand-Archive",
            "orbit.exe",
            "Invoke-WebRequest",
            "-NoSetup",
        ):
            self.assertIn(required, script)
        self.assertIn("exit 3", lower)
        self.assertGreaterEqual(lower.count("exit 3"), 2)

    def test_changelog_contract(self):
        self.assertTrue(CHANGELOG.is_file())
        text = CHANGELOG.read_text(encoding="utf-8")
        self.assertTrue(text.startswith("# Changelog"))
        self.assertIn("Keep a Changelog", text)
        self.assertIn("## [0.3.0", text)
        self.assertIn("## [0.2.0] - 2026-12-21", text)
        self.assertIn("### Added", text)
        self.assertIn("### Deprecated", text)
        for required in (
            "ui/orbit-ui",
            "v0.4",
            ".github/workflows/release.yml",
            "scripts/install.sh",
            "scripts/install.ps1",
            "SHA256SUMS",
            "orbit install --global",
            "orbit init",
            "orbit update",
            "trust.json",
        ):
            self.assertIn(required, text)
        # Release headings must stay in newest-first order for orbit update deltas.
        headings = [
            line
            for line in text.splitlines()
            if line.startswith("## [")
        ]
        self.assertGreaterEqual(len(headings), 2)
        self.assertIn("0.3.3", headings[0])
        self.assertIn("0.2.0", headings[-1])

    def test_security_trust_boundary_contract(self):
        self.assertTrue(SECURITY.is_file())
        text = SECURITY.read_text(encoding="utf-8")
        self.assertLessEqual(
            len(text.splitlines()),
            80,
            "SECURITY.md line budget exceeded",
        )
        lower = text.lower()
        for required in (
            "trust.json",
            "not an os kernel sandbox",
            "input-loading",
            "always-on",
            "orbitd",
            ".orbit/hooks/*",
            "remote authority handshakes",
            "works without trust",
            "requires explicit trust",
            "exit 2",
            "untrusted_project",
            "sha256sums",
            "exit 3",
            "checksum_mismatch",
            "orbit trust add",
            "orbit guide trust",
            "orbit update --dry-run",
            "--apply",
        ):
            self.assertIn(required, lower)
        # Reporting + local-first threat-model sections remain present.
        for required in ("Reporting a vulnerability", "Local-first threat model", "Trust boundary"):
            self.assertIn(required, text)

    def test_ui_orbit_ui_deprecation_notice_and_legacy_preservation(self):
        self.assertTrue(UI_README.is_file())
        text = UI_README.read_text(encoding="utf-8")
        self.assertIn("Deprecated in v0.3", text)
        self.assertIn("v0.4", text)
        self.assertIn("remains functional", text)
        self.assertIn("1-command migration", text)
        self.assertIn("--uninstall", text)
        self.assertIn("orbit install --global", text)
        self.assertIn("orbit tui", text)
        # Legacy files must remain intact during the v0.3 deprecation window.
        legacy_files = [
            ROOT / "ui/orbit-ui/bin/orbit-ui",
            ROOT / "ui/orbit-ui/nvim/init.lua",
            ROOT / "ui/orbit-ui/nvim/lazy-lock.json",
            ROOT / "tests/test_orbit_ui.py",
        ]
        for path in legacy_files:
            self.assertTrue(path.is_file(), f"legacy ui/orbit-ui file missing: {path}")

    def test_docs_and_update_skill_alignment(self):
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        self.assertLessEqual(len(readme.splitlines()), 185)
        for required in (
            "CHANGELOG.md",
            "SECURITY.md",
            "orbit install --global",
            "orbit init",
            "orbit tui",
            "orbit-ui --uninstall",
            "deprecated in v0.3",
        ):
            self.assertIn(required, readme)

        zh = (ROOT / "README.zh-CN.md").read_text(encoding="utf-8")
        for required in (
            "CHANGELOG.md",
            "SECURITY.md",
            "orbit install --global",
            "orbit init",
            "orbit tui",
            "orbit-ui --uninstall",
            "弃用",
            "v0.4",
        ):
            self.assertIn(required, zh)

        install = (ROOT / "INSTALL.md").read_text(encoding="utf-8")
        for required in (
            "scripts/install.sh",
            "scripts/install.ps1",
            "brew install orbit-harness/tap/orbit",
            "cargo binstall orbit-cli",
            "orbit install --global",
            "orbit init",
            "orbit update --dry-run",
            "orbit update --apply",
            "orbit guide trust",
            "trust.json",
            "not an OS kernel sandbox",
            "Deprecated in v0.3",
            "--uninstall",
        ):
            self.assertIn(required, install)

        update_skill = (ROOT / "skills/update-orbit/SKILL.md").read_text(encoding="utf-8")
        self.assertLessEqual(
            len(update_skill.split()),
            380,
            "update-orbit skill word budget exceeded",
        )
        self.assertIn("orbit update --dry-run", update_skill)
        self.assertIn("--apply", update_skill)
        self.assertIn("Usage: /update-orbit", update_skill)
        # Smoke check `sh` is available for installer docs on POSIX CI.
        if os.name == "posix":
            self.assertIsNotNone(shutil.which("sh"))


if __name__ == "__main__":
    unittest.main()
