"""Tests for ui/orbit-ui/bin/orbit-ui launcher and nvim/ pure-Lua cockpit (headless Neovim tests auto-skip if nvim < 0.10)."""

import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
LAUNCHER = ROOT / "ui/orbit-ui/bin/orbit-ui"
NVIM_INIT = ROOT / "ui/orbit-ui/nvim/init.lua"
HELPER = ROOT / "orbit/tools/coord.py"

spec = importlib.util.spec_from_file_location("coord_orbit_ui", HELPER)
coord = importlib.util.module_from_spec(spec)
spec.loader.exec_module(coord)


def _nvim_version_tuple():
    nvim = shutil.which("nvim")
    if not nvim:
        return None
    try:
        proc = subprocess.run([nvim, "--version"], capture_output=True, text=True, timeout=5)
    except OSError:
        return None
    if proc.returncode != 0:
        return None
    m = re.search(r"NVIM\s+v(\d+)\.(\d+)", proc.stdout)
    if not m:
        return None
    return (int(m.group(1)), int(m.group(2)))


NVIM_VER = _nvim_version_tuple()
HAS_NVIM_010 = NVIM_VER is not None and (NVIM_VER[0] > 0 or NVIM_VER[1] >= 10)


class OrbitUILauncherTests(unittest.TestCase):
    def test_expected_files_exist_and_launcher_executable(self):
        self.assertTrue(LAUNCHER.is_file())
        self.assertTrue(os.access(LAUNCHER, os.X_OK), "ui/orbit-ui/bin/orbit-ui must be executable")
        for rel in (
            "ui/orbit-ui/nvim/init.lua",
            "ui/orbit-ui/nvim/lua/plugins.lua",
            "ui/orbit-ui/nvim/lazy-lock.json",
            "ui/orbit-ui/nvim/lua/orbit/config.lua",
            "ui/orbit-ui/nvim/lua/orbit/init.lua",
            "ui/orbit-ui/nvim/lua/orbit/chrome.lua",
            "ui/orbit-ui/nvim/lua/orbit/coord.lua",
            "ui/orbit-ui/nvim/lua/orbit/sidebar.lua",
            "ui/orbit-ui/nvim/lua/orbit/watch.lua",
            "ui/orbit-ui/nvim/lua/orbit/health.lua",
        ):
            self.assertTrue((ROOT / rel).is_file(), rel)

        lock = json.loads((ROOT / "ui/orbit-ui/nvim/lazy-lock.json").read_text(encoding="utf-8"))
        for plugin in ("lazy.nvim", "render-markdown.nvim", "diffview.nvim", "mini.pick", "nvim-treesitter"):
            self.assertIn(plugin, lock)
            self.assertTrue(lock[plugin].get("commit"), f"{plugin} missing pinned commit")

    def test_help_flag_and_missing_nvim_error(self):
        help_res = subprocess.run([str(LAUNCHER), "--help"], capture_output=True, text=True, timeout=5)
        self.assertEqual(help_res.returncode, 0, help_res.stderr)
        for flag in ("--root", "--task", "--popup", "--no-popup", "--readonly", "--sync", "--no-plugins", "--ascii", "--install", "--uninstall", "--init-config"):
            self.assertIn(flag, help_res.stdout)

        # Simulate PATH without nvim (keeping bash/readlink/dirname/head available via /usr/bin:/bin)
        with tempfile.TemporaryDirectory(prefix="orbit-no-nvim-") as tmp:
            clean_env = {k: v for k, v in os.environ.items() if k not in ("PATH", "TMUX")}
            clean_env["PATH"] = f"{tmp}:/usr/bin:/bin"
            if not (Path("/usr/bin/nvim").exists() or Path("/bin/nvim").exists()):
                miss = subprocess.run([str(LAUNCHER)], env=clean_env, capture_output=True, text=True, timeout=5)
                self.assertEqual(miss.returncode, 127)
                self.assertIn("Neovim >= 0.10", miss.stderr)

    @unittest.skipUnless(HAS_NVIM_010, "requires Neovim >= 0.10 on PATH")
    def test_popup_falls_back_cleanly_outside_tmux(self):
        env = dict(os.environ)
        env.pop("TMUX", None)
        with tempfile.TemporaryDirectory(prefix="orbit-popup-fallback-") as tmp:
            env["XDG_DATA_HOME"] = tmp
            env["XDG_STATE_HOME"] = tmp
            env["XDG_CACHE_HOME"] = tmp
            env["ORBIT_CONFIG_FILE"] = str(Path(tmp) / "missing-config.toml")
            res = subprocess.run(
                [str(LAUNCHER), "--popup", "--no-plugins", "--", "--headless", "+qa"],
                env=env, capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("falling back to direct launch", res.stderr)

    def test_install_uninstall_and_init_config(self):
        with tempfile.TemporaryDirectory(prefix="orbit-install-test-") as tmp:
            prefix = Path(tmp) / "bin"
            cfg_file = Path(tmp) / "config.toml"
            env = dict(os.environ)
            # Isolate PATH from globally installed binaries (e.g. ~/.local/bin/orbit) so
            # `--install --name orbit` does not trip the launcher's shadow guard, while
            # keeping /usr/bin:/bin available for the `--name sh` collision assertion.
            env["PATH"] = f"{prefix}:/usr/bin:/bin"
            env["ORBIT_CONFIG_FILE"] = str(cfg_file)

            inst = subprocess.run([str(LAUNCHER), "--install", "--prefix", str(prefix)], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(inst.returncode, 0, inst.stderr)
            link = prefix / "orbit-ui"
            self.assertTrue(link.is_symlink())
            self.assertEqual(link.resolve(), LAUNCHER.resolve())

            uninst = subprocess.run([str(LAUNCHER), "--uninstall", "--prefix", str(prefix)], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(uninst.returncode, 0, uninst.stderr)
            self.assertFalse(link.exists())

            init_cfg = subprocess.run([str(LAUNCHER), "--init-config"], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(init_cfg.returncode, 0, init_cfg.stderr)
            self.assertTrue(cfg_file.is_file())
            txt = cfg_file.read_text(encoding="utf-8")
            self.assertIn("[launch]", txt)
            self.assertIn('command = "orbit-ui"', txt)
            self.assertIn("popup = false", txt)
            self.assertIn("fold_unchanged = true", txt)
            self.assertIn("auto_close_files = true", txt)
            self.assertIn("wrap = true", txt)
            self.assertIn('history_panel = "left"', txt)

            init_pop = subprocess.run([str(LAUNCHER), "--init-config", "--popup", "--name", "orbit", "--force"], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(init_pop.returncode, 0, init_pop.stderr)
            pop_txt = cfg_file.read_text(encoding="utf-8")
            self.assertIn("popup = true", pop_txt)
            self.assertIn('command = "orbit"', pop_txt)

            # --install picks up launch.command = "orbit" from config.toml automatically
            inst_custom = subprocess.run([str(LAUNCHER), "--install", "--prefix", str(prefix)], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(inst_custom.returncode, 0, inst_custom.stderr)
            orbit_link = prefix / "orbit"
            self.assertTrue(orbit_link.is_symlink())
            self.assertEqual(orbit_link.resolve(), LAUNCHER.resolve())

            # --uninstall removes launch.command = "orbit" cleanly
            uninst_custom = subprocess.run([str(LAUNCHER), "--uninstall", "--prefix", str(prefix)], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(uninst_custom.returncode, 0, uninst_custom.stderr)
            self.assertFalse(orbit_link.exists())

            # PATH collision guard refuses to shadow an existing unrelated binary (e.g. sh)
            collide = subprocess.run([str(LAUNCHER), "--install", "--prefix", str(prefix), "--name", "sh"], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(collide.returncode, 2)
            self.assertIn("refusing to shadow", collide.stderr)

            # Invalid command name rejected
            bad_name = subprocess.run([str(LAUNCHER), "--install", "--prefix", str(prefix), "--name", "../bad"], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(bad_name.returncode, 2)
            self.assertIn("invalid command name", bad_name.stderr)

    def test_coord_lua_follows_protocol_discovery_priority(self):
        coord_lua = (ROOT / "ui/orbit-ui/nvim/lua/orbit/coord.lua").read_text(encoding="utf-8")
        idx_env = coord_lua.index("vim.env.ORBIT_COORD_SCRIPT")
        idx_local = coord_lua.index('root .. "/.orbit/tools/coord.py"')
        idx_bundled = coord_lua.index('state.repo_dir .. "/orbit/tools/coord.py"')
        self.assertLess(idx_env, idx_local, "ORBIT_COORD_SCRIPT must take priority over local .orbit/tools/coord.py")
        self.assertLess(idx_local, idx_bundled, "project-local .orbit/tools/coord.py must take priority over bundled orbit/tools/coord.py")
        init_lua = (ROOT / "ui/orbit-ui/nvim/init.lua").read_text(encoding="utf-8")
        self.assertIn('vim.fn.fnamemodify(repo_nvim_dir, ":h:h:h")', init_lua)


@unittest.skipUnless(HAS_NVIM_010 and os.name == "posix", "requires Neovim >= 0.10 on POSIX")
class OrbitUIHeadlessNeovimTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="orbit-ui-nvim-")
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name).resolve()
        self.repo = self.base / "repo"
        self.repo.mkdir()
        self.xdg = self.base / "xdg"
        self.xdg.mkdir()

        # Initialize disposable Git repo + linked worktree
        git_env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        self._git(self.repo, git_env, "init", "-q", "--template=")
        (self.repo / "app.py").write_text("print('hello')\n")
        self._git(self.repo, git_env, "add", "app.py")
        self._git(self.repo, git_env, "commit", "-qm", "init")
        self.wt = self.base / "wt-alpha"
        self._git(self.repo, git_env, "worktree", "add", "-qb", "task/wt_alpha", str(self.wt))

        # Populate Orbit coordination state
        self.store = coord.Store(self.repo)
        self.store.update("ORBIT.md", "missing", (ROOT / "orbit/templates/ORBIT.template.md").read_text())
        self.store.update(coord.SHARED, "missing", (ROOT / "orbit/templates/SHARED.template.md").read_text())

        self.store.init_task("api_refactor", "Refactor API", "planner/p1")
        self.store.record_entry(
            "api_refactor", "handoff", "executor/e1", "Hit schema mismatch",
            state="blocked", next_action="planner/p1 — decide user_id type", blocker="schema mismatch",
        )
        self.store.init_task("wt_alpha", "Worktree feature", "planner/p1", workspace="../wt-alpha")
        self.store.record_entry(
            "wt_alpha", "handoff", "executor/e2", "Started worktree slice",
            state="running", next_action="executor/e2 — finish tests",
        )
        self.store.init_task("old_done", "Completed task", "planner/p1")
        self.store.close_task("old_done", "planner/p1", "Shipped cleanly")

        # Add a stage plan, a run log, an active claim with a dead PID, and a README-only archived task
        stage_file = self.repo / ".orbit/tasks/api_refactor/stages/01_plan.md"
        stage_file.write_text("# Stage 01\n")
        run_log = self.repo / ".orbit/tasks/api_refactor/runs/01/test.log"
        run_log.parent.mkdir(parents=True, exist_ok=True)
        run_log.write_text("line 1\n")
        self.store.change_claim("claim", "api_refactor", "executor/e1", ("host/n0/gpu/0",), job="train", pid=999999)
        legacy_dir = self.repo / ".orbit/tasks/legacy_done"
        legacy_dir.mkdir(parents=True, exist_ok=True)
        (legacy_dir / "README.md").write_text("# legacy_done\n\nArchived summary.\n")

    def _git(self, cwd, env, *args):
        subprocess.run(
            ["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
             "-c", "commit.gpgSign=false", "-c", f"core.hooksPath={os.devnull}", *args],
            cwd=cwd, env=env, capture_output=True, text=True, check=True, timeout=15,
        )

    def _run_nvim_lua(self, lua_code, extra_env=None):
        script = self.base / "probe.lua"
        script.write_text(lua_code, encoding="utf-8")
        env = dict(os.environ)
        env.update({
            "NVIM_APPNAME": "orbit",
            "ORBIT_REPO_DIR": str(ROOT),
            "ORBIT_TARGET_ROOT": str(self.repo),
            "ORBIT_NO_PLUGINS": "1",
            "ORBIT_CONFIG_FILE": str(self.xdg / "nonexistent-config.toml"),
            "XDG_DATA_HOME": str(self.xdg / "data"),
            "XDG_STATE_HOME": str(self.xdg / "state"),
            "XDG_CACHE_HOME": str(self.xdg / "cache"),
        })
        if extra_env:
            env.update(extra_env)
        proc = subprocess.run(
            ["nvim", "--headless", "-u", str(NVIM_INIT), "--cmd", "set columns=120 lines=35", "-c", f"luafile {script}", "-c", "qa!"],
            cwd=self.repo, env=env, capture_output=True, text=True, timeout=20,
        )
        return proc

    def test_coord_sidebar_watch_protection_cas_and_health(self):
        out_json = self.base / "result.json"
        lua = f"""
local coord = require("orbit.coord")
local sidebar = require("orbit.sidebar")
local watch = require("orbit.watch")
local health = require("orbit.health")

local root = coord.resolve_root({str(self.repo)!r})
local parsed, perr = coord.fetch_status_sync(root)
assert(perr == nil, "fetch_status_sync failed: " .. tostring(perr))
assert(parsed.schema_version == 1, "expected schema_version == 1")
assert(#parsed.attention == 1 and parsed.attention[1].task == "api_refactor")
assert(#parsed.active == 1 and parsed.active[1].task == "wt_alpha")
assert(#parsed.closed == 2, "expected 2 closed tasks (old_done + legacy_done)")
assert(#parsed.claims == 1)

-- Defensive workspace resolution
local ws_cur = coord.resolve_workspace(root, "(current workspace)")
assert(ws_cur.path == root and not ws_cur.is_worktree and ws_cur.warning == nil)
local ws_wt = coord.resolve_workspace(root, "../wt-alpha")
assert(ws_wt.path == {str(self.wt)!r} and ws_wt.is_worktree and ws_wt.warning == nil)
local ws_bad = coord.resolve_workspace(root, "../does-not-exist")
assert(ws_bad.path == root and not ws_bad.is_worktree and ws_bad.warning ~= nil)

-- Canonical pickup prompt & single-line entry normalization
local prompt = coord.build_pickup_prompt(parsed.attention[1])
assert(prompt:find("Work on task api_refactor:", 1, true) ~= nil)
assert(prompt:find("rev=", 1, true) ~= nil)
local norm, nerr = coord.normalize_entry_text({{ "  line one $VAR  ", "  `backtick` line two  " }})
assert(nerr == nil and norm == "line one $VAR `backtick` line two")

-- Pure sidebar rendering (dual-section Cockpit v2 + explicit expand for task & stages)
local r0 = sidebar.build_render(parsed, {{ root = root, selected_task = "api_refactor" }}, 32)
local j0 = table.concat(r0.lines, "\\n")
assert(j0:find("stages/", 1, true) == nil, "selected task must stay collapsed until explicitly expanded")
local r1 = sidebar.build_render(parsed, {{
  root = root,
  selected_task = "api_refactor",
  expanded_tasks = {{ api_refactor = true }},
  expanded_stages = {{ api_refactor = true }},
  closed_expanded = true,
  claims_expanded = true,
}}, 32)
local joined = table.concat(r1.lines, "\\n")
assert(joined:find("Search or run", 1, true) ~= nil)
assert(joined:find("SPACES / TASKS", 1, true) ~= nil)
assert(joined:find("stages/", 1, true) ~= nil, "expanded selected task should display stages/ subdir")
assert(joined:find("01_plan", 1, true) ~= nil, "expanded selected task should list stage plan")
assert(joined:find("AGENTS / QUEUE", 1, true) ~= nil)
assert(joined:find("Needs you (1)", 1, true) ~= nil)
assert(joined:find("Working (1)", 1, true) ~= nil)
assert(joined:find("Closed (2)", 1, true) ~= nil)
assert(joined:find("[BLK] api_refactor", 1, true) ~= nil)
assert(joined:find("[RUN] wt_alpha", 1, true) ~= nil)
assert(joined:find("[DON] old_done", 1, true) ~= nil)
assert(joined:find("[ARC] legacy_done", 1, true) ~= nil)
assert(joined:find("CLAIMS (1)", 1, true) ~= nil)
assert(joined:find("[STALE?]", 1, true) ~= nil)
assert(#r1.highlights > 0)

-- Live sidebar open & extmarks
sidebar.open(root, "api_refactor")
local st = sidebar.get_state()
assert(st.buf and vim.api.nvim_buf_is_valid(st.buf))

-- Read-only buffer protection on all 4 coord-managed files + runs/**, while stages/*.md stays editable
local function check_ro(rel, expect_ro)
  vim.cmd("edit " .. vim.fn.fnameescape(root .. "/" .. rel))
  local b = vim.api.nvim_get_current_buf()
  assert(vim.bo[b].modifiable == (not expect_ro), rel .. " modifiable mismatch")
  assert(vim.bo[b].readonly == expect_ro, rel .. " readonly mismatch")
end
check_ro("ORBIT.md", true)
check_ro(".orbit/shared/README.md", true)
check_ro(".orbit/tasks/README.md", true)
check_ro(".orbit/tasks/api_refactor/state.md", true)
check_ro(".orbit/tasks/api_refactor/runs/01/test.log", true)
check_ro(".orbit/tasks/api_refactor/stages/01_plan.md", false)

-- Watch signature detects state.md mutation & new tasks
local sig1 = watch.compute_signature(root)

-- CAS handoff via --msg-file - (preserves $VAR & backticks) + stale exit 3 detection
local rev0 = parsed.attention[1].board_revision
local ok_res = coord.handoff(root, {{
  task = "api_refactor",
  by = "user/orbit-ui",
  expected = rev0,
  msg = "Keep $VAR and `ticks` verbatim",
}})
assert(ok_res.ok == true and ok_res.exit_code == 0, "handoff failed: " .. tostring(ok_res.error))
local stale_res = coord.handoff(root, {{
  task = "api_refactor",
  by = "user/orbit-ui",
  expected = rev0,
  msg = "Stale write",
}})
assert(stale_res.ok == false and stale_res.exit_code == 3, "expected exit 3 on stale CAS")

local sig2 = watch.compute_signature(root)
assert(sig1 ~= sig2, "watch signature should change after handoff")

-- Health check runs without Lua error
local h_ok, h_err = pcall(health.check)
assert(h_ok, "health.check failed: " .. tostring(h_err))

vim.fn.writefile({{ vim.json.encode({{ status = "ok", rev = ok_res.data.revision }}) }}, {str(out_json)!r})
"""
        proc = self._run_nvim_lua(lua)
        self.assertEqual(proc.returncode, 0, f"stdout={proc.stdout}\nstderr={proc.stderr}")
        self.assertTrue(out_json.is_file(), f"probe did not write result: {proc.stderr}")
        self.assertEqual(json.loads(out_json.read_text())["status"], "ok")
        board_text = (self.repo / ".orbit/tasks/api_refactor/state.md").read_text()
        self.assertIn("Keep $VAR and `ticks` verbatim", board_text)

    def test_readonly_mode_blocks_writes_and_protects_buffers(self):
        out_json = self.base / "ro.json"
        lua = f"""
local coord = require("orbit.coord")
local root = coord.resolve_root({str(self.repo)!r})
local res = coord.handoff(root, {{ task = "api_refactor", msg = "should fail" }})
assert(res.ok == false and res.kind == "readonly")
vim.cmd("edit " .. vim.fn.fnameescape(root .. "/app.py"))
local b = vim.api.nvim_get_current_buf()
assert(vim.bo[b].modifiable == false and vim.bo[b].readonly == true)
vim.fn.writefile({{ "OK" }}, {str(out_json)!r})
"""
        proc = self._run_nvim_lua(lua, extra_env={"ORBIT_READONLY": "1"})
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(out_json.read_text().strip(), "OK")

    def test_ux_autopen_wrap_mouse_diff_help_and_focus(self):
        out_json = self.base / "ux.json"
        lua = f"""
local blue = require("orbit")
local chrome = require("orbit.chrome")
local coord = require("orbit.coord")
local sidebar = require("orbit.sidebar")
local root = coord.resolve_root({str(self.repo)!r})

-- Responsive width breakpoints
assert(sidebar.sidebar_width(80) == 0, "narrow <90 cols must auto-hide rail")
assert(sidebar.sidebar_width(100) == 26, "medium 90..119 cols must use 26")
assert(sidebar.sidebar_width(130) == 32, "wide >=120 cols must use 32")

sidebar.open(root, "api_refactor")
local ok_wait = vim.wait(3000, function()
  local st = sidebar.get_state()
  return st.data ~= nil and st.initial_loaded == true
end, 20)
assert(ok_wait, "sidebar did not finish initial load")

local st = sidebar.get_state()
-- Global statusline, no swapfiles, Closed collapsed by default, active-only tab scoping
assert(vim.o.laststatus == 3, "laststatus must be 3 (single global bottom bar)")
assert(vim.o.swapfile == false, "swapfile must be disabled globally to prevent E325")
assert(st.closed_expanded == false, "Closed section must start collapsed by default")
local init_tabs = chrome.get_open_tabs()
local tab_set = {{}}
for _, tid in ipairs(init_tabs) do tab_set[tid] = true end
assert(tab_set["api_refactor"] and tab_set["wt_alpha"], "active/attention tasks should seed tabline")
assert(not tab_set["old_done"] and not tab_set["legacy_done"], "closed/archived tasks must not pre-populate tabline")

-- Focus remains on sidebar, cursor is on api_refactor row, and right pane auto-opened state.md
assert(vim.api.nvim_get_current_win() == st.win, "focus should stay on sidebar after initial open")
local cur_line = vim.api.nvim_win_get_cursor(st.win)[1]
local cur_item = st.line_map[cur_line]
assert(cur_item and (cur_item.kind == "task" or cur_item.kind == "space_task") and cur_item.task.task == "api_refactor", "cursor should start on api_refactor")

-- Mouse & 1/2/3/o rail keymaps + global <leader>1/2/3 keymaps
assert(vim.fn.maparg("<LeftRelease>", "n", false, true).lhs ~= nil, "<LeftRelease> must be bound")
assert(vim.fn.maparg("<2-LeftMouse>", "n", false, true).lhs ~= nil, "<2-LeftMouse> must be bound")
for _, k in ipairs({{ "1", "2", "3", "o", "za", "zo", "zc", "<Left>", "<Right>", "g", "H" }}) do
  assert(vim.fn.maparg(k, "n", false, true).lhs ~= nil, "rail keymap missing: " .. k)
end
local sp_map = vim.fn.maparg("<Space>", "n", false, true)
assert(sp_map.lhs ~= nil and sp_map.nowait ~= 1, "sidebar must bind <Space> without nowait so <Space>1/2/3 work")
for _, gk in ipairs({{ " 1", " 2", " 3" }}) do
  assert(vim.fn.maparg(gk, "n", false, true).lhs ~= nil, "global mode keymap missing: " .. gk)
end

-- Toggle focus moves to right pane showing state.md with clean Markdown [VIEW] margins, wrap, swapfile=false, q mapped, and board extmarks
sidebar.toggle_focus()
local rwin = vim.api.nvim_get_current_win()
assert(rwin ~= st.win, "toggle_focus should move to right pane")
local rbuf = vim.api.nvim_win_get_buf(rwin)
assert(vim.api.nvim_buf_get_name(rbuf):match("/%.orbit/tasks/api_refactor/state%.md$"), "right pane should auto-open state.md")
assert(vim.wo[rwin].wrap == true and vim.wo[rwin].linebreak == true and vim.wo[rwin].breakindentopt == "shift:2", "state.md must have soft wrap + hanging indent")
assert(vim.wo[rwin].number == false and vim.wo[rwin].signcolumn == "no" and vim.wo[rwin].statuscolumn == "  ", "Markdown [VIEW] must hide margins and add 2-space left padding")
assert(vim.bo[rbuf].swapfile == false, "protected state.md must disable swapfile")
assert(chrome.winbar():find("%#OrbitAttention#", 1, true) ~= nil, "winbar should color-code blocked state with OrbitAttention")
assert(st.current_file == vim.fs.normalize(root .. "/.orbit/tasks/api_refactor/state.md"), "sidebar should track current_file")
assert(vim.fn.maparg("q", "n", false, true).lhs ~= nil, "protected state.md must map q back to sidebar")
local decor_ns = vim.api.nvim_get_namespaces()["orbit_board_decor"]
assert(decor_ns ~= nil, "orbit_board_decor namespace must exist")
local decor_marks = vim.api.nvim_buf_get_extmarks(rbuf, decor_ns, 0, -1, {{}})
assert(#decor_marks >= 4, "state.md must have State/Stage/Next/Handoff extmarks, got " .. #decor_marks)

-- Toggle focus returns to sidebar
sidebar.toggle_focus()
assert(vim.api.nvim_get_current_win() == st.win, "second toggle_focus should return to sidebar")

-- Pure-Lua diff opens a read-only ft=diff scratch buffer (not :terminal) with g/H scope bindings + smart scope detection
local clean_scope = sidebar.choose_default_diff_scope(root)
assert(clean_scope == "history" or clean_scope == "branch" or clean_scope == "working", "unexpected default diff scope: " .. tostring(clean_scope))
sidebar.open_diff_for_task(nil, "history")
local dwin = vim.api.nvim_get_current_win()
local dbuf = vim.api.nvim_win_get_buf(dwin)
assert(vim.bo[dbuf].buftype == "nofile", "pure-Lua diff must use nofile scratch buffer, not terminal")
assert(vim.bo[dbuf].filetype == "diff", "pure-Lua diff must set filetype=diff")
assert(vim.bo[dbuf].modifiable == false, "pure-Lua diff must be read-only")
assert(vim.fn.maparg("g", "n", false, true).lhs ~= nil, "diff buffer must bind g for scope picker")
assert(vim.fn.maparg("H", "n", false, true).lhs ~= nil, "diff buffer must bind H for commit history")
local dlines = vim.api.nvim_buf_get_lines(dbuf, 0, -1, false)
assert(#dlines >= 3, "pure-Lua history diff should include header + commit log")

-- Help float opens and toggles closed cleanly
sidebar.open_help()
assert(st.help_win and vim.api.nvim_win_is_valid(st.help_win), "help float should open")
sidebar.open_help()
assert(st.help_win == nil, "second open_help should close help float")

-- Dark-series palette: no cterm.reverse or glaring white/neon backgrounds, and legible muted contrast
for _, grp in ipairs({{ "StatusLine", "TabLine", "TabLineFill", "WinBar", "RenderMarkdownCode", "RenderMarkdownCodeInline", "RenderMarkdownH1Bg", "Visual", "Pmenu" }}) do
  local hl = vim.api.nvim_get_hl(0, {{ name = grp, link = false }})
  assert(not (hl.cterm and hl.cterm.reverse), grp .. " must not use cterm.reverse")
  assert(hl.ctermbg ~= 15 and hl.ctermbg ~= 14 and hl.ctermbg ~= 10, grp .. " must not use glaring white/neon ctermbg")
end
for _, grp in ipairs({{ "OrbitMuted", "OrbitClosed", "OrbitAge" }}) do
  local hl = vim.api.nvim_get_hl(0, {{ name = grp, link = false }})
  assert(hl.ctermfg and hl.ctermfg >= 245, grp .. " muted contrast too dim: " .. tostring(hl.ctermfg))
end
local wb_hl = vim.api.nvim_get_hl(0, {{ name = "WinBar", link = false }})
assert(wb_hl.underline == true and wb_hl.ctermbg and wb_hl.ctermbg >= 237, "WinBar must be visually separated with underline and elevated bg")
local attn_hl = vim.api.nvim_get_hl(0, {{ name = "OrbitAttention", link = false }})
assert(attn_hl.ctermfg == 203, "OrbitAttention should use vibrant coral-red (ctermfg=203)")
local cf_hl = vim.api.nvim_get_hl(0, {{ name = "OrbitCurrentFile", link = false }})
assert(cf_hl.ctermfg == 255 and cf_hl.bold == true, "OrbitCurrentFile should be bold white (ctermfg=255)")
for _, grp in ipairs({{ "DiffAdd", "DiffDelete", "diffAdded", "diffRemoved" }}) do
  local hl = vim.api.nvim_get_hl(0, {{ name = grp, link = false }})
  assert(hl.bg ~= nil and hl.ctermbg ~= nil, grp .. " must define dark diff background")
  assert(not (hl.cterm and hl.cterm.reverse), grp .. " must not use cterm.reverse")
end

-- Top bar tabline & right-pane winbar & unified palette items
local tl = chrome.tabline()
assert(tl:find("api_refactor", 1, true) ~= nil, "tabline should show open task tab")
assert(tl:find("Board", 1, true) ~= nil and tl:find("Files", 1, true) ~= nil and tl:find("Diff", 1, true) ~= nil, "tabline should show Board/Files/Diff pills")
local pitems = chrome.build_palette_items()
assert(#pitems >= 10, "command palette should include tasks and actions")

-- Viewer-First Mode round-trip on editable stage file + refusal on protected state.md
vim.cmd("edit " .. vim.fn.fnameescape(root .. "/.orbit/tasks/api_refactor/stages/01_plan.md"))
local sbuf = vim.api.nvim_get_current_buf()
assert(vim.bo[sbuf].modifiable == true, "editable stage file keeps modifiable=true")
assert(vim.b[sbuf].orbit_edit_mode == false, "editable file starts in [VIEW] mode")
assert(vim.fn.maparg("q", "n", false, true).lhs ~= nil, "[VIEW] mode maps q to quit")
for _, mk in ipairs({{ "1", "2", "3" }}) do
  assert(vim.fn.maparg(mk, "n", false, true).lhs ~= nil, "[VIEW] mode must bind " .. mk .. " for mode switching")
end
local view_sp = vim.fn.maparg("<Space>", "n", false, true)
assert(view_sp.lhs ~= nil and view_sp.nowait ~= 1, "[VIEW] <Space> must not use nowait so <Space>1/2/3 work")
assert(chrome.winbar():find("VIEW", 1, true) ~= nil, "winbar shows [VIEW] badge")

assert(blue.set_edit_mode(sbuf, true) == true, "set_edit_mode(true) succeeds on editable file")
assert(vim.b[sbuf].orbit_edit_mode == true)
assert(vim.wo[vim.api.nvim_get_current_win()].number == true and vim.wo[vim.api.nvim_get_current_win()].signcolumn == "yes" and vim.wo[vim.api.nvim_get_current_win()].statuscolumn == "", "[EDIT] mode restores line numbers/signcolumn and clears padding")
local q_edit = vim.fn.maparg("q", "n", false, true)
assert(q_edit.lhs == nil or q_edit.buffer == 0, "[EDIT] mode removes buffer-local q override (global fallback exits EDIT safely)")
assert(vim.fn.maparg("1", "n", false, true).lhs == nil, "[EDIT] mode frees 1/2/3 for Vim counts")
assert(vim.fn.maparg("<C-s>", "n", false, true).lhs ~= nil, "[EDIT] mode binds <C-s>")
assert(chrome.winbar():find("EDIT", 1, true) ~= nil, "winbar shows [EDIT] badge")

assert(blue.set_edit_mode(sbuf, false) == true, "set_edit_mode(false) returns to [VIEW]")
assert(vim.b[sbuf].orbit_edit_mode == false)
assert(vim.wo[vim.api.nvim_get_current_win()].number == false and vim.wo[vim.api.nvim_get_current_win()].signcolumn == "no" and vim.wo[vim.api.nvim_get_current_win()].statuscolumn == "  ", "[VIEW] mode hides margins and restores left padding")
assert(vim.fn.maparg("q", "n", false, true).lhs ~= nil, "[VIEW] mode restores q mapping")

vim.cmd("edit " .. vim.fn.fnameescape(root .. "/.orbit/tasks/api_refactor/state.md"))
local pbuf = vim.api.nvim_get_current_buf()
assert(blue.set_edit_mode(pbuf, true) == false, "protected state.md must refuse [EDIT] mode")

-- Bottom ~25% log split opens alongside state.md and toggles closed cleanly
assert(sidebar.toggle_log_split() == true, "toggle_log_split should open runs/ log split")
assert(st.log_win and vim.api.nvim_win_is_valid(st.log_win), "log_win should be valid")
assert(vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(st.log_win)):match("/runs/01/test%.log$"), "log split should open newest run log")
assert(sidebar.toggle_log_split() == false, "second toggle_log_split should close log split")
assert(st.log_win == nil, "log_win should be cleared")

-- Tasks start collapsed; moving cursor onto a task must NOT auto-unfold it.
-- Expand api_refactor with <CR>, then expand stages/ with <CR>, then fold/unfold cleanly.
vim.api.nvim_set_current_win(st.win)
local task_row_line = nil
for lnum, item in pairs(st.line_map) do
  if item.kind == "space_task" and item.task and item.task.task == "api_refactor" then
    task_row_line = lnum
    break
  end
end
assert(task_row_line ~= nil, "api_refactor space_task row must exist")
assert(st.expanded_tasks["api_refactor"] ~= true, "task must start collapsed until Space/Enter")
vim.api.nvim_win_set_cursor(st.win, {{ task_row_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
assert(st.expanded_tasks["api_refactor"] == true, "<CR> must expand task dir")

local toggle_st_line = nil
for lnum, item in pairs(st.line_map) do
  if item.kind == "toggle_stages" and item.task and item.task.task == "api_refactor" then
    toggle_st_line = lnum
    break
  end
end
assert(toggle_st_line ~= nil, "stages/ header must be foldable (kind=toggle_stages)")
assert(st.expanded_stages["api_refactor"] ~= true, "stages/ must start collapsed until Space/Enter")
vim.api.nvim_set_current_win(st.win)
vim.api.nvim_win_set_cursor(st.win, {{ toggle_st_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
local has_stage_after_expand = false
for _, item in pairs(st.line_map) do
  if item.kind == "file" and item.label == "01_plan.md" then has_stage_after_expand = true end
end
assert(has_stage_after_expand, "expanding stages/ must reveal 01_plan.md")
vim.api.nvim_win_set_cursor(st.win, {{ toggle_st_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
local has_stage_after_fold = false
for _, item in pairs(st.line_map) do
  if item.kind == "file" and item.label == "01_plan.md" then has_stage_after_fold = true end
end
assert(not has_stage_after_fold, "folding stages/ must hide 01_plan.md")
vim.api.nvim_win_set_cursor(st.win, {{ toggle_st_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)

-- Clicking/opening stage file node under SPACES / TASKS opens stages/01_plan.md
local stage_line = nil
for lnum, item in pairs(st.line_map) do
  if item.kind == "file" and item.label == "01_plan.md" then
    stage_line = lnum
    break
  end
end
assert(stage_line ~= nil, "01_plan.md should appear under expanded SPACES / TASKS tree")
vim.api.nvim_set_current_win(st.win)
vim.api.nvim_win_set_cursor(st.win, {{ stage_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
assert(vim.api.nvim_buf_get_name(0):match("/%.orbit/tasks/api_refactor/stages/01_plan%.md$"), "activating stage node should open stage plan")

-- Archived README-only task opens its README.md cleanly and is added to tabline only on explicit open
st.closed_expanded = true
sidebar.render()
local arc_line = nil
for lnum, item in pairs(st.line_map) do
  if item.kind == "task" and item.task.task == "legacy_done" then
    arc_line = lnum
    break
  end
end
assert(arc_line ~= nil, "legacy_done should appear when CLOSED is expanded")
vim.api.nvim_set_current_win(st.win)
vim.api.nvim_win_set_cursor(st.win, {{ arc_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
assert(vim.api.nvim_buf_get_name(0):match("/%.orbit/tasks/legacy_done/README%.md$"), "archived task should open README.md")

-- Diff-mode windows enforce uniform wrap=false (1:1 scrollbind sync), diff folding, no conceal drift, scrollopt hor, and readable dark tints
assert(vim.opt.fillchars:get().diff ~= nil and vim.opt.fillchars:get().diff ~= "-", "fillchars.diff must override default '-' filler")
assert(vim.o.scrollopt:find("hor", 1, true) ~= nil, "scrollopt must include hor for synced horizontal diff scrolling")
local da_hl = vim.api.nvim_get_hl(0, {{ name = "DiffAdd", link = false }})
assert(da_hl.bg == 0x1c3829 and da_hl.fg == nil, "DiffAdd must use readable #1c3829 without fg override")
local ddel_hl = vim.api.nvim_get_hl(0, {{ name = "DiffviewDiffAddAsDelete", link = false }})
assert(ddel_hl.bg == 0x3e1f26 and ddel_hl.ctermbg == 52, "DiffviewDiffAddAsDelete must define both truecolor bg and 256-color ctermbg")
local ddim_hl = vim.api.nvim_get_hl(0, {{ name = "DiffviewDiffDeleteDim", link = false }})
assert(ddim_hl.fg == 0x3b4261, "DiffviewDiffDeleteDim must be dimmed")

local dw = vim.api.nvim_get_current_win()
vim.wo[dw].diff = true
_G.OrbitApplyDiffWindowOpts(dw)
assert(vim.wo[dw].wrap == true and vim.wo[dw].linebreak == true and vim.wo[dw].smoothscroll == false and vim.wo[dw].foldenable == true and vim.wo[dw].foldmethod == "diff" and vim.wo[dw].conceallevel == 0, "diff window must enable synced dynamic wrap with smoothscroll=false (prevents skipcol drift) and fold unchanged hunks by default")
assert(vim.wo[dw].number == true and vim.wo[dw].statuscolumn == "" and vim.wo[dw].signcolumn == "no", "diff window must align line numbers cleanly")
vim.t.orbit_diff_fold = false
_G.OrbitApplyDiffWindowOpts(dw)
assert(vim.wo[dw].foldenable == false, "disabling orbit_diff_fold must expand full file")
vim.t.orbit_diff_fold = nil
vim.t.orbit_diff_wrap = false
vim.cmd("edit " .. vim.fn.fnameescape(root .. "/app.py"))
_G.OrbitApplyDiffWindowOpts(dw)
assert(vim.wo[dw].wrap == false and vim.wo[dw].number == true and vim.wo[dw].foldenable == true, "toggling orbit_diff_wrap=false must disable wrap while folding unchanged hunks")
vim.t.orbit_diff_wrap = nil
vim.wo[dw].diff = false

vim.fn.writefile({{ "OK" }}, {str(out_json)!r})
"""
        proc = self._run_nvim_lua(lua)
        self.assertEqual(proc.returncode, 0, f"stdout={proc.stdout}\nstderr={proc.stderr}")
        self.assertEqual(out_json.read_text().strip(), "OK")

    def test_config_files_right_pane_extra_docs_space_fold_and_empty_repo(self):
        # Add an extra Markdown doc, a custom durable deliverable subfolder (article/), and a nested code directory
        (self.repo / ".orbit/tasks/api_refactor/analysis.md").write_text("# Analysis\n", encoding="utf-8")
        article_dir = self.repo / ".orbit/tasks/api_refactor/article/figures"
        article_dir.mkdir(parents=True, exist_ok=True)
        (self.repo / ".orbit/tasks/api_refactor/article/vibevoice-tts.md").write_text("# Blog Draft\n", encoding="utf-8")
        (article_dir / "01-runtime.svg").write_text("<svg/>\n", encoding="utf-8")
        (self.repo / "src").mkdir()
        (self.repo / "src/util.py").write_text("x = 1\n", encoding="utf-8")
        cfg_file = self.base / "custom-config.toml"
        cfg_file.write_text(
            '[launch]\nreadonly = false\n\n[ui]\nicons = "nerd"\nrail_width = 34\n\n[diff]\nfold_unchanged = false\ncontext_lines = 6\nhistory_panel = "bottom"\n',
            encoding="utf-8",
        )
        empty_repo = self.base / "no-orbit-repo"
        empty_repo.mkdir()
        out_json = self.base / "result_v2.json"
        lua = f"""
local bcfg = require("orbit.config")
local sidebar = require("orbit.sidebar")
local watch = require("orbit.watch")

-- 1. Config parsing + icon presets
local cfg = bcfg.load()
assert(bcfg.has_config() == true, "custom config.toml should be loaded")
assert(cfg.ui.icons == "nerd", "expected icons=nerd, got " .. tostring(cfg.ui.icons))
assert(cfg.ui.rail_width == 34, "expected rail_width=34")
assert(cfg.diff.fold_unchanged == false, "expected fold_unchanged=false from config.toml")
assert(cfg.diff.context_lines == 6, "expected context_lines=6")
assert(cfg.diff.history_panel == "bottom", "expected history_panel=bottom")
assert(bcfg.icons().board ~= nil and bcfg.icons().files ~= nil and bcfg.icons().changes ~= nil)

-- 2. Open sidebar: task stays collapsed on startup and cursor move (j); <CR>/<Space> expands & reveals analysis.md
local root = {str(self.repo)!r}
sidebar.open(root, "api_refactor")
local st = sidebar.get_state()
vim.wait(3000, function() return st.data ~= nil and st.initial_loaded end, 25)
assert(st.data ~= nil, "sidebar should load")

local space_task_line = nil
for lnum, item in pairs(st.line_map) do
  if item.kind == "space_task" and item.task and item.task.task == "api_refactor" then
    space_task_line = lnum
  end
end
assert(space_task_line ~= nil, "api_refactor space_task row must exist")
assert(st.expanded_tasks["api_refactor"] ~= true, "task must start collapsed until explicitly expanded")

-- Moving cursor onto wt_alpha with j must NOT auto-expand wt_alpha
vim.api.nvim_set_current_win(st.win)
vim.api.nvim_win_set_cursor(st.win, {{ space_task_line, 0 }})
vim.api.nvim_feedkeys("j", "x", false)
assert(st.expanded_tasks["wt_alpha"] ~= true, "moving cursor onto task must NOT auto-unfold it")
vim.api.nvim_feedkeys("k", "x", false)

-- 3. <CR> and <Space> fold/unfold space_task without leaving the left rail; expanding reveals analysis.md
vim.api.nvim_win_set_cursor(st.win, {{ space_task_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
assert(vim.api.nvim_get_current_win() == st.win, "<CR> on space_task must keep focus in left rail")
assert(st.expanded_tasks["api_refactor"] == true, "<CR> on collapsed space_task must expand it")
local has_analysis = false
local article_dir_line = nil
local has_runs_custom = false
for lnum, item in pairs(st.line_map) do
  if item.kind == "file" and item.label == "analysis.md" then
    has_analysis = true
  end
  if item.kind == "toggle_task_dir" and item.dir_key == "api_refactor/article" then
    article_dir_line = lnum
  end
  if item.kind == "toggle_task_dir" and item.dir_key == "api_refactor/runs" then
    has_runs_custom = true
  end
end
assert(has_analysis, "extra task doc analysis.md must appear dynamically after expanding task")
assert(article_dir_line ~= nil, "custom durable subfolder article/ must appear under expanded task")
assert(not has_runs_custom, "runs/ must never appear as a custom deliverable dir")

-- Expanding article/ with <CR> reveals vibevoice-tts.md and nested figures/, and opens vibevoice-tts.md in right pane
vim.api.nvim_win_set_cursor(st.win, {{ article_dir_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
local blog_line, fig_dir_line = nil, nil
for lnum, item in pairs(st.line_map) do
  if item.kind == "file" and item.label == "vibevoice-tts.md" then blog_line = lnum end
  if item.kind == "toggle_task_dir" and item.dir_key == "api_refactor/article/figures" then fig_dir_line = lnum end
end
assert(blog_line ~= nil, "expanding article/ must reveal vibevoice-tts.md")
assert(fig_dir_line ~= nil, "expanding article/ must reveal nested figures/ folder")
vim.api.nvim_win_set_cursor(st.win, {{ blog_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
assert(vim.api.nvim_buf_get_name(0):match("/%.orbit/tasks/api_refactor/article/vibevoice%-tts%.md$"), "activating article/vibevoice-tts.md must open it in right pane")
vim.api.nvim_set_current_win(st.win)
vim.api.nvim_win_set_cursor(st.win, {{ space_task_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<Space>", true, false, true), "x", false)
assert(st.expanded_tasks["api_refactor"] == false, "<Space> on expanded space_task must collapse it")

-- 4. [Files] switches left rail to Project File Tree, folds/unfolds dirs, and opens code in RIGHT pane
sidebar.switch_mode("files")
assert(st.rail_mode == "files", "switch_mode('files') must switch left rail to Project File Tree")
local src_dir_line, app_file_line = nil, nil
for lnum, item in pairs(st.line_map) do
  if item.kind == "fs_dir" and item.rel == "src" then src_dir_line = lnum end
  if item.kind == "fs_file" and item.rel == "app.py" then app_file_line = lnum end
end
assert(src_dir_line ~= nil, "Project File Tree must list src/ directory")
assert(app_file_line ~= nil, "Project File Tree must list app.py")

vim.api.nvim_set_current_win(st.win)
vim.api.nvim_win_set_cursor(st.win, {{ src_dir_line, 0 }})
vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<CR>", true, false, true), "x", false)
assert(st.file_tree_expanded["src"] == true, "<CR> on fs_dir must expand directory")
local has_util = false
for _, item in pairs(st.line_map) do
  if item.kind == "fs_file" and item.rel == "src/util.py" then has_util = true end
end
assert(has_util, "expanding src/ must show src/util.py")

sidebar.open_file_in_right_pane(root .. "/app.py", true)
assert(vim.api.nvim_get_current_win() ~= st.win, "opening code file must focus right pane")
assert(vim.api.nvim_buf_get_name(0):match("/app%.py$"), "right pane should show app.py")
assert(vim.bo[vim.api.nvim_win_get_buf(st.win)].filetype == "orbit_sidebar", "left rail buffer must remain orbit_sidebar")
sidebar.switch_mode("board")
assert(st.rail_mode == "board", "switch_mode('board') must restore Task Board rail")

-- 5. watch.compute_signature detects newly added stage files
local sig_before = watch.compute_signature(root)
vim.fn.writefile({{ "# Stage 02" }}, root .. "/.orbit/tasks/api_refactor/stages/02_new.md")
local sig_after = watch.compute_signature(root)
assert(sig_before ~= sig_after, "watch signature must change when a new stage file is created")

-- 6. Graceful empty state when .orbit/ does not exist
sidebar.open({str(empty_repo)!r})
assert(st.data and st.data.missing_store == true, "missing .orbit/ should render clean empty state")

vim.fn.writefile({{ "OK" }}, {str(out_json)!r})
"""
        proc = self._run_nvim_lua(lua, extra_env={"ORBIT_CONFIG_FILE": str(cfg_file)})
        self.assertEqual(proc.returncode, 0, f"stdout={proc.stdout}\nstderr={proc.stderr}")
        self.assertEqual(out_json.read_text().strip(), "OK")

    def test_stage_prefix_matching_in_coord_and_sidebar(self):
        stage_file = self.repo / ".orbit/tasks/api_refactor/stages/05_review_kimi_attnres.md"
        stage_file.write_text("# Stage 5\n", encoding="utf-8")
        out_file = self.base / "stage_match.txt"
        lua = f"""
local coord = require("orbit.coord")
local sidebar = require("orbit.sidebar")
local root = {str(self.repo)!r}

assert(coord.stage_matches("05_review_kimi_attnres", "05_review_kimi_attnres.md") == true)
assert(coord.stage_matches("stage_5_review_kimi_attnres", "05_review_kimi_attnres.md") == true)
assert(coord.stage_matches("stages/05_review_kimi_attnres.md", "05_review_kimi_attnres.md") == true)
assert(coord.stage_matches("stage_5", "05_review_kimi_attnres.md") == true)
assert(coord.stage_matches("stage_5_other_slug", "05_review_kimi_attnres.md") == false)
assert(coord.stage_matches("stage_4_review_kimi_attnres", "05_review_kimi_attnres.md") == false)
assert(coord.stage_matches("single_stage", "05_review_kimi_attnres.md") == false)

local fname, fullp = coord.resolve_stage_file(root, "api_refactor", "stage_5_review_kimi_attnres")
assert(fname == "05_review_kimi_attnres.md", "expected resolved fname, got " .. tostring(fname))
assert(fullp and fullp:match("/stages/05_review_kimi_attnres%.md$"))

local bad_fname = coord.resolve_stage_file(root, "api_refactor", "stage_5_other_slug")
assert(bad_fname == nil, "mismatched slug must not resolve")

local prompt = coord.build_pickup_prompt({{
  task = "api_refactor",
  stage = "stage_5_review_kimi_attnres",
  board_revision = "abcdef1234567890",
  next = "executor — run stage 5",
}}, root)
assert(prompt:find("stages/05_review_kimi_attnres.md", 1, true) ~= nil, "pickup prompt must include resolved stage path: " .. prompt)

local render = sidebar.build_render({{
  root = root,
  attention = {{ {{ task = "api_refactor", state = "ready", stage = "stage_5_review_kimi_attnres", workspace = "(current workspace)" }} }},
  active = {{}},
  closed = {{}},
  claims = {{}},
}}, {{
  root = root,
  selected_task = "api_refactor",
  spaces_expanded = true,
  expanded_tasks = {{ api_refactor = true }},
  expanded_stages = {{ api_refactor = true }},
}}, 44)

local stage_hl_found = false
for _, h in ipairs(render.highlights) do
  local line = render.lines[h.line + 1] or ""
  if line:find("05_review_kimi_attnres", 1, true) and h.hl == "OrbitStageValue" then
    stage_hl_found = true
  end
end
assert(stage_hl_found, "05_review_kimi_attnres must be highlighted with OrbitStageValue when Stage is stage_5_review_kimi_attnres")

vim.fn.writefile({{ "OK" }}, {str(out_file)!r})
"""
        proc = self._run_nvim_lua(lua)
        self.assertEqual(proc.returncode, 0, f"stdout={proc.stdout}\nstderr={proc.stderr}")
        self.assertEqual(out_file.read_text().strip(), "OK")

    def test_global_antistuck_quit_and_edit_q_recovery(self):
        out_file = self.base / "antistuck.txt"
        lua = f"""
local blue = require("orbit")
local sidebar = require("orbit.sidebar")
local root = {str(self.repo)!r}

-- Global q, Q, <C-q> must be registered even before any file is opened ([No Name] buffer)
local q_map = vim.fn.maparg("q", "n", false, true)
local Q_map = vim.fn.maparg("Q", "n", false, true)
local cq_map = vim.fn.maparg("<C-q>", "n", false, true)
local cq_imap = vim.fn.maparg("<C-q>", "i", false, true)
assert(q_map and q_map.callback ~= nil, "global Normal q fallback must be bound")
assert(Q_map and Q_map.callback ~= nil, "global Normal Q force-quit must be bound")
assert(cq_map and cq_map.callback ~= nil, "global Normal <C-q> must be bound")
assert(cq_imap and cq_imap.callback ~= nil, "global Insert <C-q> must be bound")

-- Entering [EDIT] mode on an editable file and pressing q must safely return to [VIEW] mode instead of recording a macro
sidebar.open(root)
sidebar.open_file_in_right_pane(root .. "/app.py", true)
local buf = vim.api.nvim_get_current_buf()
assert(blue.set_edit_mode(buf, true) == true, "app.py should enter [EDIT] mode")
assert(vim.b[buf].orbit_edit_mode == true)
vim.api.nvim_feedkeys("q", "x", false)
assert(vim.b[buf].orbit_edit_mode == false, "pressing q in Normal [EDIT] mode must return to [VIEW] mode")
assert(vim.fn.reg_recording() == "", "pressing q must never start Vim macro recording")

vim.fn.writefile({{ "OK" }}, {str(out_file)!r})
"""
        proc = self._run_nvim_lua(lua)
        self.assertEqual(proc.returncode, 0, f"stdout={proc.stdout}\nstderr={proc.stderr}")
        self.assertEqual(out_file.read_text().strip(), "OK")


if __name__ == "__main__":
    unittest.main()
