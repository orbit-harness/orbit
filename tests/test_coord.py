"""Isolated, CPU-only tests. All writes are under TemporaryDirectory."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
HELPER = ROOT / "orbit/tools/coord.py"
SHARED_TEMPLATE = ROOT / "orbit/templates/SHARED.template.md"
spec = importlib.util.spec_from_file_location("coord", HELPER)
coord = importlib.util.module_from_spec(spec)
spec.loader.exec_module(coord)


@unittest.skipUnless(os.name == "posix", "local POSIX locking implementation")
class CoordinationTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="orbit-test-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        self.store = coord.Store(self.root)
        self.shared = SHARED_TEMPLATE.read_text()
        self.store.update(coord.SHARED, "missing", self.shared)
        self.board = ".orbit/tasks/task_a/state.md"
        self.store.update(self.board, "missing", "# Task A\n")
        self.store.update(".orbit/tasks/task_b/state.md", "missing", "# Task B\n")

    def cli(self, *args, content=None):
        return subprocess.run([sys.executable, str(HELPER), "--root", str(self.root), *args],
                              input=content, text=True, capture_output=True, timeout=10)

    def claim(self, resources=("host/worker_a/device/0",), task="task_a", session="session-a"):
        return self.store.change_claim("claim", task, session, resources, job="test job")

    def claims(self):
        return coord.parse_claims(self.store.snapshot(coord.SHARED)["content"])

    def test_snapshot_missing_is_read_only(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            result = coord.Store(root).snapshot("ORBIT.md")
            self.assertEqual(result, {"revision": "missing", "content": None})
            self.assertEqual(list(root.iterdir()), [])

    def test_create_update_noop_and_preserved_mode(self):
        snap = self.store.snapshot(self.board)
        result = self.store.update(self.board, snap["revision"], "# Updated\n")
        self.assertTrue(result["changed"])
        self.assertEqual(self.store.snapshot(self.board)["content"], "# Updated\n")
        path = self.root / self.board
        path.chmod(0o640)
        before = path.stat().st_ino
        self.assertFalse(self.store.update(self.board, result["revision"], "# Updated\n")["changed"])
        self.assertEqual(path.stat().st_ino, before)
        self.store.update(self.board, result["revision"], "# Second\n")
        self.assertEqual(path.stat().st_mode & 0o777, 0o640)

    def test_stale_update_cannot_overwrite(self):
        snap = self.store.snapshot(self.board)
        self.store.update(self.board, snap["revision"], "# Writer one\n")
        with self.assertRaises(coord.CoordinationError) as ctx:
            self.store.update(self.board, snap["revision"], "# Stale writer\n")
        self.assertEqual(ctx.exception.code, 3)
        self.assertEqual(self.store.snapshot(self.board)["content"], "# Writer one\n")
        with self.assertRaises(coord.CoordinationError):
            self.store.update(self.board, "missing", "# Accidental reset\n")

    def test_partial_resource_set_is_not_claimed(self):
        self.claim()
        before = self.store.read(coord.SHARED)
        with self.assertRaises(coord.CoordinationError):
            self.claim(("host/worker_a/port/tcp/8000", "host/worker_a/device/0/core/1"), "task_b", "session-b")
        self.assertEqual(self.store.read(coord.SHARED), before)
        self.assertEqual(len(self.claims()), 1)

    def test_resource_prefix_boundaries_and_workspace_scopes(self):
        self.claim(("host/worker_a/device/1", "workspace/main/files/src"))
        self.claim(("host/worker_a/device/10", "workspace/other/files/src"), "task_b", "session-b")
        with self.assertRaises(coord.CoordinationError):
            self.claim(("host/worker_a",))
        with self.assertRaises(coord.CoordinationError):
            self.claim(("workspace/main/files/src/module.py",))
        self.assertEqual(len(self.claims()), 2)

    def test_redundant_resources_rejected_atomically(self):
        for resources in (("host/a", "host/a"), ("host/a", "host/a/device/0")):
            with self.subTest(resources=resources), self.assertRaises(coord.CoordinationError):
                self.claim(resources)
        self.assertEqual(self.claims(), [])

    def test_namespace_validation(self):
        for value in ("/host/a", "host//a", "host/a/", "host/../a", "host/./a",
                      "host/a,b", "host/a|b", "host/a\nb", "host/a b", "single"):
            with self.subTest(value=value), self.assertRaises(coord.CoordinationError):
                self.claim((value,))
        self.assertEqual(self.claims(), [])

    def test_claim_needs_approved_task_and_shared_board(self):
        with self.assertRaises(coord.CoordinationError):
            self.claim(task="missing_task")
        (self.root / coord.SHARED).unlink()
        with self.assertRaises(coord.CoordinationError):
            self.claim()
        self.assertFalse((self.root / coord.SHARED).exists())

    def test_owner_checked_annotate_release_and_persistent_lock(self):
        result = self.claim()
        claim_id = result["claim"]
        for task, session in (("task_b", "session-a"), ("task_a", "session-b")):
            for action in ("release", "annotate"):
                with self.subTest(action=action), self.assertRaises(coord.CoordinationError):
                    self.store.change_claim(action, task, session, claim_id=claim_id, job="PID 1")
        self.store.change_claim("annotate", "task_a", "session-a", claim_id=claim_id, job="PID 123; log path")
        self.assertEqual(self.claims()[0]["job"], "PID 123; log path")
        self.store.change_claim("release", "task_a", "session-a", claim_id=claim_id)
        self.assertEqual(self.claims(), [])
        self.assertTrue(list((self.root / ".orbit/.locks").glob("*.lock")))
        with self.assertRaises(coord.CoordinationError):
            self.store.change_claim("release", "task_a", "session-a", claim_id=claim_id)

    def test_claim_preserves_surrounding_text_and_order(self):
        snap = self.store.snapshot(coord.SHARED)
        self.store.update(coord.SHARED, snap["revision"], snap["content"] + "\nProtected external evidence.\n")
        first = self.claim(("host/a",))["claim"]
        second = self.claim(("host/b",), "task_b", "session-b")["claim"]
        self.assertEqual([c["claim"] for c in self.claims()], [first, second])
        self.assertTrue(self.store.snapshot(coord.SHARED)["content"].endswith("Protected external evidence.\n"))

    def test_generic_update_cannot_edit_claims(self):
        self.claim()
        snap = self.store.snapshot(coord.SHARED)
        with self.assertRaises(coord.CoordinationError):
            self.store.update(coord.SHARED, snap["revision"], self.shared)
        self.assertEqual(self.store.snapshot(coord.SHARED), snap)
        # Protection notes may change without losing/reordering claim data.
        self.store.update(coord.SHARED, snap["revision"], snap["content"] + "\nNew protection.\n")
        self.assertEqual(len(self.claims()), 1)

    def test_new_claim_invalidates_stale_protection_update(self):
        snap = self.store.snapshot(coord.SHARED)
        self.claim()
        with self.assertRaises(coord.CoordinationError) as ctx:
            self.store.update(coord.SHARED, snap["revision"], snap["content"] + "\nProtection update\n")
        self.assertEqual(ctx.exception.code, 3)
        fresh = self.store.snapshot(coord.SHARED)
        self.store.update(coord.SHARED, fresh["revision"], fresh["content"] + "\nProtection update\n")
        self.assertEqual(len(self.claims()), 1)

    def test_invalid_shared_state_fails_closed(self):
        for content in ("legacy board", self.shared + coord.START,
                        self.shared.replace(coord.SEPARATOR, "| malformed |")):
            with self.subTest(content=content[:20]):
                # Simulates an uncooperative editor; the helper must not reset it.
                (self.root / coord.SHARED).write_text(content)
                with self.assertRaises(coord.CoordinationError):
                    self.claim()
                with self.assertRaises(coord.CoordinationError):
                    self.store.snapshot(coord.SHARED)
                self.assertEqual((self.root / coord.SHARED).read_text(), content)

    def test_duplicate_claims_invalid_timestamps_and_overlap_fail_closed(self):
        self.claim()
        text = self.store.snapshot(coord.SHARED)["content"]
        rows = coord.parse_claims(text)
        cases = []
        cases.append(coord.render_claims(text, rows + rows))
        bad = dict(rows[0], since="yesterday")
        cases.append(coord.render_claims(text, [bad]))
        bad = dict(rows[0], claim="1" * 32, resources=["host/worker_a/device/0/core/1"])
        cases.append(coord.render_claims(text, rows + [bad]))
        for content in cases:
            with self.subTest(content=content[-40:]), self.assertRaises(coord.CoordinationError):
                coord.parse_claims(content)

    def test_disallowed_targets_and_task_ids(self):
        for target in ("README.md", "../outside.md", "/tmp/outside.md", ".orbit/shared/../x.md",
                       ".orbit/tasks/task_a/README.md", ".coworkers/state/tasks/task_a.md",
                       ".orbit/tasks/bad-task/state.md"):
            with self.subTest(target=target), self.assertRaises(coord.CoordinationError):
                self.store.update(target, "missing", "must not write")
        for task in ("Task", "a__b", "../x", "x" * 65):
            with self.subTest(task=task), self.assertRaises(coord.CoordinationError):
                self.claim(task=task)

    def test_symlink_target_and_parent_are_rejected(self):
        outside = self.root / "outside.md"
        outside.write_text("protected")
        board = self.root / self.board
        board.unlink()
        board.symlink_to(outside)
        with self.assertRaises(coord.CoordinationError):
            self.store.snapshot(self.board)
        self.assertEqual(outside.read_text(), "protected")
        board.unlink()
        task_dir = board.parent
        task_dir.rmdir()
        task_dir.symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(coord.CoordinationError):
            self.store.update(self.board, "missing", "no")
        self.assertFalse((self.root / "state.md").exists())

    def test_noncanonical_root_and_cross_device_guard(self):
        with self.assertRaises(coord.CoordinationError):
            coord.Store(str(self.root / ".orbit" / ".."))
        # Exercise the guard without creating a mount or touching host resources.
        self.store.device += 1
        with self.assertRaises(coord.CoordinationError):
            self.store.snapshot(self.board)

    def test_symlink_root_and_hardlinked_target_are_rejected(self):
        alias = self.root / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(coord.CoordinationError):
            coord.Store(alias)
        os.link(self.root / self.board, self.root / "hardlink")
        with self.assertRaises(coord.CoordinationError):
            self.store.snapshot(self.board)

    def test_symlink_lock_is_rejected(self):
        name = ".orbit/tasks/task_c/state.md"
        key = hashlib.sha256(name.encode()).hexdigest()
        lock = self.root / f".orbit/.locks/{key}.lock"
        lock.symlink_to(self.root / self.board)
        with self.assertRaises(coord.CoordinationError):
            self.store.update(name, "missing", "# C\n")
        self.assertEqual(self.store.snapshot(self.board)["content"], "# Task A\n")

    def test_write_failure_preserves_old_file_and_cleans_temporary(self):
        snapshot = self.store.snapshot(self.board)
        with patch.object(coord.os, "replace", side_effect=OSError("simulated failure")):
            with self.assertRaises(OSError):
                self.store.update(self.board, snapshot["revision"], "new")
        self.assertEqual(self.store.snapshot(self.board), snapshot)
        self.assertEqual(list((self.root / self.board).parent.glob(".coord-*")), [])

    def test_size_bound_and_utf8_errors(self):
        snap = self.store.snapshot(self.board)
        with self.assertRaises(coord.CoordinationError):
            self.store.update(self.board, snap["revision"], "x" * (coord.MAX_BYTES + 1))
        (self.root / self.board).write_bytes(b"\xff")
        result = self.cli("snapshot", self.board)
        self.assertEqual(result.returncode, 2)
        self.assertIn("error", json.loads(result.stderr))
        self.assertNotIn("Traceback", result.stderr)

    def test_busy_lock_is_bounded_and_other_board_can_progress(self):
        with self.store.lock(self.board):
            start = time.monotonic()
            result = self.cli("--timeout", "0.05", "update", self.board,
                              "--expected", self.store.snapshot(self.board)["revision"], content="new")
            self.assertEqual(result.returncode, 4, result.stderr)
            self.assertLess(time.monotonic() - start, 3)
            other = self.cli("update", ".orbit/tasks/task_c/state.md", "--expected", "missing", content="# C\n")
            self.assertEqual(other.returncode, 0, other.stderr)

    def test_unsupported_platform_fails_explicitly(self):
        with patch.object(coord, "fcntl", None):
            with self.assertRaisesRegex(coord.CoordinationError, "unsupported platform"):
                coord.Store(self.root)

    def test_post_replace_io_error_requires_snapshot_not_blind_retry(self):
        snap = self.store.snapshot(self.board)
        original_fsync = coord.os.fsync
        calls = 0

        def fail_directory_sync(fd):
            nonlocal calls
            calls += 1
            if calls == 2:
                raise OSError("simulated directory sync failure after replace")
            return original_fsync(fd)

        with patch.object(coord.os, "fsync", side_effect=fail_directory_sync):
            with self.assertRaises(OSError):
                self.store.update(self.board, snap["revision"], "# Already replaced\n")
        self.assertEqual(self.store.snapshot(self.board)["content"], "# Already replaced\n")
        with self.assertRaises(coord.CoordinationError):
            self.store.update(self.board, snap["revision"], "# Blind retry\n")

    def test_timeout_validation(self):
        for value in (-1, 31, float("nan"), float("inf")):
            with self.subTest(value=value), self.assertRaises(coord.CoordinationError):
                coord.Store(self.root, value)

    def test_simultaneous_cas_writers_one_wins(self):
        expected = self.store.snapshot(self.board)["revision"]
        processes = []
        with self.store.lock(self.board):
            for text in ("# One\n", "# Two\n"):
                process = subprocess.Popen([sys.executable, str(HELPER), "--root", str(self.root),
                                            "update", self.board, "--expected", expected],
                                           stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                           stderr=subprocess.PIPE, text=True)
                process.stdin.write(text)
                process.stdin.close()
                process.stdin = None
                processes.append(process)
            time.sleep(0.1)
        for process in processes:
            process.communicate(timeout=10)
        self.assertEqual(sorted(p.returncode for p in processes), [0, 3])
        self.assertIn(self.store.snapshot(self.board)["content"], ("# One\n", "# Two\n"))

    def test_parallel_first_time_task_creation(self):
        fresh = self.root / "fresh"
        fresh.mkdir()
        processes = []
        for task in ("task_a", "task_b"):
            process = subprocess.Popen([sys.executable, str(HELPER), "--root", str(fresh), "update",
                                        f".orbit/tasks/{task}/state.md", "--expected", "missing"],
                                       stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, text=True)
            process.stdin.write(f"# {task}\n")
            process.stdin.close()
            process.stdin = None
            processes.append(process)
        for process in processes:
            _, error = process.communicate(timeout=10)
            self.assertEqual(process.returncode, 0, error)
        self.assertEqual(len(list((fresh / ".orbit/tasks").glob("*/state.md"))), 2)

    def test_simultaneous_claims_one_wins(self):
        processes = []
        with self.store.lock(coord.SHARED):
            for task in ("task_a", "task_b"):
                processes.append(subprocess.Popen([sys.executable, str(HELPER), "--root", str(self.root),
                                                    "claim", "--task", task, "--session", task,
                                                    "--resource", "host/shared/device/0"],
                                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True))
            time.sleep(0.1)
        for process in processes:
            process.communicate(timeout=10)
        self.assertEqual(sorted(p.returncode for p in processes), [0, 3])
        self.assertEqual(len(self.claims()), 1)

    def test_crashed_lock_holder_does_not_erase_reservation(self):
        self.claim()
        code = (f"import sys,time; sys.path.insert(0, {str(HELPER.parent)!r}); import coord; "
                f"store=coord.Store({str(self.root)!r}); "
                "\nwith store.lock(coord.SHARED):\n print('ready', flush=True)\n time.sleep(30)\n")
        process = subprocess.Popen([sys.executable, "-c", code], stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True)
        try:
            ready, _, _ = select.select([process.stdout], [], [], 5)
            self.assertTrue(ready, "child failed to acquire lock in time")
            self.assertEqual(process.stdout.readline().strip(), "ready")
            blocked = self.cli("--timeout", "0", "claim", "--task", "task_b", "--session", "b",
                               "--resource", "host/free/device/0")
            self.assertEqual(blocked.returncode, 4, blocked.stderr)
        finally:
            process.kill()  # Only this test's child, never a project/device process.
            process.communicate(timeout=5)
        with self.store.lock(coord.SHARED):
            self.assertEqual(len(self.claims()), 1)
        with self.assertRaises(coord.CoordinationError):
            self.claim(task="task_b", session="b")

    def test_cli_round_trip(self):
        snap = self.cli("snapshot", self.board)
        self.assertEqual(snap.returncode, 0)
        expected = json.loads(snap.stdout)["revision"]
        result = self.cli("update", self.board, "--expected", expected, content="# CLI\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        claim = self.cli("claim", "--task", "task_a", "--session", "cli",
                         "--resource", "host/cli/port/tcp/8000")
        self.assertEqual(claim.returncode, 0, claim.stderr)
        claim_id = json.loads(claim.stdout)["claim"]
        note = self.cli("annotate", "--task", "task_a", "--session", "cli", "--claim", claim_id, "--job", "PID 99")
        self.assertEqual(note.returncode, 0, note.stderr)
        release = self.cli("release", "--task", "task_a", "--session", "cli", "--claim", claim_id)
        self.assertEqual(release.returncode, 0, release.stderr)

    def test_init_task_status_handoff_and_decide_round_trip(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        init = self.cli("init-task", "--task", "multi_agent_bus",
                        "--goal", "Verify ergonomic commands", "--planner", "planner/claude-1")
        self.assertEqual(init.returncode, 0, init.stderr)
        payload = json.loads(init.stdout)
        self.assertTrue(payload["record_created"])
        self.assertTrue((self.root / ".orbit/tasks/multi_agent_bus/README.md").is_file())
        self.assertTrue((self.root / ".orbit/tasks/README.md").is_file())
        self.assertIn("| multi_agent_bus |", self.store.snapshot("ORBIT.md")["content"])
        # Duplicate init-task fails closed with stale/conflict exit 3.
        dup = self.cli("init-task", "--task", "multi_agent_bus", "--goal", "Duplicate")
        self.assertEqual(dup.returncode, 3)

        ho = self.cli("handoff", "--task", "multi_agent_bus", "--by", "planner/claude-1",
                      "--state", "running", "--stage", "01_core",
                      "--next", "executor/codex-1 — run regression suite",
                      "--blocker", "waiting on GPU 0", "--msg", "core code ready", "--print-prompt")
        self.assertEqual(ho.returncode, 0, ho.stderr)
        ho_data = json.loads(ho.stdout)
        self.assertEqual(ho_data["state"], "running")
        self.assertIn("multi_agent_bus", ho_data["pickup_prompt"])

        dec = self.cli("decide", "--task", "multi_agent_bus", "--by", "executor/codex-1",
                       "--blocker", "", "--msg", "keep stdlib only; no deps; tests pass")
        self.assertEqual(dec.returncode, 0, dec.stderr)

        st_json = self.cli("status")
        self.assertEqual(st_json.returncode, 0, st_json.stderr)
        status = json.loads(st_json.stdout)
        row = next(t for t in status["tasks"] if t["task"] == "multi_agent_bus")
        self.assertEqual(row["state"], "running")
        self.assertEqual(row["stage"], "01_core")
        self.assertEqual(row["blocked"], "")
        st_text = self.cli("status", "--format", "text")
        self.assertEqual(st_text.returncode, 0, st_text.stderr)
        self.assertIn("multi_agent_bus [running]", st_text.stdout)

    def test_concurrent_handoffs_and_decisions_both_preserved(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        self.store.init_task("parallel_ho", "Concurrent append check", "planner/agy-1")
        board = ".orbit/tasks/parallel_ho/state.md"
        procs = []
        with self.store.lock(board):
            procs.append(subprocess.Popen(
                [sys.executable, str(HELPER), "--root", str(self.root), "handoff",
                 "--task", "parallel_ho", "--by", "executor/codex-1", "--msg", "worker one finished"],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True))
            procs.append(subprocess.Popen(
                [sys.executable, str(HELPER), "--root", str(self.root), "decide",
                 "--task", "parallel_ho", "--by", "reviewer/pi-1", "--msg", "approved diff"],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True))
            time.sleep(0.1)
        for p in procs:
            _, err = p.communicate(timeout=10)
            self.assertEqual(p.returncode, 0, err)
        content = self.store.snapshot(board)["content"]
        self.assertIn("executor/codex-1 — worker one finished", content)
        self.assertIn("reviewer/pi-1 — approved diff", content)

    def test_auto_root_resolves_from_regular_and_linked_git_worktrees(self):
        import shutil
        if not shutil.which("git"):
            self.skipTest("git not available")
        repo = self.root / "gitrepo"
        wt = self.root / "gitwt"
        repo.mkdir()
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        git = lambda cwd, *a: subprocess.run(
            ["git", "-c", "user.name=T", "-c", "user.email=t@invalid",
             "-c", "commit.gpgSign=false", *a],
            cwd=cwd, env=env, text=True, capture_output=True, check=True, timeout=15)
        git(repo, "init", "-q", "--template=")
        (repo / "f.txt").write_text("x\n")
        git(repo, "add", "f.txt")
        git(repo, "commit", "-qm", "init")
        git(repo, "worktree", "add", "-qb", "task/auto", str(wt))
        coord.Store(repo).update(coord.SHARED, "missing", self.shared)
        for cwd in (repo, wt):
            proc = subprocess.run([sys.executable, str(HELPER), "status"],
                                  cwd=cwd, env=env, text=True, capture_output=True, timeout=10)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual(json.loads(proc.stdout)["root"], str(repo.resolve()))

    def test_close_task_guards_claims_and_record_then_closes_cleanly(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        self.store.init_task("close_me", "End-to-end closure test", "planner/agy-1")
        self.store.init_task("keep_me", "Sibling task stays indexed", "planner/agy-1")
        claim_id = self.claim(("host/node0/device/0",), task="close_me", session="exec-1")["claim"]

        # Refuses to close while active claims remain (exit 3), preserving board & index.
        blocked = self.cli("close-task", "--task", "close_me", "--by", "planner/agy-1",
                           "--verdict", "tests green")
        self.assertEqual(blocked.returncode, 3, blocked.stderr)
        self.assertIn("| close_me |", self.store.snapshot("ORBIT.md")["content"])

        # Release claim, remove durable record -> fails closed (exit 2).
        self.store.change_claim("release", "close_me", "exec-1", claim_id=claim_id)
        rec = self.root / ".orbit/tasks/close_me/README.md"
        rec_text = rec.read_text()
        rec.unlink()
        missing_rec = self.cli("close-task", "--task", "close_me", "--by", "planner/agy-1",
                               "--verdict", "tests green")
        self.assertEqual(missing_rec.returncode, 2, missing_rec.stderr)

        # Support linked-worktree --record path.
        wt_rec = self.root / "wt/.orbit/tasks/close_me/README.md"
        wt_rec.parent.mkdir(parents=True)
        wt_rec.write_text(rec_text)
        closed = self.cli("close-task", "--task", "close_me", "--by", "planner/agy-1",
                          "--verdict", "52/52 tests pass", "--disposition", "scratch deleted",
                          "--record", str(wt_rec))
        self.assertEqual(closed.returncode, 0, closed.stderr)
        data = json.loads(closed.stdout)
        self.assertEqual(data["outcome"], "done")
        self.assertTrue(data["index_removed"])
        self.assertTrue(data["archived"])
        board_text = self.store.snapshot(".orbit/tasks/close_me/state.md")["content"]
        self.assertIn("- State: done", board_text)
        self.assertIn("closed (done): 52/52 tests pass", board_text)
        self.assertIn("scratch deleted", board_text)
        index_text = self.store.snapshot("ORBIT.md")["content"]
        self.assertNotIn("| close_me |", index_text)
        self.assertIn("| keep_me |", index_text)
        archive_text = self.store.snapshot(coord.TASKS_INDEX)["content"]
        self.assertIn("| close_me | done |", archive_text)

        # Default status hides closed tasks and summarizes count; --all shows them.
        st_active = self.cli("status", "--format", "text").stdout
        self.assertNotIn("close_me [done]", st_active)
        self.assertIn("keep_me [ready]", st_active)
        self.assertIn("Closed tasks: 1 (pass --all", st_active)
        st_all = self.cli("status", "--format", "text", "--all").stdout
        self.assertIn("close_me [done]", st_all)
        self.assertIn("keep_me [ready]", st_all)
        self.assertNotIn("Closed tasks:", st_all)

        # Cancelled outcome also works cleanly.
        canc = self.cli("close-task", "--task", "keep_me", "--by", "planner/agy-1",
                        "--outcome", "cancelled", "--verdict", "superseded by design change")
        self.assertEqual(canc.returncode, 0, canc.stderr)
        self.assertIn("- State: cancelled", self.store.snapshot(".orbit/tasks/keep_me/state.md")["content"])
        self.assertIn("| keep_me | cancelled |", self.store.snapshot(coord.TASKS_INDEX)["content"])

    def test_fork_task_keeps_origin_untouched_and_carries_context(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        self.store.init_task("origin_task", "Cut cold-start latency", "planner/agy-1", workspace="/repo/main; rev 4b10e9c")
        self.store.record_entry("origin_task", "decision", "planner/agy-1", "Keep checkpoint format unchanged")
        self.store.record_entry("origin_task", "handoff", "executor/codex-1", "Baseline 18.4s on GPU 0", state="running")
        self.claim(("host/node0/device/0",), task="origin_task", session="exec-1")

        origin_board_before = (self.root / ".orbit/tasks/origin_task/state.md").read_bytes()
        origin_readme_before = (self.root / ".orbit/tasks/origin_task/README.md").read_bytes()
        shared_before = (self.root / coord.SHARED).read_bytes()

        forked = self.cli(
            "fork-task", "--from", "origin_task", "--task", "forked_plan",
            "--goal", "Prototype async prefetch without blocking main task",
            "--planner", "planner/claude-2",
            "--context", "Baseline 18.4s at rev 4b10e9c; GPU 0 busy on origin",
            "--copy-decisions",
        )
        self.assertEqual(forked.returncode, 0, forked.stderr)
        data = json.loads(forked.stdout)
        self.assertEqual(data["source"], "origin_task")
        self.assertEqual(data["task"], "forked_plan")
        self.assertTrue(data["record_created"])
        self.assertEqual(data["decisions_copied"], 1)

        # Origin board, origin README, and shared claims must be byte-for-byte untouched.
        self.assertEqual((self.root / ".orbit/tasks/origin_task/state.md").read_bytes(), origin_board_before)
        self.assertEqual((self.root / ".orbit/tasks/origin_task/README.md").read_bytes(), origin_readme_before)
        self.assertEqual((self.root / coord.SHARED).read_bytes(), shared_before)

        board = self.store.snapshot(".orbit/tasks/forked_plan/state.md")["content"]
        self.assertIn("- Forked from: origin_task", board)
        self.assertIn("- State: ready", board)
        self.assertIn("- Planner: planner/claude-2", board)
        self.assertIn("- Workspace: /repo/main; rev 4b10e9c", board)
        self.assertIn("Keep checkpoint format unchanged", board)
        self.assertIn("Baseline 18.4s at rev 4b10e9c", board)
        self.assertNotIn("Baseline 18.4s on GPU 0", board)  # handoffs are not copied

        record = (self.root / ".orbit/tasks/forked_plan/README.md").read_text()
        self.assertIn("Forked from: `origin_task`", record)
        self.assertIn("Baseline 18.4s at rev 4b10e9c", record)

        index = self.store.snapshot("ORBIT.md")["content"]
        self.assertIn("| origin_task |", index)
        self.assertIn("| forked_plan |", index)

        # Duplicate target fails with exit 3; missing source and self-fork fail with exit 2.
        dup = self.cli("fork-task", "--from", "origin_task", "--task", "forked_plan")
        self.assertEqual(dup.returncode, 3, dup.stderr)
        missing = self.cli("fork-task", "--from", "no_such_task", "--task", "forked_two")
        self.assertEqual(missing.returncode, 2, missing.stderr)
        same = self.cli("fork-task", "--from", "origin_task", "--task", "origin_task")
        self.assertEqual(same.returncode, 2, same.stderr)

    def test_status_parses_bold_labels_backtick_state_and_status_alias(self):
        self.store.update(
            ".orbit/tasks/styled_board/state.md",
            "missing",
            "# Task: styled_board\n\n## Snapshot\n\n"
            "- **Status:** `running`\n"
            "- **Stage:** 02_bisect\n"
            "- **Next:** `Executor` — run canary\n"
            "- **Purpose:** Isolate FP16 accuracy gap\n",
        )
        self.store.update(
            ".orbit/tasks/backtick_state/state.md",
            "missing",
            "# Task: backtick_state\n\n## Snapshot\n\n"
            "- State: `review`\n"
            "- Next: **important** verify diff\n",
        )
        # Historical README-only task folder and binary runs/ must not break status().
        only_rec = self.root / ".orbit/tasks/archive_only"
        only_rec.mkdir(parents=True)
        (only_rec / "README.md").write_bytes(b"\xffARCHIVE_ONLY")
        summary = self.store.status()
        by_id = {t["task"]: t for t in summary["tasks"]}
        self.assertNotIn("archive_only", by_id)
        self.assertEqual(summary["closed_tasks"], 1)
        self.assertEqual(by_id["styled_board"]["state"], "running")
        self.assertEqual(by_id["styled_board"]["stage"], "02_bisect")
        self.assertEqual(by_id["styled_board"]["next"], "`Executor` — run canary")
        self.assertEqual(by_id["backtick_state"]["state"], "review")
        self.assertEqual(by_id["backtick_state"]["next"], "**important** verify diff")

        all_summary = self.store.status(include_closed=True)
        all_by_id = {t["task"]: t for t in all_summary["tasks"]}
        self.assertIn("archive_only", all_by_id)
        self.assertEqual(all_by_id["archive_only"]["state"], "archived")
        self.assertTrue(all_by_id["archive_only"].get("archived_only"))

    def test_init_task_and_fork_task_solo_mode(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)

        # Default mode remains cowork.
        cw = self.cli("init-task", "--task", "cw_task", "--goal", "Multi-agent feature", "--planner", "planner/agy-1")
        self.assertEqual(cw.returncode, 0, cw.stderr)
        self.assertEqual(json.loads(cw.stdout)["mode"], "cowork")
        cw_board = self.store.snapshot(".orbit/tasks/cw_task/state.md")["content"]
        self.assertIn("- Mode: cowork", cw_board)
        self.assertIn("- Executors:", cw_board)

        # Opt-in solo mode keeps a task board without Planner/Executor split.
        solo = self.cli("init-task", "--task", "solo_fix", "--mode", "solo",
                        "--goal", "Fix flaky timeout in one session", "--owner", "solo/agy-1")
        self.assertEqual(solo.returncode, 0, solo.stderr)
        self.assertEqual(json.loads(solo.stdout)["mode"], "solo")
        solo_board = self.store.snapshot(".orbit/tasks/solo_fix/state.md")["content"]
        self.assertIn("- Mode: solo", solo_board)
        self.assertIn("- Owner: solo/agy-1", solo_board)
        self.assertNotIn("- Executors:", solo_board)

        # status --format text tags (solo) and leaves cowork clean.
        st_text = self.cli("status", "--format", "text")
        self.assertEqual(st_text.returncode, 0, st_text.stderr)
        self.assertIn("solo_fix [ready] (solo)", st_text.stdout)
        self.assertIn("cw_task [ready] stage=", st_text.stdout)

        # fork-task inherits solo mode by default and can escalate to cowork with --mode cowork.
        f_solo = self.cli("fork-task", "--from", "solo_fix", "--task", "solo_branch", "--owner", "solo/agy-2")
        self.assertEqual(f_solo.returncode, 0, f_solo.stderr)
        self.assertEqual(json.loads(f_solo.stdout)["mode"], "solo")
        f_cw = self.cli("fork-task", "--from", "solo_fix", "--task", "cw_escalated",
                        "--mode", "cowork", "--planner", "planner/agy-1")
        self.assertEqual(f_cw.returncode, 0, f_cw.stderr)
        self.assertEqual(json.loads(f_cw.stdout)["mode"], "cowork")
        self.assertIn("- Executors:", self.store.snapshot(".orbit/tasks/cw_escalated/state.md")["content"])

        # Solo task supports milestone logging and clean close-task.
        self.assertEqual(self.cli("handoff", "--task", "solo_fix", "--by", "solo/agy-1",
                                  "--state", "running", "--msg", "Self-check pytest passed").returncode, 0)
        closed = self.cli("close-task", "--task", "solo_fix", "--by", "solo/agy-1",
                          "--verdict", "Self-check passed; no regressions")
        self.assertEqual(closed.returncode, 0, closed.stderr)
        self.assertIn("- State: done", self.store.snapshot(".orbit/tasks/solo_fix/state.md")["content"])

    def test_handoff_warnings_and_lossless_compact_task(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        self.store.init_task("long_task", "20-sprint feature", "planner/agy-1")
        self.store.record_entry("long_task", "decision", "planner/agy-1", "Binding constraint D1")
        self.store.record_entry("long_task", "decision", "planner/agy-1", "Binding constraint D2")

        for i in range(1, 18):
            res = self.cli("handoff", "--task", "long_task", "--by", "executor/codex-1", "--msg", f"sprint_{i:02d} done")
            self.assertEqual(res.returncode, 0, res.stderr)
            payload = json.loads(res.stdout)
            if i <= 15:
                self.assertNotIn("warnings", payload)
            else:
                self.assertIn("warnings", payload)
                self.assertTrue(any("compact-task" in w for w in payload["warnings"]))

        compacted = self.cli("compact-task", "--task", "long_task", "--keep-handoffs", "5")
        self.assertEqual(compacted.returncode, 0, compacted.stderr)
        data = json.loads(compacted.stdout)
        self.assertTrue(data["changed"])
        self.assertEqual(data["archived"], 12)
        self.assertEqual(data["remaining_handoffs"], 5)

        board = self.store.snapshot(".orbit/tasks/long_task/state.md")["content"]
        self.assertIn("Binding constraint D1", board)
        self.assertIn("Binding constraint D2", board)
        self.assertNotIn("sprint_01 done", board)
        self.assertNotIn("sprint_12 done", board)
        self.assertIn("sprint_13 done", board)
        self.assertIn("sprint_17 done", board)

        history = (self.root / ".orbit/tasks/long_task/history.md").read_text()
        self.assertIn("sprint_01 done", history)
        self.assertIn("sprint_12 done", history)
        self.assertNotIn("sprint_13 done", history)

        # Second compact with same limit is a clean no-op.
        noop = self.cli("compact-task", "--task", "long_task", "--keep-handoffs", "5")
        self.assertEqual(noop.returncode, 0, noop.stderr)
        self.assertFalse(json.loads(noop.stdout)["changed"])

    def test_claim_pid_ttl_and_advisory_stale_hints_in_status(self):
        # Obtain a guaranteed-dead local PID by spawning and waiting on a trivial subprocess.
        proc = subprocess.Popen([sys.executable, "-c", "pass"])
        dead_pid = proc.pid
        proc.wait(timeout=10)

        dead_claim = self.cli(
            "claim", "--task", "task_a", "--session", "exec-dead",
            "--resource", "host/node0/device/0", "--pid", str(dead_pid), "--ttl", "60", "--job", "soak bench",
        )
        self.assertEqual(dead_claim.returncode, 0, dead_claim.stderr)
        dead_id = json.loads(dead_claim.stdout)["claim"]

        live_claim = self.cli(
            "claim", "--task", "task_b", "--session", "exec-live",
            "--resource", "host/node0/device/1", "--pid", str(os.getpid()), "--ttl", "60", "--job", "active run",
        )
        self.assertEqual(live_claim.returncode, 0, live_claim.stderr)
        live_id = json.loads(live_claim.stdout)["claim"]

        # Status flags dead PID as advisory [STALE?] without auto-releasing it.
        st_json = json.loads(self.cli("status").stdout)
        claims_by_id = {c["claim"]: c for c in st_json["claims"]}
        self.assertIn(dead_id, claims_by_id)
        self.assertTrue(any("not running" in h for h in claims_by_id[dead_id].get("stale_hints", [])))
        self.assertNotIn("stale_hints", claims_by_id[live_id])

        st_text = self.cli("status", "--format", "text").stdout
        self.assertIn(f"[STALE? pid {dead_pid} not running", st_text)
        live_line = next(line for line in st_text.splitlines() if "exec-live" in line)
        self.assertNotIn("[STALE?", live_line)

        # Annotate supports --pid / --ttl without requiring --job, and rejects all-empty annotate.
        ann = self.cli("annotate", "--task", "task_a", "--session", "exec-dead",
                       "--claim", dead_id, "--pid", str(os.getpid()), "--ttl", "120")
        self.assertEqual(ann.returncode, 0, ann.stderr)
        self.assertNotIn("stale_hints", json.loads(self.cli("status").stdout)["claims"][0])
        bad_ann = self.cli("annotate", "--task", "task_a", "--session", "exec-dead", "--claim", dead_id)
        self.assertEqual(bad_ann.returncode, 2)

        # Deterministic TTL expiration check.
        from datetime import datetime as _dt
        hints = coord._claim_stale_hints(
            {"since": "2026-12-01 10:00", "job": "ttl=30m; bench"},
            now=_dt(2026, 12, 1, 11, 5),
        )
        self.assertEqual(hints, ["age 65m > ttl 30m"])

    def test_migrate_layout_guards_active_claims_and_migrates_v2_cleanly(self):
        v2 = self.root / "v2repo"
        (v2 / ".coworkers/state/tasks").mkdir(parents=True)
        (v2 / ".coworkers/state/locks").mkdir(parents=True)
        (v2 / ".coworkers/state/locks/abc.lock").write_text("")
        (v2 / "ORBIT.md").write_text(
            "# ORBIT\nLayout: task-scoped v2.\nShared: `.coworkers/state/shared.md`\n"
            "Task state lives at `.coworkers/state/tasks/<task_id>.md`.\n\n"
            "## Active task index\n\n| Added | Task ID | Purpose | State board |\n|---|---|---|---|\n"
            "| 2026-12-01 | legacy_task | Migrate me | `.coworkers/state/tasks/legacy_task.md` |\n"
        )
        active_shared = coord.render_claims(
            self.shared,
            [{"claim": "a" * 32, "task": "legacy_task", "session": "s1",
              "resources": ["host/n0/device/0"], "since": "2026-12-01 10:00", "job": "busy"}],
        )
        (v2 / ".coworkers/state/shared.md").write_text(active_shared)
        (v2 / ".coworkers/state/tasks/legacy_task.md").write_text(
            "# Task: legacy_task\n\n## Current state\n\n- State: review\n- Stage: 01_test\n"
            "- Next: planner — review\n- Dependencies: register in `shared.md` (`shared.md`)\n"
        )
        (v2 / "local_tests/legacy_task/run_01").mkdir(parents=True)
        (v2 / "local_tests/legacy_task/run_01/trace.json").write_text("{}\n")

        # Refuses while legacy claims are active (paused-writer gate, exit 3).
        blocked = subprocess.run(
            [sys.executable, str(HELPER), "--root", str(v2), "migrate-layout", "--apply"],
            capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(blocked.returncode, 3, blocked.stderr)

        # Clear active claims; dry-run reports changes without writing.
        (v2 / ".coworkers/state/shared.md").write_text(self.shared)
        dry = subprocess.run(
            [sys.executable, str(HELPER), "--root", str(v2), "migrate-layout", "--dry-run"],
            capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(dry.returncode, 0, dry.stderr)
        dry_data = json.loads(dry.stdout)
        self.assertFalse(dry_data["applied"])
        self.assertTrue(dry_data["moved_shared"])
        self.assertEqual(len(dry_data["moved_boards"]), 1)
        self.assertTrue((v2 / ".coworkers/state/shared.md").exists())
        self.assertFalse((v2 / ".orbit/shared/README.md").exists())

        # Apply with --move-local-tests moves shared, task boards, and local_tests cleanly.
        applied = subprocess.run(
            [sys.executable, str(HELPER), "--root", str(v2), "migrate-layout", "--apply", "--move-local-tests"],
            capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(applied.returncode, 0, applied.stderr)
        self.assertTrue((v2 / ".orbit/shared/README.md").is_file())
        self.assertTrue((v2 / ".orbit/tasks/README.md").is_file())
        self.assertTrue((v2 / ".orbit/tasks/legacy_task/state.md").is_file())
        self.assertTrue((v2 / ".orbit/tasks/legacy_task/stages").is_dir())
        self.assertTrue((v2 / ".orbit/tasks/legacy_task/runs/run_01/trace.json").is_file())
        self.assertFalse((v2 / ".coworkers/state").exists())
        self.assertFalse((v2 / "local_tests").exists())
        self.assertIn(".orbit/tasks/<task_id>/state.md", (v2 / "ORBIT.md").read_text())
        self.assertIn(".orbit/tasks/legacy_task/state.md", (v2 / "ORBIT.md").read_text())
        migrated_board = (v2 / ".orbit/tasks/legacy_task/state.md").read_text()
        self.assertIn("in `.orbit/shared/README.md` (`.orbit/shared/README.md`)", migrated_board)
        self.assertNotIn("`shared.md`", migrated_board)
        st = coord.Store(v2).status()
        self.assertEqual([t["task"] for t in st["tasks"]], ["legacy_task"])

    def test_task_dir_scaffolding_msg_validation_and_stage_warnings(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)

        init = self.cli("init-task", "--task", "stage_task", "--goal", "Multi-stage feature", "--planner", "planner/p1")
        self.assertEqual(init.returncode, 0, init.stderr)
        self.assertTrue((self.root / ".orbit/tasks/stage_task/stages").is_dir())
        self.assertTrue((self.root / ".orbit/tasks/stage_task/runs").is_dir())

        forked = self.cli("fork-task", "--from", "stage_task", "--task", "stage_fork", "--planner", "planner/p2")
        self.assertEqual(forked.returncode, 0, forked.stderr)
        self.assertTrue((self.root / ".orbit/tasks/stage_fork/stages").is_dir())
        self.assertTrue((self.root / ".orbit/tasks/stage_fork/runs").is_dir())

        # Bullet --msg supports >512 chars and '|' (up to 1024), and reports a clear error above 1024.
        long_ok = "A" * 600 + " | metric=ok"
        ok_dec = self.cli("decide", "--task", "stage_task", "--by", "planner/p1", "--msg", long_ok)
        self.assertEqual(ok_dec.returncode, 0, ok_dec.stderr)
        too_long = self.cli("decide", "--task", "stage_task", "--by", "planner/p1", "--msg", "B" * 1025)
        self.assertEqual(too_long.returncode, 2)
        self.assertIn("--msg exceeds 1024 characters", too_long.stderr)
        self.assertNotIn("table cell", too_long.stderr)

        # Advancing stage with empty stages/ and older README.md emits both soft warnings.
        readme_path = self.root / ".orbit/tasks/stage_task/README.md"
        board_path = self.root / ".orbit/tasks/stage_task/state.md"
        old_ts = board_path.stat().st_mtime - 120
        os.utime(readme_path, (old_ts, old_ts))
        adv = self.cli("handoff", "--task", "stage_task", "--by", "planner/p1",
                       "--stage", "stage_2_gpu", "--msg", "Advancing to stage 2")
        self.assertEqual(adv.returncode, 0, adv.stderr)
        warns = json.loads(adv.stdout).get("warnings", [])
        self.assertTrue(any("stages/" in w for w in warns), warns)
        self.assertTrue(any("README.md" in w for w in warns), warns)

        # Adding a stage file and refreshing README.md clears both warnings on next transition.
        (self.root / ".orbit/tasks/stage_task/stages/02_gpu.md").write_text("# Stage 2\n")
        fresh_ts = board_path.stat().st_mtime + 10
        os.utime(readme_path, (fresh_ts, fresh_ts))
        clean = self.cli("handoff", "--task", "stage_task", "--by", "planner/p1",
                         "--stage", "stage_3_perf", "--msg", "Stage 2 done; moving to stage 3")
        self.assertEqual(clean.returncode, 0, clean.stderr)
        self.assertNotIn("warnings", json.loads(clean.stdout))

    def test_guarded_handoff_and_decide_cas_and_terminal_bypass_blocked(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        self.store.init_task("cas_task", "Guarded transitions", "planner/p1")
        board = ".orbit/tasks/cas_task/state.md"

        first = self.cli(
            "handoff", "--task", "cas_task", "--by", "planner/p1",
            "--state", "running", "--stage", "01_impl",
            "--next", "executor/e1 — run slice", "--msg", "Start 01_impl",
        )
        self.assertEqual(first.returncode, 0, first.stderr)
        exec_rev = json.loads(first.stdout)["revision"]

        # Planner replans and blocks.
        replan = self.cli(
            "handoff", "--task", "cas_task", "--by", "planner/p1",
            "--expected", exec_rev, "--state", "blocked", "--stage", "02_replan",
            "--next", "user — approve scope", "--blocker", "awaiting approval",
            "--msg", "Paused 01_impl for scope approval",
        )
        self.assertEqual(replan.returncode, 0, replan.stderr)
        board_before = (self.root / board).read_bytes()

        # Stale executor guarded transition fails with code 3 and structured recovery details.
        stale = self.cli(
            "handoff", "--task", "cas_task", "--by", "executor/e1",
            "--expected", exec_rev, "--state", "review", "--stage", "01_impl",
            "--next", "planner/p1 — review 01_impl", "--msg", "Finished 01_impl",
        )
        self.assertEqual(stale.returncode, 3)
        err = json.loads(stale.stderr)
        self.assertEqual(err["code"], "stale_board_revision")
        self.assertEqual(err["current_state"], "blocked")
        self.assertEqual(err["current_stage"], "02_replan")
        self.assertIn("Re-read state.md", err["hint"])
        self.assertEqual((self.root / board).read_bytes(), board_before)

        # Unguarded note-only handoff still succeeds without altering state/stage.
        note = self.cli(
            "handoff", "--task", "cas_task", "--by", "executor/e1",
            "--msg", "Archived 01_impl evidence at runs/01/",
        )
        self.assertEqual(note.returncode, 0, note.stderr)
        self.assertEqual(json.loads(note.stdout)["state"], "blocked")

        # Terminal bypass via handoff/decide is refused (exit 2, code=use_close_task).
        for cmd, st in (("handoff", "done"), ("decide", "cancelled")):
            res = self.cli(cmd, "--task", "cas_task", "--by", "planner/p1", "--state", st, "--msg", "bypass")
            self.assertEqual(res.returncode, 2)
            self.assertEqual(json.loads(res.stderr)["code"], "use_close_task")

    def test_msg_file_op_id_idempotency_and_role_updates(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        init = json.loads(self.cli("init-task", "--task", "ergo_task", "--goal", "CLI ergonomics", "--planner", "planner/p1").stdout)
        rev = init["revision"]

        # --msg-file preserves literal $VAR, backticks, and quotes.
        msg_path = self.root / "msg.txt"
        msg_path.write_text("Verified `$HOME` and \"quoted\" output | ok\n", encoding="utf-8")
        ho = self.cli(
            "handoff", "--task", "ergo_task", "--by", "planner/p1",
            "--msg-file", str(msg_path), "--op-id", "op-001",
            "--add-executor", "executor/codex-1", "--reviewer", "reviewer/claude-1",
        )
        self.assertEqual(ho.returncode, 0, ho.stderr)
        ho_data = json.loads(ho.stdout)
        self.assertIn("`$HOME`", ho_data["entry"])

        # Replaying same --op-id with identical actor+msg is an idempotent no-op.
        replay = self.cli(
            "handoff", "--task", "ergo_task", "--by", "planner/p1",
            "--msg-file", str(msg_path), "--op-id", "op-001",
        )
        self.assertEqual(replay.returncode, 0, replay.stderr)
        self.assertTrue(json.loads(replay.stdout)["idempotent_replay"])

        # Replaying same --op-id with different payload fails with exit 3.
        conflict = self.cli(
            "handoff", "--task", "ergo_task", "--by", "planner/p1",
            "--msg", "Different message", "--op-id", "op-001",
        )
        self.assertEqual(conflict.returncode, 3)
        self.assertEqual(json.loads(conflict.stderr)["code"], "op_id_conflict")

        # Replacing existing Planner without --expected fails; with current --expected succeeds.
        no_exp = self.cli(
            "handoff", "--task", "ergo_task", "--by", "planner/p2",
            "--planner", "planner/p2", "--msg", "Take over planner",
        )
        self.assertEqual(no_exp.returncode, 2)
        self.assertEqual(json.loads(no_exp.stderr)["code"], "expected_revision_required")

        cur_rev = ho_data["revision"]
        takeover = self.cli(
            "handoff", "--task", "ergo_task", "--by", "planner/p2",
            "--expected", cur_rev, "--planner", "planner/p2",
            "--remove-executor", "executor/codex-1", "--msg", "Approved takeover",
        )
        self.assertEqual(takeover.returncode, 0, takeover.stderr)
        board = self.store.snapshot(".orbit/tasks/ergo_task/state.md")["content"]
        self.assertIn("- Planner: planner/p2", board)
        self.assertIn("- Executors: (unassigned)", board)
        self.assertIn("- Reviewer: reviewer/claude-1", board)

        # Unified session identity accepts role/session on claim and gives grammar hint on invalid session.
        ok_claim = self.cli(
            "claim", "--task", "ergo_task", "--session", "executor/codex-1",
            "--resource", "host/n0/device/0",
        )
        self.assertEqual(ok_claim.returncode, 0, ok_claim.stderr)
        bad_claim = self.cli(
            "claim", "--task", "ergo_task", "--session", "bad/role/id",
            "--resource", "host/n0/device/1",
        )
        self.assertEqual(bad_claim.returncode, 2)
        self.assertIn("<role>/<session>", bad_claim.stderr)

    def test_close_task_and_claim_serialized_post_close_guards_and_idempotent_retry(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)

        # Probe 4 regression: unrelated table mentioning `| api_audit |` must not skip active index insertion.
        snap = self.store.snapshot("ORBIT.md")
        extra_tbl = "\n| Module | Owner |\n|---|---|\n| api_audit | sec |\n\n## Roles"
        self.store.update("ORBIT.md", snap["revision"], snap["content"].replace("## Roles", extra_tbl, 1))
        self.assertEqual(self.cli("init-task", "--task", "api_audit", "--goal", "Audit API", "--planner", "planner/p1").returncode, 0)
        self.assertTrue(coord._section_has_table_task(self.store.snapshot("ORBIT.md")["content"], "## Active task index", "api_audit"))

        # Multi-process concurrent close-task vs claim: never both succeed.
        for trial in range(2):
            tid = f"race_{trial}"
            self.store.init_task(tid, "Race check", "planner/p1")
            board = f".orbit/tasks/{tid}/state.md"
            with self.store.lock(board):
                p_close = subprocess.Popen(
                    [sys.executable, str(HELPER), "--root", str(self.root), "close-task",
                     "--task", tid, "--by", "planner/p1", "--verdict", "All green"],
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                )
                p_claim = subprocess.Popen(
                    [sys.executable, str(HELPER), "--root", str(self.root), "claim",
                     "--task", tid, "--session", "executor/e1", "--resource", f"host/n0/device/{trial}"],
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                )
                time.sleep(0.1)
            p_close.communicate(timeout=10)
            p_claim.communicate(timeout=10)
            self.assertEqual(sorted([p_close.returncode, p_claim.returncode]), [0, 3])
            if p_close.returncode == 0:
                self.assertFalse(any(c["task"] == tid for c in self.claims()))

        # Post-close ordinary claim & handoff fail (exit 3); --maintenance & --reopen work cleanly.
        self.store.init_task("closed_guard", "Post close test", "planner/p1")
        self.assertEqual(self.cli("close-task", "--task", "closed_guard", "--by", "planner/p1", "--verdict", "Done").returncode, 0)
        self.assertEqual(
            self.cli("claim", "--task", "closed_guard", "--session", "executor/e1", "--resource", "host/n0/device/5").returncode,
            3,
        )
        self.assertEqual(
            self.cli("handoff", "--task", "closed_guard", "--by", "executor/e1", "--state", "running", "--msg", "Late").returncode,
            3,
        )
        maint_claim = self.cli(
            "claim", "--task", "closed_guard", "--session", "executor/cleaner",
            "--resource", "workspace/main/scratch/closed_guard", "--maintenance",
        )
        self.assertEqual(maint_claim.returncode, 0, maint_claim.stderr)
        maint_id = json.loads(maint_claim.stdout)["claim"]
        self.assertEqual(
            self.cli("handoff", "--task", "closed_guard", "--by", "executor/cleaner", "--maintenance", "--msg", "Cleaned scratch").returncode,
            0,
        )
        self.assertEqual(
            self.cli("release", "--task", "closed_guard", "--session", "executor/cleaner", "--claim", maint_id).returncode,
            0,
        )
        reopen = self.cli(
            "handoff", "--task", "closed_guard", "--by", "planner/p1",
            "--reopen", "--state", "running", "--next", "planner/p1 — follow-up", "--msg", "User approved reopen",
        )
        self.assertEqual(reopen.returncode, 0, reopen.stderr)
        self.assertTrue(coord._section_has_table_task(self.store.snapshot("ORBIT.md")["content"], "## Active task index", "closed_guard"))

        # Partial close timeout detected by check; retrying close-task is idempotent (1 closure entry).
        self.store.init_task("partial_retry", "Partial close", "planner/p1")
        with self.store.lock("ORBIT.md"):
            mid = self.cli("--timeout", "0.02", "close-task", "--task", "partial_retry", "--by", "planner/p1", "--verdict", "OK")
        self.assertEqual(mid.returncode, 4)
        chk_bad = self.cli("check", "--task", "partial_retry")
        self.assertEqual(chk_bad.returncode, 2)
        retry = self.cli("close-task", "--task", "partial_retry", "--by", "planner/p1", "--verdict", "OK")
        self.assertEqual(retry.returncode, 0, retry.stderr)
        self.assertTrue(json.loads(retry.stdout).get("idempotent_retry"))
        board_final = self.store.snapshot(".orbit/tasks/partial_retry/state.md")["content"]
        self.assertEqual(board_final.count("closed (done): OK"), 1)
        self.assertEqual(self.cli("check", "--task", "partial_retry").returncode, 0)

    def test_scoped_task_status_worktree_paths_fault_isolation_and_attention(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        self.store.init_task("alpha_scoped", "Target task", "planner/p1")
        self.store.init_task("beta_sibling", "Sibling task", "planner/other")
        self.store.record_entry(
            "beta_sibling", "handoff", "planner/other", "Blocked",
            state="blocked", next_action="planner/other — SECRET_SIBLING_NEXT",
            blocker="SECRET_SIBLING_BLOCKER",
        )
        self.store.change_claim("claim", "beta_sibling", "executor/other", ("host/n0/device/9",), job="SECRET_SIBLING_JOB")

        # Corrupt a closed sibling board; scoped status --task AND global status must not crash.
        self.store.init_task("corrupt_closed", "Old task", "planner/old")
        self.store.close_task("corrupt_closed", "planner/old", "Done")
        (self.root / ".orbit/tasks/corrupt_closed/state.md").write_bytes(b"\xff\xfecorrupt")

        # Advance alpha_scoped to numbered stage 02_missing while only 01_old.md exists.
        (self.root / ".orbit/tasks/alpha_scoped/stages/01_old.md").write_text("# 01\n")
        adv = self.cli(
            "handoff", "--task", "alpha_scoped", "--by", "planner/p1",
            "--stage", "02_missing", "--next", "planner/p1 — review plan",
            "--msg", "Moved to 02_missing", "--print-prompt",
        )
        adv_data = json.loads(adv.stdout)
        self.assertTrue(any("02_missing.md" in w for w in adv_data.get("warnings", [])))
        self.assertIn("stages/02_missing.md", adv_data["pickup_prompt"])
        self.assertIn("rev=", adv_data["pickup_prompt"])

        # Scoped status --task reads zero sibling boards and leaks zero sibling markers.
        st_txt = self.cli("status", "--task", "alpha_scoped", "--role", "executor", "--format", "text")
        self.assertEqual(st_txt.returncode, 0, st_txt.stderr)
        for secret in ("SECRET_SIBLING_NEXT", "SECRET_SIBLING_BLOCKER", "SECRET_SIBLING_JOB"):
            self.assertNotIn(secret, st_txt.stdout)
        self.assertIn(str(self.root / ".orbit/tasks/alpha_scoped/state.md"), st_txt.stdout)
        self.assertIn("02_missing.md [MISSING]", st_txt.stdout)
        self.assertIn("You are not the Next owner", st_txt.stdout)
        self.assertIn("plan incomplete: acceptance check still contains template placeholder", st_txt.stdout)

        # Global status degrades gracefully on corrupt sibling and --attention filters properly.
        g_txt = self.cli("status", "--format", "text")
        self.assertEqual(g_txt.returncode, 0, g_txt.stderr)
        self.assertIn("corrupt_closed [UNREADABLE:", g_txt.stdout)
        attn = json.loads(self.cli("status", "--attention").stdout)
        attn_ids = [t["task"] for t in attn["tasks"]]
        self.assertIn("beta_sibling", attn_ids)
        self.assertNotIn("alpha_scoped", attn_ids)
        self.assertEqual(len(attn.get("unreadable_tasks", [])), 1)

        # 3-round ping-pong warning between two non-planner actors.
        for actor, msg in (
            ("executor/a", "round 1"), ("reviewer/b", "round 1 back"),
            ("executor/a", "round 2"), ("reviewer/b", "round 2 back"),
        ):
            pp = self.cli("handoff", "--task", "alpha_scoped", "--by", actor, "--msg", msg)
            self.assertEqual(pp.returncode, 0, pp.stderr)
        self.assertTrue(any("ping-pong" in w for w in json.loads(pp.stdout).get("warnings", [])))

    def test_check_links_and_install_diff_three_way(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        self.store.init_task("link_task", "Link lint test", "planner/p1")
        readme = self.root / ".orbit/tasks/link_task/README.md"
        (self.root / ".orbit/tasks/link_task/runs/keep.log").write_text("ok\n")
        readme.write_text(
            "# link_task\n\n"
            "[ok](runs/keep.log)\n"
            "[removed_ok](runs/deleted.log)\n"
            "```md\n[ignored_in_fence](runs/does_not_exist.log)\n```\n"
            "Inline `[ignored_inline](/tmp/nope.log)`.\n\n"
            "## Evidence manifest\n\n"
            "| Artifact | Retained or removed | Provenance | Purpose |\n"
            "|---|---|---|---|\n"
            "| `runs/deleted.log` | Removed | old | scratch |\n"
        )
        self.assertEqual(self.cli("check", "--task", "link_task", "--links").returncode, 0)

        # Add a real broken link and a /tmp link outside code -> check --links fails (exit 2).
        readme.write_text(readme.read_text() + "\n[broken](runs/missing.log)\n[tmp](/tmp/ephemeral.log)\n")
        bad_chk = self.cli("check", "--task", "link_task", "--links")
        self.assertEqual(bad_chk.returncode, 2)
        issues = json.loads(bad_chk.stdout)["issues"]
        self.assertTrue(any("missing.log" in i for i in issues), issues)
        self.assertTrue(any("/tmp/ephemeral.log" in i for i in issues), issues)

        # 3-way install-diff against a synthetic upstream source + base manifest.
        src = self.root / "upstream_bb"
        (src / "orbit/system-prompts").mkdir(parents=True)
        (src / "orbit/tools").mkdir(parents=True)
        (src / "skills/fork-task").mkdir(parents=True)
        (src / "orbit/system-prompts/project.md").write_text("router v1\n")
        (src / "orbit/tools/README.md").write_text("tools v2\n")
        (src / "skills/fork-task/SKILL.md").write_text("fork v2\n")

        (self.root / "AGENTS.md").write_text(
            "# My project custom rules\n\n"
            "<!-- orbit:router:start -->\nrouter v1\n<!-- orbit:router:end -->\n"
        )
        (self.root / ".orbit/tools").mkdir(parents=True, exist_ok=True)
        (self.root / ".orbit/tools/README.md").write_text("tools v1\n")
        (self.root / ".agents/skills/fork-task").mkdir(parents=True, exist_ok=True)
        (self.root / ".agents/skills/fork-task/SKILL.md").write_text("fork local edit\n")

        def sha(s):
            return hashlib.sha256(s.encode("utf-8")).hexdigest()

        manifest = {
            "schema_version": 1,
            "files": {
                "AGENTS.md": {"source": "orbit/system-prompts/project.md", "sha256": sha("router v1\n"), "marker_block": "orbit:router"},
                ".orbit/tools/README.md": {"source": "orbit/tools/README.md", "sha256": sha("tools v1\n")},
                ".agents/skills/fork-task/SKILL.md": {"source": "skills/fork-task/SKILL.md", "sha256": sha("fork v1\n")},
                ".orbit/WORKFLOW.md": {"source": "orbit/WORKFLOW.md", "sha256": sha("wf v1\n")},
            },
        }
        (self.root / ".orbit/install-manifest.json").write_text(json.dumps(manifest))
        diff = self.cli("install-diff", "--source", str(src))
        self.assertEqual(diff.returncode, 0, diff.stderr)
        by_path = {item["path"]: item["status"] for item in json.loads(diff.stdout)["files"]}
        self.assertEqual(by_path["AGENTS.md"], "unchanged")
        self.assertEqual(by_path[".orbit/tools/README.md"], "upstream_only")
        self.assertEqual(by_path[".agents/skills/fork-task/SKILL.md"], "both_modified")
        self.assertEqual(by_path[".orbit/WORKFLOW.md"], "missing_local")

    def test_modular_coord_lib_spec_import_and_install_diff_discovery(self):
        # Verify dynamic spec_from_file_location import works without pre-populating sys.path.
        probe = (
            "import importlib.util, sys; "
            "from pathlib import Path; "
            f"helper = Path({str(HELPER)!r}); "
            "sys.path = [p for p in sys.path if Path(p).resolve() != helper.parent.resolve()]; "
            "spec = importlib.util.spec_from_file_location('coord_probe', helper); "
            "mod = importlib.util.module_from_spec(spec); "
            "spec.loader.exec_module(mod); "
            "assert hasattr(mod, 'Store') and hasattr(mod, 'CoordinationError'); "
            "assert hasattr(mod, 'parse_claims') and hasattr(mod, 'render_claims'); "
            "print('OK')"
        )
        proc = subprocess.run([sys.executable, "-c", probe], capture_output=True, text=True, timeout=10)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stdout.strip(), "OK")

        # Legacy single-file install (no coord_lib/) with v0.1.0-style manifest flags missing coord_lib/*.py.
        tools_dir = self.root / ".orbit/tools"
        tools_dir.mkdir(parents=True, exist_ok=True)
        (tools_dir / "coord.py").write_bytes(HELPER.read_bytes())
        manifest = {
            "schema_version": 1,
            "files": {
                ".orbit/tools/coord.py": {
                    "source": "orbit/tools/coord.py",
                    "sha256": hashlib.sha256(HELPER.read_bytes()).hexdigest(),
                },
            },
        }
        manifest_path = self.root / ".orbit/install-manifest.json"
        manifest_path.write_text(json.dumps(manifest))

        diff_manifest = self.cli("install-diff", "--source", str(ROOT))
        self.assertEqual(diff_manifest.returncode, 0, diff_manifest.stderr)
        by_path = {item["path"]: item["status"] for item in json.loads(diff_manifest.stdout)["files"]}
        self.assertEqual(by_path[".orbit/tools/coord.py"], "unchanged")
        self.assertEqual(by_path[".orbit/tools/coord_lib/__init__.py"], "missing_local")
        self.assertEqual(by_path[".orbit/tools/coord_lib/store.py"], "missing_local")

        # Also check no-manifest default_pairs discovery.
        manifest_path.unlink()
        diff_no_manifest = self.cli("install-diff", "--source", str(ROOT))
        self.assertEqual(diff_no_manifest.returncode, 0, diff_no_manifest.stderr)
        by_path2 = {item["path"]: item["status"] for item in json.loads(diff_no_manifest.stdout)["files"]}
        self.assertEqual(by_path2[".orbit/tools/coord_lib/__init__.py"], "missing_local")

        # Copying full orbit/tools resolves all coord_lib modules to unchanged.
        import shutil
        shutil.rmtree(tools_dir)
        shutil.copytree(ROOT / "orbit/tools", tools_dir)
        diff_after = self.cli("install-diff", "--source", str(ROOT))
        self.assertEqual(diff_after.returncode, 0, diff_after.stderr)
        by_path3 = {item["path"]: item["status"] for item in json.loads(diff_after.stdout)["files"]}
        self.assertEqual(by_path3[".orbit/tools/coord.py"], "unchanged")
        self.assertEqual(by_path3[".orbit/tools/coord_lib/__init__.py"], "unchanged")
        self.assertEqual(by_path3[".orbit/tools/coord_lib/cli.py"], "unchanged")

    def test_status_json_includes_schema_version_workspace_and_revision(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        created = self.store.init_task(
            "wt_status_task", "Verify status schema", "planner/p1", workspace="../wt-alpha"
        )
        expected_rev = created["revision"]

        global_proc = self.cli("status")
        self.assertEqual(global_proc.returncode, 0, global_proc.stderr)
        global_data = json.loads(global_proc.stdout)
        self.assertEqual(global_data["schema_version"], coord.STATUS_SCHEMA_VERSION)
        row = next(t for t in global_data["tasks"] if t["task"] == "wt_status_task")
        self.assertEqual(row["workspace"], "../wt-alpha")
        self.assertEqual(row["board_revision"], expected_rev)

        scoped_proc = self.cli("status", "--task", "wt_status_task", "--role", "planner")
        self.assertEqual(scoped_proc.returncode, 0, scoped_proc.stderr)
        scoped_data = json.loads(scoped_proc.stdout)
        self.assertEqual(scoped_data["schema_version"], coord.STATUS_SCHEMA_VERSION)
        self.assertEqual(scoped_data["workspace"], "../wt-alpha")
        self.assertEqual(scoped_data["board_revision"], expected_rev)
        self.assertEqual(scoped_data["handoff_count"], 0)
        self.assertEqual(scoped_data["decision_count"], 0)

    def test_check_board_hygiene_and_git_drift_warnings(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)

        # Initialize a minimal Git repo in self.root so board-drift check exercises git status/log.
        git_env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        for args in (
            ("init", "-q", "--template="),
            ("add", "-f", ".gitignore"),
        ):
            if args[0] == "add":
                (self.root / ".gitignore").write_text("/.orbit/\n/ORBIT.md\n")
                (self.root / "app.py").write_text("print('v1')\n")
                subprocess.run(["git", "add", ".gitignore", "app.py"], cwd=self.root, env=git_env, check=True, capture_output=True)
            else:
                subprocess.run(["git", *args], cwd=self.root, env=git_env, check=True, capture_output=True)
        subprocess.run(
            ["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
             "-c", "commit.gpgSign=false", "-c", f"core.hooksPath={os.devnull}", "commit", "-qm", "init"],
            cwd=self.root, env=git_env, check=True, capture_output=True,
        )

        self.store.init_task("drift_task", "Hygiene & drift test", "solo/s1", mode="solo")
        (self.root / ".orbit/tasks/drift_task/stages/01_stage.md").write_text("# Stage 01\n")
        for i in range(16):
            self.store.record_entry(
                "drift_task", "handoff", "solo/s1", f"step {i}",
                stage="01_stage" if i == 0 else None,
            )

        # Verify status JSON counts
        st_data = json.loads(self.cli("status", "--task", "drift_task").stdout)
        self.assertGreater(st_data["handoff_count"], 15)
        self.assertEqual(st_data["decision_count"], 0)

        # Backdate state.md by 60s and edit app.py so mtime > state_mtime + 2s (zero sleep)
        board_path = self.root / ".orbit/tasks/drift_task/state.md"
        old_ts = board_path.stat().st_mtime - 60
        os.utime(board_path, (old_ts, old_ts))
        (self.root / "app.py").write_text("print('v2')\n")

        chk = self.cli("check", "--task", "drift_task")
        self.assertEqual(chk.returncode, 0, chk.stderr)
        chk_data = json.loads(chk.stdout)
        self.assertTrue(chk_data["ok"])
        warns = chk_data["warnings"]
        self.assertTrue(any("compact-task" in w for w in warns), warns)
        self.assertTrue(any("0 Decisions" in w for w in warns), warns)
        self.assertTrue(any("board drift" in w for w in warns), warns)

    def test_check_detects_legacy_layout_and_v3_schema_mismatches(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)

        # Create an active task via init-task, then simulate an unmigrated older-version board:
        # missing Mode/Stage/Workspace/Records, missing ## Decisions, newest-first Handoffs,
        # legacy .coworkers/state/ reference, plus leftover .coworkers/state/ directory.
        self.store.init_task("old_active", "Legacy active task", "planner/p1")
        old_board = (
            "# Task: old_active\n\n"
            "## Current state\n\n"
            "- Goal: Legacy active task\n"
            "- State: running\n"
            "- Planner: planner/p1\n"
            "- Next: executor/e1 — keep going\n\n"
            "## Scope and acceptance\n\n"
            "- Dependencies: see `.coworkers/state/shared.md`\n\n"
            "## Handoffs\n\n"
            "- 2026-12-14 10:00 planner/p1 — newer entry at top\n"
            "- 2026-12-12 09:00 planner/p1 — older entry below\n"
        )
        (self.root / ".orbit/tasks/old_active/state.md").write_text(old_board, encoding="utf-8")
        (self.root / ".coworkers/state").mkdir(parents=True, exist_ok=True)
        (self.root / ".coworkers/state/shared.md").write_text(self.shared, encoding="utf-8")

        bad = self.cli("check", "--task", "old_active", "--links")
        self.assertEqual(bad.returncode, 2)
        issues = json.loads(bad.stdout)["issues"]
        self.assertTrue(any("legacy" in i and ".coworkers/" in i for i in issues), issues)
        self.assertTrue(any("missing required section '## Decisions'" in i for i in issues), issues)
        for field in ("Mode", "Stage", "Workspace", "Records"):
            self.assertTrue(any(f"missing required field '{field}'" in i for i in issues), issues)
        self.assertTrue(any("bottom-latest chronological order" in i for i in issues), issues)
        self.assertTrue(any("still references legacy .coworkers/ paths" in i for i in issues), issues)

        # Closed historical task missing newer optional v3 fields (e.g., Mode) stays valid
        # as long as index/archive pointers match (never forces rewriting closed prose).
        self.store.init_task("old_closed", "Historical closed task", "planner/old")
        self.store.close_task("old_closed", "planner/old", "Done")
        closed_path = self.root / ".orbit/tasks/old_closed/state.md"
        closed_txt = "\n".join(
            line for line in closed_path.read_text(encoding="utf-8").splitlines()
            if not line.startswith("- Mode:")
        ) + "\n"
        closed_path.write_text(closed_txt, encoding="utf-8")

        # Remove legacy .coworkers/state/ residue and normalize old_active losslessly.
        import shutil
        shutil.rmtree(self.root / ".coworkers/state")
        norm_board = (
            "# Task: old_active\n\n"
            "## Current state\n\n"
            "- Goal: Legacy active task\n"
            "- Mode: cowork\n"
            "- State: running\n"
            "- Stage: single_stage\n"
            "- Planner: planner/p1\n"
            "- Next: executor/e1 — keep going\n"
            "- Workspace: (current workspace)\n"
            "- Records: .orbit/tasks/old_active/README.md\n\n"
            "## Scope and acceptance\n\n"
            "- Dependencies: see `.orbit/shared/README.md`\n\n"
            "## Decisions\n\n"
            "## Handoffs\n\n"
            "- 2026-12-12 09:00 planner/p1 — older entry below\n"
            "- 2026-12-14 10:00 planner/p1 — migrated away from .coworkers/state/ prose mention\n"
        )
        (self.root / ".orbit/tasks/old_active/state.md").write_text(norm_board, encoding="utf-8")

        for tid in ("old_active", "old_closed"):
            ok = self.cli("check", "--task", tid, "--links")
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            self.assertTrue(json.loads(ok.stdout)["ok"])

    def test_install_diff_supports_fallback_routers_and_yaml_frontmatter(self):
        router_body = (ROOT / "orbit/system-prompts/project.md").read_text(encoding="utf-8").strip() + "\n"
        router_sha = hashlib.sha256(router_body.encode("utf-8")).hexdigest()

        # Upstream AGENTS.md without orbit block must NOT be falsely flagged in no-manifest mode.
        (self.root / "AGENTS.md").write_text("# Upstream project rules only\n", encoding="utf-8")
        (self.root / ".agents/rules").mkdir(parents=True, exist_ok=True)
        (self.root / ".agents/rules/orbit.md").write_text(
            "---\ntrigger: always_on\ndescription: router\n---\n\n" + router_body,
            encoding="utf-8",
        )
        (self.root / ".pi").mkdir(parents=True, exist_ok=True)
        (self.root / ".pi/APPEND_SYSTEM.md").write_text(
            "# Custom Pi rules\n\n<!-- orbit:router:start -->\n" + router_body + "<!-- orbit:router:end -->\n",
            encoding="utf-8",
        )
        (self.root / ".claude/rules").mkdir(parents=True, exist_ok=True)
        (self.root / ".claude/rules/orbit.md").write_text(router_body, encoding="utf-8")

        # No-manifest discovery skips unmarked upstream AGENTS.md and matches all 3 fallback routers cleanly.
        diff_no_man = self.cli("install-diff", "--source", str(ROOT))
        self.assertEqual(diff_no_man.returncode, 0, diff_no_man.stderr)
        by_path = {item["path"]: item["status"] for item in json.loads(diff_no_man.stdout)["files"]}
        self.assertNotIn("AGENTS.md", by_path)
        self.assertEqual(by_path[".agents/rules/orbit.md"], "unchanged")
        self.assertEqual(by_path[".pi/APPEND_SYSTEM.md"], "unchanged")
        self.assertEqual(by_path[".claude/rules/orbit.md"], "unchanged")

        # Manifest mode with yaml_frontmatter marker_block tracks .agents/rules/orbit.md accurately.
        manifest = {
            "source_revision": "test",
            "files": {
                ".agents/rules/orbit.md": {
                    "source": "orbit/system-prompts/project.md",
                    "sha256": router_sha,
                    "marker_block": "yaml_frontmatter",
                },
            },
        }
        (self.root / ".orbit/install-manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        diff_man = self.cli("install-diff", "--source", str(ROOT))
        self.assertEqual(diff_man.returncode, 0, diff_man.stderr)
        by_path_man = {item["path"]: item["status"] for item in json.loads(diff_man.stdout)["files"]}
        self.assertEqual(by_path_man[".agents/rules/orbit.md"], "unchanged")

    def test_check_warns_nonstandard_task_root_items_on_active_tasks_only(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)

        self.store.init_task("legacy_files", "Task with loose root files", "planner/p1")
        tdir = self.root / ".orbit/tasks/legacy_files"
        (tdir / "rfc.md").write_text("# RFC\n", encoding="utf-8")
        (tdir / "article").mkdir()
        (tdir / "article/post.md").write_text("# Post\n", encoding="utf-8")
        (tdir / "assets").mkdir()
        (tdir / "assets/keep.md").write_text("# Keep\n", encoding="utf-8")
        (tdir / "history.md").write_text("# History\n", encoding="utf-8")
        (tdir / "state.json").write_text("{}\n", encoding="utf-8")
        (tdir / "events.jsonl").write_text("", encoding="utf-8")
        (tdir / "inbox").mkdir()
        (tdir / ".DS_Store").write_text("ignore\n", encoding="utf-8")

        chk = self.cli("check", "--task", "legacy_files")
        self.assertEqual(chk.returncode, 0, chk.stderr)
        payload = json.loads(chk.stdout)
        self.assertTrue(payload["ok"])
        matching = [w for w in payload["warnings"] if "non-standard task-root items" in w]
        self.assertEqual(len(matching), 1, payload["warnings"])
        self.assertIn("article/", matching[0])
        self.assertIn("rfc.md", matching[0])
        self.assertIn(".orbit/tasks/legacy_files/assets/", matching[0])
        self.assertNotIn("assets/", matching[0].split("(")[1].split(")")[0])
        self.assertNotIn("history.md", matching[0])
        self.assertNotIn("state.json", matching[0])
        self.assertNotIn("events.jsonl", matching[0])
        self.assertNotIn("inbox/", matching[0])
        self.assertNotIn(".DS_Store", matching[0])

        # Closed tasks preserve legacy layout without warnings.
        self.store.close_task("legacy_files", "planner/p1", "Done")
        chk_closed = self.cli("check", "--task", "legacy_files")
        self.assertEqual(chk_closed.returncode, 0, chk_closed.stderr)
        closed_warns = json.loads(chk_closed.stdout)["warnings"]
        self.assertFalse(any("non-standard task-root items" in w for w in closed_warns), closed_warns)

    def test_install_diff_write_manifest_records_3way_base_and_guards_path(self):
        src = self.root / "upstream_bb"
        (src / "orbit/system-prompts").mkdir(parents=True)
        (src / "orbit/tools/coord_lib").mkdir(parents=True)
        (src / "skills/fork-task").mkdir(parents=True)
        (src / "orbit/system-prompts/project.md").write_text("router v1\n", encoding="utf-8")
        (src / "orbit/tools/coord.py").write_text("# coord v1\n", encoding="utf-8")
        (src / "orbit/tools/coord_lib/__init__.py").write_text("# lib v1\n", encoding="utf-8")
        (src / "skills/fork-task/SKILL.md").write_text("fork v1\n", encoding="utf-8")

        # Install locally: AGENTS.md has custom top prose (pre_existed=True), coord.py matches upstream,
        # fork-task/SKILL.md has a local customization kept on top of upstream v1.
        (self.root / "AGENTS.md").write_text(
            "# Project Rules\n\n<!-- orbit:router:start -->\nrouter v1\n<!-- orbit:router:end -->\n",
            encoding="utf-8",
        )
        (self.root / ".orbit/tools/coord_lib").mkdir(parents=True, exist_ok=True)
        (self.root / ".orbit/tools/coord.py").write_text("# coord v1\n", encoding="utf-8")
        (self.root / ".orbit/tools/coord_lib/__init__.py").write_text("# lib v1\n", encoding="utf-8")
        (self.root / ".agents/skills/fork-task").mkdir(parents=True, exist_ok=True)
        (self.root / ".agents/skills/fork-task/SKILL.md").write_text("fork v1 + local note\n", encoding="utf-8")

        # Reject unsafe manifest path outside .orbit/.
        bad = self.cli("install-diff", "--source", str(src), "--manifest", "escape.json", "--write-manifest")
        self.assertEqual(bad.returncode, 2)

        # Write manifest deterministically.
        res = self.cli("install-diff", "--source", str(src), "--write-manifest")
        self.assertEqual(res.returncode, 0, res.stderr)
        data = json.loads(res.stdout)
        self.assertTrue(data["manifest_found"])
        self.assertTrue(data["manifest_written"])
        manifest_file = self.root / ".orbit/install-manifest.json"
        self.assertTrue(manifest_file.is_file())
        manifest = json.loads(manifest_file.read_text(encoding="utf-8"))
        self.assertEqual(manifest["schema_version"], 2)
        self.assertEqual(manifest["components"], ["orbit"])
        self.assertTrue(manifest["files"]["AGENTS.md"]["pre_existed"])
        self.assertEqual(manifest["files"]["AGENTS.md"]["marker_block"], "orbit:router")
        self.assertFalse(manifest["files"][".orbit/tools/coord.py"]["pre_existed"])
        self.assertIn(".orbit/tools/coord_lib/__init__.py", manifest["files"])

        # Base hash is upstream v1, so locally customized skill reports local_only (not unchanged).
        by_path = {item["path"]: item["status"] for item in data["files"]}
        self.assertEqual(by_path["AGENTS.md"], "unchanged")
        self.assertEqual(by_path[".orbit/tools/coord.py"], "unchanged")
        self.assertEqual(by_path[".agents/skills/fork-task/SKILL.md"], "local_only")

        # Advance upstream: clean files become upstream_only; customized skill becomes both_modified.
        (src / "orbit/tools/coord.py").write_text("# coord v2\n", encoding="utf-8")
        (src / "skills/fork-task/SKILL.md").write_text("fork v2\n", encoding="utf-8")
        res2 = self.cli("install-diff", "--source", str(src))
        self.assertEqual(res2.returncode, 0, res2.stderr)
        by_path2 = {item["path"]: item["status"] for item in json.loads(res2.stdout)["files"]}
        self.assertEqual(by_path2[".orbit/tools/coord.py"], "upstream_only")
        self.assertEqual(by_path2[".agents/skills/fork-task/SKILL.md"], "both_modified")

        # Text formatter mentions manifest written when --write-manifest is passed.
        txt = self.cli("install-diff", "--source", str(src), "--write-manifest", "--format", "text")
        self.assertEqual(txt.returncode, 0, txt.stderr)
        self.assertIn("Manifest written: .orbit/install-manifest.json", txt.stdout)

    def test_handoff_with_atomic_decision_and_stage_prefix_resolution(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text()
        self.store.update("ORBIT.md", "missing", coworkers)
        init = self.store.init_task("arloop_case", "Test atomic decision and stage matching", "planner/p1")
        rev = init["revision"]

        stage_file = self.root / ".orbit/tasks/arloop_case/stages/05_review_kimi_attnres.md"
        stage_file.write_text("# Stage 5\n", encoding="utf-8")

        # Atomically append two Decisions + one Handoff + stage_5_* naming in a single CAS-guarded command.
        res = self.cli(
            "handoff",
            "--task", "arloop_case",
            "--by", "planner/p1",
            "--expected", rev,
            "--state", "ready",
            "--stage", "stage_5_review_kimi_attnres",
            "--next", "executor — run stage 5",
            "--decision", "Reuse kimi_k3 attn_res on CUDA",
            "--decision", "Replace ARLoopRMSNorm with vLLM RMSNorm",
            "--msg", "Committed review fixes and prepared Stage 5 plan",
            "--print-prompt",
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        out = json.loads(res.stdout)
        self.assertEqual(len(out["decision_entries"]), 2)
        self.assertIn("Reuse kimi_k3 attn_res on CUDA", out["decision_entries"][0])
        self.assertIn("Replace ARLoopRMSNorm with vLLM RMSNorm", out["decision_entries"][1])
        self.assertIn(".orbit/tasks/arloop_case/stages/05_review_kimi_attnres.md", out["pickup_prompt"])

        board_text = (self.root / ".orbit/tasks/arloop_case/state.md").read_text(encoding="utf-8")
        self.assertIn("Reuse kimi_k3 attn_res on CUDA", board_text)
        self.assertIn("Replace ARLoopRMSNorm with vLLM RMSNorm", board_text)
        self.assertIn("Committed review fixes and prepared Stage 5 plan", board_text)

        # status --task resolves stage_5_review_kimi_attnres -> stages/05_review_kimi_attnres.md cleanly.
        st = self.cli("status", "--task", "arloop_case")
        self.assertEqual(st.returncode, 0, st.stderr)
        st_data = json.loads(st.stdout)
        self.assertTrue(st_data["stage_exists"])
        self.assertTrue(st_data["stage_path"].endswith(".orbit/tasks/arloop_case/stages/05_review_kimi_attnres.md"))
        self.assertFalse(any("missing active stage plan" in w for w in st_data.get("readiness_warnings", [])))

        # Negative case: mismatched slug must NOT falsely resolve to 05_review_kimi_attnres.md.
        self.store.record_entry(
            "arloop_case", "handoff", "planner/p1", "Set bogus stage",
            stage="stage_5_wrong_slug",
        )
        st_bad = json.loads(self.cli("status", "--task", "arloop_case").stdout)
        self.assertFalse(st_bad["stage_exists"])
        self.assertTrue(any("missing active stage plan" in w for w in st_bad.get("readiness_warnings", [])))

        # Negative case: invalid empty --decision rejected.
        bad_dec = self.cli(
            "handoff", "--task", "arloop_case", "--by", "planner/p1",
            "--decision", "   ", "--msg", "Should fail",
        )
        self.assertEqual(bad_dec.returncode, 2)

    def test_install_diff_discovers_new_general_skills_and_tracks_update_orbit(self):
        src = self.root / "upstream_bb"
        (src / "skills/fork-task").mkdir(parents=True)
        (src / "skills/update-orbit").mkdir(parents=True)
        (src / "skills/future-skill").mkdir(parents=True)
        (src / "skills/fork-task/SKILL.md").write_text("fork v1\n", encoding="utf-8")
        (src / "skills/update-orbit/SKILL.md").write_text("update v1\n", encoding="utf-8")
        (src / "skills/future-skill/SKILL.md").write_text("future v1\n", encoding="utf-8")

        # Older install has only .agents/skills/fork-task/ (no .claude/skills/ installed).
        (self.root / ".agents/skills/fork-task").mkdir(parents=True, exist_ok=True)
        (self.root / ".agents/skills/fork-task/SKILL.md").write_text("fork v1\n", encoding="utf-8")

        # No-manifest mode checks installed skills and lists unchosen upstream skills in available_skills (never missing_local).
        diff_no_man = self.cli("install-diff", "--source", str(src))
        self.assertEqual(diff_no_man.returncode, 0, diff_no_man.stderr)
        parsed_no_man = json.loads(diff_no_man.stdout)
        by_path = {item["path"]: item["status"] for item in parsed_no_man["files"]}
        self.assertEqual(by_path[".agents/skills/fork-task/SKILL.md"], "unchanged")
        self.assertNotIn(".agents/skills/update-orbit/SKILL.md", by_path)
        self.assertNotIn(".agents/skills/future-skill/SKILL.md", by_path)
        self.assertNotIn(".claude/skills/update-orbit/SKILL.md", by_path)
        avail_names = {s["name"] for s in parsed_no_man["available_skills"]}
        self.assertIn("update-orbit", avail_names)
        self.assertIn("future-skill", avail_names)
        self.assertNotIn("fork-task", avail_names)

        # Manifest mode with an older manifest listing only fork-task also keeps unchosen skills opt-in under available_skills.
        old_manifest = {
            "schema_version": 1,
            "files": {
                ".agents/skills/fork-task/SKILL.md": {
                    "source": "skills/fork-task/SKILL.md",
                    "sha256": hashlib.sha256(b"fork v1\n").hexdigest(),
                },
            },
        }
        (self.root / ".orbit").mkdir(parents=True, exist_ok=True)
        (self.root / ".orbit/install-manifest.json").write_text(json.dumps(old_manifest), encoding="utf-8")
        diff_man = self.cli("install-diff", "--source", str(src))
        self.assertEqual(diff_man.returncode, 0, diff_man.stderr)
        parsed_man = json.loads(diff_man.stdout)
        by_path_man = {item["path"]: item["status"] for item in parsed_man["files"]}
        self.assertNotIn(".agents/skills/update-orbit/SKILL.md", by_path_man)
        self.assertIn("update-orbit", {s["name"] for s in parsed_man["available_skills"]})

        # Negative case: deleting an already-tracked installed skill STILL flags missing_local.
        (self.root / ".agents/skills/fork-task/SKILL.md").unlink()
        diff_deleted = self.cli("install-diff", "--source", str(src))
        self.assertEqual(diff_deleted.returncode, 0, diff_deleted.stderr)
        by_path_del = {item["path"]: item["status"] for item in json.loads(diff_deleted.stdout)["files"]}
        self.assertEqual(by_path_del[".agents/skills/fork-task/SKILL.md"], "missing_local")
        (self.root / ".agents/skills/fork-task/SKILL.md").write_text("fork v1\n", encoding="utf-8")

        # Install update-orbit (both .agents and .claude), write manifest, and verify 3-way transitions.
        for prefix in (".agents/skills", ".claude/skills"):
            dest = self.root / prefix / "update-orbit/SKILL.md"
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text("update v1\n", encoding="utf-8")
        wm = self.cli("install-diff", "--source", str(src), "--write-manifest")
        self.assertEqual(wm.returncode, 0, wm.stderr)
        by_path_wm = {item["path"]: item["status"] for item in json.loads(wm.stdout)["files"]}
        self.assertEqual(by_path_wm[".agents/skills/update-orbit/SKILL.md"], "unchanged")
        self.assertEqual(by_path_wm[".claude/skills/update-orbit/SKILL.md"], "unchanged")

        # Local edit on .agents copy + upstream v2 -> both_modified on .agents, upstream_only on .claude.
        (self.root / ".agents/skills/update-orbit/SKILL.md").write_text("update v1 + local\n", encoding="utf-8")
        (src / "skills/update-orbit/SKILL.md").write_text("update v2\n", encoding="utf-8")
        diff_3way = self.cli("install-diff", "--source", str(src))
        self.assertEqual(diff_3way.returncode, 0, diff_3way.stderr)
        by_path_3 = {item["path"]: item["status"] for item in json.loads(diff_3way.stdout)["files"]}
        self.assertEqual(by_path_3[".agents/skills/update-orbit/SKILL.md"], "both_modified")
        self.assertEqual(by_path_3[".claude/skills/update-orbit/SKILL.md"], "upstream_only")

        # Verify against the real Orbit ROOT source checkout as well.
        real_skill = (ROOT / "skills/update-orbit/SKILL.md").read_bytes()
        (self.root / ".agents/skills/update-orbit/SKILL.md").write_bytes(real_skill)
        (self.root / ".orbit/install-manifest.json").unlink()
        diff_real = self.cli("install-diff", "--source", str(ROOT))
        self.assertEqual(diff_real.returncode, 0, diff_real.stderr)
        by_path_real = {item["path"]: item["status"] for item in json.loads(diff_real.stdout)["files"]}
        self.assertEqual(by_path_real[".agents/skills/update-orbit/SKILL.md"], "unchanged")

    def test_install_diff_tracks_learn_from_target_and_preserves_project_profile(self):
        # Older install with fork-task + local customized .orbit/project-profile.md.
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text(encoding="utf-8")
        self.store.update("ORBIT.md", "missing", coworkers)
        (self.root / ".agents/skills/fork-task").mkdir(parents=True, exist_ok=True)
        (self.root / ".agents/skills/fork-task/SKILL.md").write_bytes(
            (ROOT / "skills/fork-task/SKILL.md").read_bytes()
        )
        profile_path = self.root / ".orbit/project-profile.md"
        profile_text = "# Project profile\n\n- Name & root: custom-app (/tmp/custom-app)\n"
        profile_path.write_text(profile_text, encoding="utf-8")

        # install-diff lists unchosen learn-from-target under available_skills and NEVER flags project-profile.md as managed drift.
        diff_before = self.cli("install-diff", "--source", str(ROOT))
        self.assertEqual(diff_before.returncode, 0, diff_before.stderr)
        parsed_before = json.loads(diff_before.stdout)
        by_path = {item["path"]: item["status"] for item in parsed_before["files"]}
        self.assertNotIn(".agents/skills/learn-from-target/SKILL.md", by_path)
        self.assertIn("learn-from-target", {s["name"] for s in parsed_before["available_skills"]})
        self.assertNotIn(".orbit/project-profile.md", by_path)

        # Installing learn-from-target and writing manifest tracks the skill while keeping project-profile untouched.
        dest = self.root / ".agents/skills/learn-from-target/SKILL.md"
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes((ROOT / "skills/learn-from-target/SKILL.md").read_bytes())
        wm = self.cli("install-diff", "--source", str(ROOT), "--write-manifest")
        self.assertEqual(wm.returncode, 0, wm.stderr)
        by_path_after = {item["path"]: item["status"] for item in json.loads(wm.stdout)["files"]}
        self.assertEqual(by_path_after[".agents/skills/learn-from-target/SKILL.md"], "unchanged")
        self.assertNotIn(".orbit/project-profile.md", by_path_after)
        self.assertEqual(profile_path.read_text(encoding="utf-8"), profile_text)
        manifest = json.loads((self.root / ".orbit/install-manifest.json").read_text(encoding="utf-8"))
        self.assertIn(".agents/skills/learn-from-target/SKILL.md", manifest["files"])
        self.assertNotIn(".orbit/project-profile.md", manifest["files"])

        # coord.py check --task --links stays clean with .orbit/project-profile.md present.
        self.store.init_task("profile_ok", "Verify check with project profile", "planner/p1")
        chk = self.cli("check", "--task", "profile_ok", "--links", "--format", "text")
        self.assertEqual(chk.returncode, 0, chk.stdout + chk.stderr)
        self.assertIn("Check: OK", chk.stdout)

    def test_decide_kind_correction_prefix_idempotency_and_negative_cases(self):
        coworkers = (ROOT / "orbit/templates/ORBIT.template.md").read_text(encoding="utf-8")
        self.store.update("ORBIT.md", "missing", coworkers)
        self.store.init_task("dream_case", "Test correction decisions", "planner/p1")

        # --kind correction prefixes [correction] cleanly.
        r1 = self.cli(
            "decide", "--task", "dream_case", "--by", "planner/p1",
            "--kind", "correction", "--op-id", "corr-1",
            "--msg", "Proposed mutating SKILL.md -> user corrected to .orbit/project-profile.md",
        )
        self.assertEqual(r1.returncode, 0, r1.stderr)
        d1 = json.loads(r1.stdout)
        self.assertIn("— [correction] Proposed mutating SKILL.md", d1["entry"])

        # Replaying with same --op-id and --kind correction is idempotent.
        r1_dup = self.cli(
            "decide", "--task", "dream_case", "--by", "planner/p1",
            "--kind", "correction", "--op-id", "corr-1",
            "--msg", "Proposed mutating SKILL.md -> user corrected to .orbit/project-profile.md",
        )
        self.assertEqual(r1_dup.returncode, 0, r1_dup.stderr)
        self.assertTrue(json.loads(r1_dup.stdout).get("idempotent_replay"))

        # Already-prefixed message must NOT double-prefix.
        r2 = self.cli(
            "decide", "--task", "dream_case", "--by", "planner/p1",
            "--kind", "correction", "--msg", "[correction] Keep router <= 110 words",
        )
        self.assertEqual(r2.returncode, 0, r2.stderr)
        d2 = json.loads(r2.stdout)
        self.assertEqual(d2["entry"].count("[correction]"), 1)

        # Default decide does NOT add [correction].
        r3 = self.cli(
            "decide", "--task", "dream_case", "--by", "planner/p1",
            "--msg", "Standard architecture decision",
        )
        self.assertEqual(r3.returncode, 0, r3.stderr)
        self.assertNotIn("[correction]", json.loads(r3.stdout)["entry"])

        # Negative cases: invalid --kind and --kind on handoff rejected.
        bad_kind = self.cli("decide", "--task", "dream_case", "--by", "planner/p1", "--kind", "bogus", "--msg", "x")
        self.assertEqual(bad_kind.returncode, 2)
        bad_handoff = self.cli("handoff", "--task", "dream_case", "--by", "planner/p1", "--kind", "correction", "--msg", "x")
        self.assertEqual(bad_handoff.returncode, 2)
        with self.assertRaises(coord.CoordinationError):
            self.store.record_entry("dream_case", "handoff", "planner/p1", "x", decision_kind="correction")

    def test_install_diff_isolates_learned_block_and_preserves_dream_log(self):
        router_body = (ROOT / "orbit/system-prompts/project.md").read_text(encoding="utf-8").strip() + "\n"
        learned_block = (
            "\n<!-- orbit:learned:start -->\n"
            "- L-01: Verify negative test cases before marking a coding stage ready.\n"
            "<!-- orbit:learned:end -->\n"
        )
        (self.root / "AGENTS.md").write_text(
            "# Project Rules\n\n<!-- orbit:router:start -->\n"
            + router_body
            + "<!-- orbit:router:end -->\n"
            + learned_block,
            encoding="utf-8",
        )
        (self.root / ".agents/rules").mkdir(parents=True, exist_ok=True)
        (self.root / ".agents/rules/orbit.md").write_text(
            "---\ntrigger: always_on\ndescription: router\n---\n\n" + router_body + learned_block,
            encoding="utf-8",
        )
        (self.root / ".claude/rules").mkdir(parents=True, exist_ok=True)
        (self.root / ".claude/rules/orbit.md").write_text(router_body + learned_block, encoding="utf-8")

        (self.root / ".agents/skills/dream-reflect").mkdir(parents=True, exist_ok=True)
        (self.root / ".agents/skills/dream-reflect/SKILL.md").write_bytes(
            (ROOT / "skills/dream-reflect/SKILL.md").read_bytes()
        )
        dream_log = self.root / ".orbit/dream-log.md"
        dream_log_text = "# Dream log\n\n| L-01 | 2026-12-19 | applied (tier1) | Verify negative cases | task_a@2026-12-10 | active |\n"
        dream_log.write_text(dream_log_text, encoding="utf-8")

        # All 3 router files stay 'unchanged' despite sibling orbit:learned block; dream-log.md is never managed drift.
        wm = self.cli("install-diff", "--source", str(ROOT), "--write-manifest")
        self.assertEqual(wm.returncode, 0, wm.stderr)
        by_path = {item["path"]: item["status"] for item in json.loads(wm.stdout)["files"]}
        self.assertEqual(by_path["AGENTS.md"], "unchanged")
        self.assertEqual(by_path[".agents/rules/orbit.md"], "unchanged")
        self.assertEqual(by_path[".claude/rules/orbit.md"], "unchanged")
        self.assertEqual(by_path[".agents/skills/dream-reflect/SKILL.md"], "unchanged")
        self.assertNotIn(".orbit/dream-log.md", by_path)
        self.assertEqual(dream_log.read_text(encoding="utf-8"), dream_log_text)
        manifest = json.loads((self.root / ".orbit/install-manifest.json").read_text(encoding="utf-8"))
        self.assertNotIn(".orbit/dream-log.md", manifest["files"])

        # Negative case: real edits inside router content ARE still detected as local_only across all 3 forms.
        (self.root / "AGENTS.md").write_text(
            "# Project Rules\n\n<!-- orbit:router:start -->\n"
            + router_body + "Extra router tamper.\n"
            + "<!-- orbit:router:end -->\n"
            + learned_block,
            encoding="utf-8",
        )
        (self.root / ".agents/rules/orbit.md").write_text(
            "---\ntrigger: always_on\ndescription: router\n---\n\n" + router_body + "Tamper.\n" + learned_block,
            encoding="utf-8",
        )
        (self.root / ".claude/rules/orbit.md").write_text(router_body + "Tamper.\n" + learned_block, encoding="utf-8")
        diff_tamper = self.cli("install-diff", "--source", str(ROOT))
        self.assertEqual(diff_tamper.returncode, 0, diff_tamper.stderr)
        by_tamper = {item["path"]: item["status"] for item in json.loads(diff_tamper.stdout)["files"]}
        self.assertEqual(by_tamper["AGENTS.md"], "local_only")
        self.assertEqual(by_tamper[".agents/rules/orbit.md"], "local_only")
        self.assertEqual(by_tamper[".claude/rules/orbit.md"], "local_only")

    def test_migrate_layout_v3_coworkers_to_v4_orbit_lossless_and_claim_guard(self):
        # Build an isolated disposable v3 Blueberry installation (COWORKERS.md + .coworkers/).
        with tempfile.TemporaryDirectory(prefix="orbit-v3-mig-") as tmp:
            v3_root = Path(tmp).resolve()
            (v3_root / "COWORKERS.md").write_text(
                "# COWORKERS — project entry point\n\n"
                "- Workflow: `.coworkers/WORKFLOW.md`\n"
                "- Shared: `.coworkers/shared/README.md`\n\n"
                "## Active task index\n\n"
                "| Added | Task ID | Purpose | State board |\n"
                "|---|---|---|---|\n"
                "| 2026-12-10 | active_t | Active task | `.coworkers/tasks/active_t/state.md` |\n",
                encoding="utf-8",
            )
            (v3_root / ".coworkers/shared").mkdir(parents=True)
            active_claim_shared = (
                "# Shared coordination\n\n"
                "<!-- blueberry:claims:start -->\n"
                "| Claim | Task | Session | Resources | Since | Job |\n"
                "|---|---|---|---|---|---|\n"
                "| 0123456789abcdef0123456789abcdef | active_t | executor/e1 | host/a/gpu/0 | 2026-12-10 10:00 | train |\n"
                "<!-- blueberry:claims:end -->\n"
            )
            (v3_root / ".coworkers/shared/README.md").write_text(active_claim_shared, encoding="utf-8")
            (v3_root / ".coworkers/tasks/active_t/stages").mkdir(parents=True)
            (v3_root / ".coworkers/tasks/active_t/state.md").write_text(
                "# Task: active_t\n\n## Current state\n\n"
                "- Goal: Active goal\n- Mode: cowork\n- State: ready\n- Stage: single_stage\n"
                "- Planner: planner/p1\n- Next: planner/p1 — run\n- Workspace: (current workspace)\n"
                "- Records: .coworkers/tasks/active_t/README.md\n\n"
                "## Decisions\n\n- 2026-12-10 10:00 planner/p1 — keep lossless\n\n"
                "## Handoffs\n\n- 2026-12-10 10:05 planner/p1 — ready\n",
                encoding="utf-8",
            )
            (v3_root / ".coworkers/tasks/active_t/README.md").write_text("# active_t\n", encoding="utf-8")
            (v3_root / ".coworkers/tasks/closed_t").mkdir(parents=True)
            closed_body = (
                "# Task: closed_t\n\n## Current state\n\n"
                "- Goal: Historical prose citing .coworkers/tasks/closed_t/runs/r1\n"
                "- Mode: solo\n- State: done\n- Stage: single_stage\n"
                "- Owner: solo/s1\n- Next: closed (done)\n- Workspace: (current workspace)\n"
                "- Records: .coworkers/tasks/closed_t/README.md\n\n"
                "## Decisions\n\n## Handoffs\n"
            )
            (v3_root / ".coworkers/tasks/closed_t/state.md").write_text(closed_body, encoding="utf-8")
            (v3_root / ".coworkers/tasks/closed_t/README.md").write_text("# closed_t\n", encoding="utf-8")
            (v3_root / ".coworkers/tasks/README.md").write_text(
                "# Task workspaces\n\n## Closed task archive\n\n"
                "| Closed | Task ID | Outcome | Lineage | Summary / verdict | Record |\n"
                "|---|---|---|---|---|---|\n"
                "| 2026-12-09 | closed_t | done | - | Done | `.coworkers/tasks/closed_t/README.md` |\n",
                encoding="utf-8",
            )
            (v3_root / ".coworkers/project-profile.md").write_text("# Custom profile\n", encoding="utf-8")

            v3_store = coord.Store(v3_root)
            # Negative case: active claim blocks migration with exit code 3.
            with self.assertRaises(coord.CoordinationError) as ctx:
                v3_store.migrate_layout(apply=False)
            self.assertEqual(ctx.exception.code, 3)

            # Clear claim and verify --dry-run does not mutate disk.
            empty_shared = (
                "# Shared coordination\n\n"
                "<!-- blueberry:claims:start -->\n"
                "| Claim | Task | Session | Resources | Since | Job |\n"
                "|---|---|---|---|---|---|\n"
                "<!-- blueberry:claims:end -->\n"
            )
            (v3_root / ".coworkers/shared/README.md").write_text(empty_shared, encoding="utf-8")
            dry = v3_store.migrate_layout(apply=False)
            self.assertFalse(dry["applied"])
            self.assertEqual(dry["from_version"], "v3")
            self.assertEqual(dry["to_version"], "v4")
            self.assertTrue(dry["moved_index"])
            self.assertTrue(dry["moved_shared"])
            self.assertFalse((v3_root / "ORBIT.md").exists())
            self.assertTrue((v3_root / "COWORKERS.md").exists())

            # Apply lossless v3 -> v4 migration.
            res = v3_store.migrate_layout(apply=True)
            self.assertTrue(res["applied"])
            self.assertTrue((v3_root / "ORBIT.md").is_file())
            self.assertFalse((v3_root / "COWORKERS.md").exists())
            self.assertIn("# ORBIT", (v3_root / "ORBIT.md").read_text(encoding="utf-8"))
            self.assertIn(".orbit/tasks/active_t/state.md", (v3_root / "ORBIT.md").read_text(encoding="utf-8"))
            self.assertIn("<!-- orbit:claims:start -->", (v3_root / ".orbit/shared/README.md").read_text(encoding="utf-8"))
            self.assertIn(".orbit/tasks/active_t/README.md", (v3_root / ".orbit/tasks/active_t/state.md").read_text(encoding="utf-8"))
            # Closed task body must remain byte-for-byte intact!
            self.assertEqual((v3_root / ".orbit/tasks/closed_t/state.md").read_text(encoding="utf-8"), closed_body)
            self.assertEqual((v3_root / ".orbit/project-profile.md").read_text(encoding="utf-8"), "# Custom profile\n")
            chk = v3_store.check(check_links=True)
            self.assertTrue(chk["ok"], chk)

    def test_install_diff_legacy_blueberry_v012_manifest_compat(self):
        # Simulate a Blueberry v0.1.2 install with legacy toolkit/ source paths, blueberry:router marker, and update-blueberry.
        with tempfile.TemporaryDirectory(prefix="orbit-v012-compat-") as tmp:
            old_root = Path(tmp).resolve()
            old_router = "# Task-local collaboration\nLegacy blueberry router v0.1.2.\n"
            (old_root / "AGENTS.md").write_text(
                f"<!-- blueberry:router:start -->\n{old_router}<!-- blueberry:router:end -->\n",
                encoding="utf-8",
            )
            (old_root / ".coworkers/tools/coord_lib").mkdir(parents=True)
            (old_root / ".coworkers/WORKFLOW.md").write_bytes((ROOT / "orbit/WORKFLOW.md").read_bytes())
            (old_root / ".coworkers/tools/coord.py").write_text("# old coord v0.1.2\n", encoding="utf-8")
            (old_root / ".agents/skills/fork-task").mkdir(parents=True)
            (old_root / ".agents/skills/fork-task/SKILL.md").write_bytes((ROOT / "skills/fork-task/SKILL.md").read_bytes())
            (old_root / ".agents/skills/update-blueberry").mkdir(parents=True)
            (old_root / ".agents/skills/update-blueberry/SKILL.md").write_text("# old update-blueberry\n", encoding="utf-8")
            (old_root / ".agents/skills/task").mkdir(parents=True)
            (old_root / ".agents/skills/task/SKILL.md").write_text("# local modified task skill\n", encoding="utf-8")

            v1_manifest = {
                "schema_version": 1,
                "source_root": "/old/blueberry",
                "files": {
                    "AGENTS.md": {
                        "source": "toolkit/general/system-prompts/project.md",
                        "sha256": hashlib.sha256(old_router.encode("utf-8")).hexdigest(),
                        "marker_block": "blueberry:router",
                    },
                    ".coworkers/WORKFLOW.md": {
                        "source": "toolkit/general/WORKFLOW.md",
                        "sha256": hashlib.sha256((ROOT / "orbit/WORKFLOW.md").read_bytes()).hexdigest(),
                    },
                    ".coworkers/tools/coord.py": {
                        "source": "toolkit/general/tools/coord.py",
                        "sha256": hashlib.sha256(b"# old coord v0.1.2\n").hexdigest(),
                    },
                    ".agents/skills/fork-task/SKILL.md": {
                        "source": "toolkit/general/skills/fork-task/SKILL.md",
                        "sha256": hashlib.sha256((ROOT / "skills/fork-task/SKILL.md").read_bytes()).hexdigest(),
                    },
                    ".agents/skills/update-blueberry/SKILL.md": {
                        "source": "toolkit/general/skills/update-blueberry/SKILL.md",
                        "sha256": hashlib.sha256(b"# old update-blueberry\n").hexdigest(),
                    },
                    ".agents/skills/task/SKILL.md": {
                        "source": "toolkit/specific/agent-specific/antigravity/skills/task/SKILL.md",
                        "sha256": hashlib.sha256(b"# original task skill\n").hexdigest(),
                    },
                },
            }
            (old_root / ".coworkers/install-manifest.json").write_text(json.dumps(v1_manifest), encoding="utf-8")

            old_store = coord.Store(old_root)
            diff = old_store.install_diff(str(ROOT))
            self.assertTrue(diff["manifest_found"])
            by_path = {item["path"]: item for item in diff["files"]}
            # Zero missing_upstream despite toolkit/ -> orbit/ + skills/ moves!
            self.assertFalse([i for i in diff["files"] if i["status"] == "missing_upstream"], diff["files"])
            self.assertEqual(by_path["AGENTS.md"]["status"], "upstream_only")
            self.assertEqual(by_path["AGENTS.md"]["source"], "orbit/system-prompts/project.md")
            self.assertEqual(by_path[".coworkers/WORKFLOW.md"]["status"], "unchanged")
            self.assertEqual(by_path[".coworkers/tools/coord.py"]["status"], "upstream_only")
            self.assertEqual(by_path[".agents/skills/fork-task/SKILL.md"]["status"], "unchanged")
            self.assertEqual(by_path[".agents/skills/update-blueberry/SKILL.md"]["status"], "upstream_only")
            self.assertEqual(by_path[".agents/skills/update-blueberry/SKILL.md"]["source"], "skills/update-orbit/SKILL.md")
            self.assertEqual(by_path[".agents/skills/task/SKILL.md"]["status"], "both_modified")
            # Uninstalled optional skills are listed in available_skills, never missing_local.
            avail = {s["name"] for s in diff["available_skills"]}
            self.assertEqual(avail, {"bind-role", "task-cleaner", "learn-from-target", "dream-reflect", "report-issue"})

            # --write-manifest upgrades cleanly to schema_version 2 with canonical paths.
            wm = old_store.install_diff(str(ROOT), write_manifest=True)
            self.assertTrue(wm["manifest_written"])
            new_manifest = json.loads((old_root / ".orbit/install-manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(new_manifest["schema_version"], 2)
            self.assertEqual(new_manifest["components"], ["orbit"])
            self.assertEqual(new_manifest["skills"], ["fork-task", "update-orbit"])
            self.assertEqual(new_manifest["files"]["AGENTS.md"]["marker_block"], "orbit:router")
            self.assertEqual(new_manifest["files"]["AGENTS.md"]["source"], "orbit/system-prompts/project.md")

    def test_migrate_layout_preserves_git_tracked_legacy_files_and_immutable_history(self):
        with tempfile.TemporaryDirectory(prefix="orbit-v3-git-mig-") as tmp:
            repo = Path(tmp).resolve()
            env = {**os.environ, "GIT_AUTHOR_NAME": "Test", "GIT_AUTHOR_EMAIL": "t@example.com",
                   "GIT_COMMITTER_NAME": "Test", "GIT_COMMITTER_EMAIL": "t@example.com"}
            subprocess.run(["git", "init", "-q"], cwd=repo, check=True, env=env)

            # Create a Git-tracked historical record under .coworkers/tasks/ (like orbit's own repo).
            (repo / ".coworkers/tasks/tracked_rec").mkdir(parents=True)
            tracked_body = "# tracked_rec\n\nHistorical record committed in Git.\n"
            (repo / ".coworkers/tasks/tracked_rec/README.md").write_text(tracked_body, encoding="utf-8")
            subprocess.run(["git", "add", ".coworkers/tasks/tracked_rec/README.md"], cwd=repo, check=True, env=env)
            subprocess.run(["git", "commit", "-q", "-m", "add tracked historical record"], cwd=repo, check=True, env=env)

            # Add untracked v3 workspace state (COWORKERS.md, shared, active task with prose citing .coworkers/,
            # and a legacy project-profile.md citing blueberry:learned).
            (repo / "COWORKERS.md").write_text(
                "# COWORKERS — project entry point\n\n"
                "- Workflow: `.coworkers/WORKFLOW.md`\n"
                "- Helper: `.coworkers/tools/coord.py`\n"
                "- Shared claims: `.coworkers/shared/README.md`\n\n"
                "## Project context\n\n"
                "- Local constraints: Preserve the tracked record in `.coworkers/tasks/tracked_rec/`.\n\n"
                "## Active task index\n\n"
                "| Added | Task ID | Purpose | State board |\n"
                "|---|---|---|---|\n"
                "| 2026-12-20 | mig_t | Test migration | `.coworkers/tasks/mig_t/state.md` |\n",
                encoding="utf-8",
            )
            (repo / ".coworkers/shared").mkdir(parents=True)
            (repo / ".coworkers/shared/README.md").write_text(
                "# Shared coordination\n\n<!-- blueberry:claims:start -->\n"
                "| Claim | Task | Session | Resources | Since | Job |\n|---|---|---|---|---|---|\n"
                "<!-- blueberry:claims:end -->\n",
                encoding="utf-8",
            )
            (repo / ".coworkers/tasks/mig_t/stages").mkdir(parents=True)
            (repo / ".coworkers/tasks/mig_t/README.md").write_text("# mig_t\n", encoding="utf-8")
            (repo / ".coworkers/tasks/mig_t/state.md").write_text(
                "# Task: mig_t\n\n## Current state\n\n"
                "- Goal: Test lossless v3 -> v4\n"
                "- Mode: solo\n- State: review\n- Stage: single_stage\n"
                "- Owner: solo/s1\n- Next: user — review\n- Workspace: (current workspace)\n"
                "- Records: .coworkers/tasks/mig_t/README.md\n"
                "- Plan: .coworkers/tasks/mig_t/README.md\n\n"
                "## Scope and acceptance\n\n"
                "- Acceptance: lossless `v3 (.coworkers/) -> v4 (.orbit/)` migration.\n"
                "- Dependencies: see `.coworkers/shared/README.md`\n\n"
                "## Decisions\n\n"
                "- 2026-12-20 10:00 solo/s1 — Keep v3 (.coworkers/) -> v4 (.orbit/) lossless.\n\n"
                "## Handoffs\n\n"
                "- 2026-12-20 10:05 solo/s1 — Audited .coworkers/dream-log.md provenance.\n",
                encoding="utf-8",
            )
            (repo / ".coworkers/tasks/README.md").write_text("# Task workspaces\n\n## Closed task archive\n", encoding="utf-8")
            (repo / ".coworkers/project-profile.md").write_text(
                "# Project profile\n\n- Target: `COWORKERS.md` and `<!-- blueberry:learned:start -->`\n",
                encoding="utf-8",
            )

            st = coord.Store(repo)
            dry = st.migrate_layout(apply=False)
            self.assertEqual(dry["preserved_tracked_files"], [".coworkers/tasks/tracked_rec/README.md"])

            res = st.migrate_layout(apply=True)
            self.assertTrue(res["applied"])
            self.assertEqual(res["preserved_tracked_files"], [".coworkers/tasks/tracked_rec/README.md"])

            # 1. Tracked legacy file is copied to .orbit/ AND preserved in place (git status stays clean for tracked files).
            self.assertEqual((repo / ".orbit/tasks/tracked_rec/README.md").read_text(encoding="utf-8"), tracked_body)
            self.assertEqual((repo / ".coworkers/tasks/tracked_rec/README.md").read_text(encoding="utf-8"), tracked_body)
            diff_tracked = subprocess.run(["git", "diff", "--name-only"], cwd=repo, capture_output=True, text=True, check=True)
            self.assertEqual(diff_tracked.stdout.strip(), "")

            # 2. Re-running migrate-layout dry-run is now idempotent (v4 -> v4, nothing left to move).
            dry2 = st.migrate_layout(apply=False)
            self.assertEqual(dry2["from_version"], "v4")
            self.assertEqual(dry2["moved_task_dirs"], [])
            self.assertEqual(dry2["preserved_tracked_files"], [".coworkers/tasks/tracked_rec/README.md"])

            # 3. Structural pointers rewritten, while Local constraints + Scope prose + Decisions + Handoffs stay unmutated!
            orbit_idx = (repo / "ORBIT.md").read_text(encoding="utf-8")
            self.assertIn("- Workflow: `.orbit/WORKFLOW.md`", orbit_idx)
            self.assertIn("- Local constraints: Preserve the tracked record in `.coworkers/tasks/tracked_rec/`.", orbit_idx)

            board = (repo / ".orbit/tasks/mig_t/state.md").read_text(encoding="utf-8")
            self.assertIn("- Records: .orbit/tasks/mig_t/README.md", board)
            self.assertIn("- Plan: .orbit/tasks/mig_t/README.md", board)
            self.assertIn("- Dependencies: see `.orbit/shared/README.md`", board)
            self.assertIn("lossless `v3 (.coworkers/) -> v4 (.orbit/)` migration.", board)
            self.assertIn("Keep v3 (.coworkers/) -> v4 (.orbit/) lossless.", board)
            self.assertIn("Audited .coworkers/dream-log.md provenance.", board)

            # 4. check() passes (zero false-positive issues on prose/Local constraints) AND warns on stale project-profile.md.
            chk = st.check(check_links=True)
            self.assertTrue(chk["ok"], chk)
            self.assertTrue(any("project-profile.md still references legacy Blueberry" in w for w in chk["warnings"]), chk["warnings"])

            # Updating project-profile.md clears the legacy warning cleanly.
            (repo / ".orbit/project-profile.md").write_text(
                "# Project profile\n\n- Target: `ORBIT.md` and `<!-- orbit:learned:start -->`\n",
                encoding="utf-8",
            )
            chk2 = st.check(check_links=True)
            self.assertTrue(chk2["ok"], chk2)
            self.assertFalse(any("project-profile.md" in w for w in chk2["warnings"]), chk2["warnings"])

    def test_install_diff_tracks_skill_openai_yaml_companions(self):
        with tempfile.TemporaryDirectory(prefix="orbit-openai-yaml-") as tmp:
            root = Path(tmp).resolve()
            (root / ".orbit").mkdir()
            # Install two skills + task helper, with stale openai.yaml companions on task & fork-task
            # and an up-to-date companion on task-cleaner.
            for local_rel, src_rel, stale in (
                (".agents/skills/task/SKILL.md", "orbit/adapters/antigravity/skills/task/SKILL.md", False),
                (".agents/skills/task/agents/openai.yaml", "orbit/adapters/antigravity/skills/task/agents/openai.yaml", True),
                (".agents/skills/fork-task/SKILL.md", "skills/fork-task/SKILL.md", False),
                (".agents/skills/fork-task/agents/openai.yaml", "skills/fork-task/agents/openai.yaml", True),
                (".agents/skills/task-cleaner/SKILL.md", "skills/task-cleaner/SKILL.md", False),
                (".agents/skills/task-cleaner/agents/openai.yaml", "skills/task-cleaner/agents/openai.yaml", False),
            ):
                dst = root / local_rel
                dst.parent.mkdir(parents=True, exist_ok=True)
                if stale:
                    dst.write_text("interface:\n  display_name: Old Blueberry\n", encoding="utf-8")
                else:
                    dst.write_bytes((ROOT / src_rel).read_bytes())

            st = coord.Store(root)

            # 1. Without a manifest, default discovery includes companion agents/openai.yaml files.
            diff_nom = st.install_diff(str(ROOT))
            by_path = {item["path"]: item for item in diff_nom["files"]}
            self.assertEqual(by_path[".agents/skills/task/agents/openai.yaml"]["status"], "unmanaged_no_base")
            self.assertEqual(by_path[".agents/skills/fork-task/agents/openai.yaml"]["status"], "unmanaged_no_base")
            self.assertEqual(by_path[".agents/skills/task-cleaner/agents/openai.yaml"]["status"], "unchanged")

            # 2. With an older manifest that only recorded SKILL.md (not openai.yaml),
            #    install_diff back-fills existing companion openai.yaml files on disk.
            old_manifest = {
                "schema_version": 2,
                "components": ["orbit"],
                "skills": ["fork-task", "task-cleaner"],
                "files": {
                    ".agents/skills/task/SKILL.md": {
                        "source": "orbit/adapters/antigravity/skills/task/SKILL.md",
                        "sha256": hashlib.sha256((ROOT / "orbit/adapters/antigravity/skills/task/SKILL.md").read_bytes()).hexdigest(),
                    },
                    ".agents/skills/fork-task/SKILL.md": {
                        "source": "skills/fork-task/SKILL.md",
                        "sha256": hashlib.sha256((ROOT / "skills/fork-task/SKILL.md").read_bytes()).hexdigest(),
                    },
                    ".agents/skills/task-cleaner/SKILL.md": {
                        "source": "skills/task-cleaner/SKILL.md",
                        "sha256": hashlib.sha256((ROOT / "skills/task-cleaner/SKILL.md").read_bytes()).hexdigest(),
                    },
                },
            }
            (root / ".orbit/install-manifest.json").write_text(json.dumps(old_manifest), encoding="utf-8")
            diff_m = st.install_diff(str(ROOT))
            by_path_m = {item["path"]: item for item in diff_m["files"]}
            self.assertEqual(by_path_m[".agents/skills/task/agents/openai.yaml"]["status"], "unmanaged_no_base")
            self.assertEqual(by_path_m[".agents/skills/fork-task/agents/openai.yaml"]["status"], "unmanaged_no_base")
            self.assertEqual(by_path_m[".agents/skills/task-cleaner/agents/openai.yaml"]["status"], "unchanged")

            # 3. Once tracked in the manifest with a matching base hash, stale companions classify as upstream_only.
            stale_sha = hashlib.sha256(b"interface:\n  display_name: Old Blueberry\n").hexdigest()
            old_manifest["files"][".agents/skills/fork-task/agents/openai.yaml"] = {
                "source": "skills/fork-task/agents/openai.yaml",
                "sha256": stale_sha,
            }
            (root / ".orbit/install-manifest.json").write_text(json.dumps(old_manifest), encoding="utf-8")
            diff_3way = st.install_diff(str(ROOT))
            by_path_3way = {item["path"]: item for item in diff_3way["files"]}
            self.assertEqual(by_path_3way[".agents/skills/fork-task/agents/openai.yaml"]["status"], "upstream_only")

            # 4. After refreshing stale companions and writing the manifest, they are tracked and unchanged.
            (root / ".agents/skills/task/agents/openai.yaml").write_bytes(
                (ROOT / "orbit/adapters/antigravity/skills/task/agents/openai.yaml").read_bytes()
            )
            (root / ".agents/skills/fork-task/agents/openai.yaml").write_bytes(
                (ROOT / "skills/fork-task/agents/openai.yaml").read_bytes()
            )
            wm = st.install_diff(str(ROOT), write_manifest=True)
            self.assertTrue(wm["manifest_written"])
            saved = json.loads((root / ".orbit/install-manifest.json").read_text(encoding="utf-8"))
            self.assertIn(".agents/skills/task/agents/openai.yaml", saved["files"])
            self.assertIn(".agents/skills/fork-task/agents/openai.yaml", saved["files"])
            self.assertIn(".agents/skills/task-cleaner/agents/openai.yaml", saved["files"])
            diff_clean = st.install_diff(str(ROOT))
            self.assertTrue(all(item["status"] == "unchanged" for item in diff_clean["files"]), diff_clean["files"])


if __name__ == "__main__":
    unittest.main()
