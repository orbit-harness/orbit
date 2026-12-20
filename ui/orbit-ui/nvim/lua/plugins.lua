-- Optional offline-safe pinned plugin layer for Orbit (orbit-ui Stage 2B).
-- Uses lazy.nvim with an explicit repo lockfile (nvim/lazy-lock.json) and never
-- performs network operations unless invoked via `orbit-ui --sync` (ORBIT_SYNC=1).

local M = {}

function M.setup(repo_nvim_dir)
  if vim.env.ORBIT_NO_PLUGINS == "1" then
    return
  end

  local lazypath = vim.fn.stdpath("data") .. "/lazy/lazy.nvim"
  local is_sync = (vim.env.ORBIT_SYNC == "1")

  if not vim.uv.fs_stat(lazypath) then
    if not is_sync then
      return
    end
    vim.fn.mkdir(vim.fn.fnamemodify(lazypath, ":h"), "p")
    local res = vim.system({
      "git",
      "clone",
      "--filter=blob:none",
      "--branch=stable",
      "https://github.com/folke/lazy.nvim.git",
      lazypath,
    }, { text = true }):wait()
    if res.code ~= 0 then
      error("orbit-ui --sync: failed to clone lazy.nvim: " .. vim.trim(res.stderr or ""))
    end
  end

  vim.opt.rtp:prepend(lazypath)

  local ok_lazy, lazy = pcall(require, "lazy")
  if not ok_lazy then
    return
  end

  local ok_cfg, bcfg = pcall(require, "orbit.config")
  local cfg = ok_cfg and bcfg.get() or { ui = { icons = "unicode" }, diff = { fold_unchanged = true, history_panel = "left" }, keymaps = { diff_toggle_fold = "z" } }
  local has_cc = (vim.fn.executable("gcc") == 1 or vim.fn.executable("cc") == 1)
  local use_ascii = (cfg.ui and cfg.ui.icons == "ascii") or (vim.env.ORBIT_ASCII == "1")
  local diff_fold_key = (cfg.keymaps and cfg.keymaps.diff_toggle_fold) or "z"
  local history_pos = (cfg.diff and cfg.diff.history_panel == "bottom") and "bottom" or "left"

  local specs = {
    {
      "MeanderingProgrammer/render-markdown.nvim",
      ft = { "markdown" },
      opts = {
        render_modes = { "n", "c", "t" },
        heading = { enabled = true },
        checkbox = { enabled = true },
        sign = { enabled = false },
        ignore = function(buf)
          if not buf or not vim.api.nvim_buf_is_valid(buf) then
            return false
          end
          if vim.api.nvim_buf_get_name(buf):match("^diffview://") then
            return true
          end
          for _, w in ipairs(vim.fn.win_findbuf(buf)) do
            if vim.api.nvim_win_is_valid(w) and vim.wo[w].diff then
              return true
            end
          end
          return false
        end,
        pipe_table = {
          preset = "round",
          style = "full",
          cell = "trimmed",
        },
        anti_conceal = { enabled = true },
      },
    },
    {
      "sindrets/diffview.nvim",
      cmd = { "DiffviewOpen", "DiffviewClose", "DiffviewFileHistory" },
      opts = function()
        local actions = require("diffview.actions")
        local lib = require("diffview.lib")
        local Diff1 = require("diffview.scene.layouts.diff_1").Diff1
        local Diff2Hor = require("diffview.scene.layouts.diff_2_hor").Diff2Hor
        local manual_overrides = {}
        local switching = false
        local auto_close_files = (cfg.diff == nil) or (cfg.diff.auto_close_files ~= false)
        local pending_focus_diff = false
        local pending_close_panel = false
        local last_diff_pair_key = nil
        local last_jumped_file_key = nil

        local function close_dv()
          local ok_sb, sb = pcall(require, "orbit.sidebar")
          if ok_sb and type(sb.close_diff_and_return_board) == "function" then
            sb.close_diff_and_return_board()
          end
        end

        local function quit_orbit()
          local ok_sb, sb = pcall(require, "orbit.sidebar")
          if ok_sb and type(sb.quit_all) == "function" then
            sb.quit_all()
          end
        end

        local function disable_render_markdown(bufnr)
          if not bufnr or not vim.api.nvim_buf_is_valid(bufnr) then
            return
          end
          vim.api.nvim_buf_call(bufnr, function()
            local ok_rm, rm_api = pcall(require, "render-markdown.api")
            if ok_rm and type(rm_api.buf_disable) == "function" then
              pcall(rm_api.buf_disable)
            end
          end)
        end

        local function list_code_wins()
          local code_wins = {}
          for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
            if vim.api.nvim_win_is_valid(w) and vim.api.nvim_win_get_config(w).relative == "" then
              local b = vim.api.nvim_win_get_buf(w)
              local ft = vim.bo[b].filetype
              if ft == "DiffviewFiles" or ft == "DiffviewFileHistory" then
                vim.wo[w].winfixwidth = true
              else
                table.insert(code_wins, w)
              end
            end
          end
          return code_wins
        end

        local function sync_diff_panes(force_rebind)
          local view = lib.get_current_view()
          if not view then
            return
          end
          local is_diff1 = (view.cur_layout and view.cur_layout.class == Diff1) or false
          local code_wins = list_code_wins()

          if is_diff1 then
            last_diff_pair_key = nil
            local want_wrap = vim.t.orbit_diff_wrap
            if want_wrap == nil then
              want_wrap = (cfg.diff == nil) or (cfg.diff.wrap ~= false)
            end
            for _, w in ipairs(code_wins) do
              local b = vim.api.nvim_win_get_buf(w)
              disable_render_markdown(b)
              pcall(vim.api.nvim_win_call, w, function()
                pcall(vim.cmd, "diffoff")
              end)
              vim.wo[w].scrollbind = false
              vim.wo[w].cursorbind = false
              vim.wo[w].foldenable = false
              vim.wo[w].wrap = want_wrap
              vim.wo[w].linebreak = want_wrap
              vim.wo[w].breakindent = want_wrap
              vim.wo[w].smoothscroll = false
              vim.wo[w].conceallevel = 0
            end
            return
          end

          if #code_wins >= 2 then
            local tab = vim.api.nvim_get_current_tabpage()
            local b1 = vim.api.nvim_win_get_buf(code_wins[1])
            local b2 = vim.api.nvim_win_get_buf(code_wins[2])
            local pair_key = string.format("%d:%d:%d:%d:%d", tab, code_wins[1], b1, code_wins[2], b2)
            local need_rebind = force_rebind or (pair_key ~= last_diff_pair_key) or (not vim.wo[code_wins[1]].diff) or (not vim.wo[code_wins[2]].diff)
            if need_rebind then
              last_diff_pair_key = pair_key
              pcall(vim.cmd, "diffoff!")
              for _, w in ipairs(code_wins) do
                pcall(vim.api.nvim_win_call, w, function()
                  pcall(vim.cmd, "diffthis")
                end)
              end
            end
            for _, w in ipairs(code_wins) do
              local b = vim.api.nvim_win_get_buf(w)
              disable_render_markdown(b)
              if type(_G.OrbitApplyDiffWindowOpts) == "function" then
                _G.OrbitApplyDiffWindowOpts(w, b)
              end
              vim.wo[w].scrollbind = true
              vim.wo[w].cursorbind = true
            end
            pcall(vim.cmd, "diffupdate!")
            pcall(vim.cmd, "wincmd =")
            pcall(vim.api.nvim_win_call, code_wins[#code_wins], function()
              pcall(vim.cmd, "syncbind")
            end)
          end
        end

        local function jump_first_hunk_if_top(win, force)
          if not win or not vim.api.nvim_win_is_valid(win) or not vim.wo[win].diff then
            return
          end
          local buf = vim.api.nvim_win_get_buf(win)
          local fkey = tostring(win) .. ":" .. tostring(buf)
          local cur_line = vim.api.nvim_win_get_cursor(win)[1]
          if force or cur_line <= 1 or last_jumped_file_key ~= fkey then
            last_jumped_file_key = fkey
            pcall(vim.api.nvim_win_call, win, function()
              pcall(vim.cmd, "normal! gg]czz")
              pcall(vim.cmd, "syncbind")
            end)
          end
        end

        local function focus_diff_code_pane(close_panel, force_jump)
          local view = lib.get_current_view()
          if not view then
            return false
          end
          if close_panel and auto_close_files and view.panel and type(view.panel.is_open) == "function" and view.panel:is_open() then
            pcall(function()
              view.panel:close()
            end)
          end
          local target_win = nil
          if view.cur_layout and type(view.cur_layout.get_main_win) == "function" then
            local main = view.cur_layout:get_main_win()
            if main and main.id and vim.api.nvim_win_is_valid(main.id) then
              target_win = main.id
            end
          end
          if not target_win then
            local code_wins = list_code_wins()
            if #code_wins > 0 then
              target_win = code_wins[#code_wins]
            end
          end
          if target_win and vim.api.nvim_win_is_valid(target_win) then
            vim.api.nvim_set_current_win(target_win)
            sync_diff_panes(force_jump == true)
            jump_first_hunk_if_top(target_win, force_jump == true)
            return true
          end
          return false
        end

        local function open_and_focus_files()
          pending_focus_diff = false
          pending_close_panel = false
          actions.focus_files()
          vim.schedule(sync_diff_panes)
        end

        local function convert_current_layout(view, cur_file, target_cls)
          if switching or not view or not cur_file or not cur_file.layout then
            return false
          end
          if cur_file.layout.class == target_cls then
            return false
          end
          switching = true
          local was_focused = pending_focus_diff or (view.cur_layout and view.cur_layout:is_focused())
          local ok = pcall(function()
            cur_file:convert_layout(target_cls)
            view:set_file(cur_file, false)
          end)
          switching = false
          if ok then
            vim.schedule(function()
              if was_focused then
                local close_p = pending_close_panel
                pending_focus_diff = false
                pending_close_panel = false
                focus_diff_code_pane(close_p)
              else
                sync_diff_panes()
              end
            end)
          end
          return ok
        end

        local function toggle_diff_layout()
          local view = lib.get_current_view()
          if not view then
            return
          end
          local cur_file = view.cur_entry or (type(view.cur_file) == "function" and view:cur_file())
          if not cur_file or not cur_file.layout then
            return
          end
          local target = (cur_file.layout.class == Diff1) and Diff2Hor or Diff1
          manual_overrides[cur_file.path or ""] = target
          if convert_current_layout(view, cur_file, target) then
            local notify = _G.OrbitNotify or vim.notify
            notify(
              "orbit: diff layout -> " .. (target == Diff1 and "single-pane (diff1)" or "side-by-side (diff2)"),
              vim.log.levels.INFO
            )
          end
        end

        local function toggle_diff_fold()
          local cur = vim.t.orbit_diff_fold
          if cur == nil then
            cur = (cfg.diff and cfg.diff.fold_unchanged ~= false)
          end
          local nxt = not cur
          vim.t.orbit_diff_fold = nxt
          for _, w in ipairs(list_code_wins()) do
            if vim.wo[w].diff then
              if nxt then
                vim.wo[w].foldmethod = "diff"
                vim.wo[w].foldenable = true
                vim.wo[w].foldlevel = 0
              else
                vim.wo[w].foldenable = false
              end
            end
          end
          sync_diff_panes()
          local notify = _G.OrbitNotify or vim.notify
          notify(
            "orbit: diff -> " .. (nxt and "changed hunks (z: full)" or "full file (z: hunks)"),
            vim.log.levels.INFO
          )
        end

        local function toggle_diff_wrap()
          local cur = vim.t.orbit_diff_wrap
          if cur == nil then
            cur = (cfg.diff == nil) or (cfg.diff.wrap ~= false)
          end
          local nxt = not cur
          vim.t.orbit_diff_wrap = nxt
          for _, w in ipairs(list_code_wins()) do
            vim.wo[w].wrap = nxt
            vim.wo[w].linebreak = nxt
            vim.wo[w].breakindent = nxt
            vim.wo[w].smoothscroll = false
          end
          sync_diff_panes(false)
          local notify = _G.OrbitNotify or vim.notify
          notify(
            "orbit: diff wrap -> " .. (nxt and "ON (w: unwrap)" or "OFF (w: wrap)"),
            vim.log.levels.INFO
          )
        end

        local function is_panel_group_item(view)
          if not view or not view.panel or type(view.panel.get_item_at_cursor) ~= "function" then
            return false, nil
          end
          local ok, item = pcall(function()
            return view.panel:get_item_at_cursor()
          end)
          if not ok or type(item) ~= "table" then
            return false, nil
          end
          -- DirNode (file_panel) has `collapsed`/`items`; LogEntry (file_history_panel) has `files`
          if item.collapsed ~= nil or item.files ~= nil or item.items ~= nil then
            return true, item
          end
          return false, item
        end

        local function open_and_focus_diff(should_close_panel)
          local view = lib.get_current_view()
          local fp_win = vim.api.nvim_get_current_win()
          local fp_buf = vim.api.nvim_win_get_buf(fp_win)
          local count_before = vim.api.nvim_buf_line_count(fp_buf)
          local is_group, item = is_panel_group_item(view)
          if is_group then
            actions.select_entry()
            return
          end
          if item == nil then
            -- Cursor is on a header / empty / non-file line; delegate safely
            actions.select_entry()
            return
          end
          local close_p = (should_close_panel ~= false)
          pending_focus_diff = true
          pending_close_panel = close_p
          actions.select_entry()
          local function finish_focus()
            if not pending_focus_diff then
              return
            end
            if vim.api.nvim_buf_is_valid(fp_buf) and vim.api.nvim_buf_line_count(fp_buf) ~= count_before then
              pending_focus_diff = false
              pending_close_panel = false
              return
            end
            if focus_diff_code_pane(close_p, true) then
              pending_focus_diff = false
              pending_close_panel = false
            end
          end
          vim.schedule(finish_focus)
          vim.defer_fn(finish_focus, 60)
        end

        local function switch_orbit_mode(mode)
          local ok, sb = pcall(require, "orbit.sidebar")
          if ok and type(sb.switch_mode) == "function" then
            sb.switch_mode(mode)
          end
        end

        local function space_fold_or_preview()
          local view = lib.get_current_view()
          local is_group = is_panel_group_item(view)
          if is_group then
            actions.toggle_fold()
          else
            -- Preview file in right pane while keeping focus in file panel
            actions.select_entry()
            vim.schedule(sync_diff_panes)
          end
        end

        return {
          use_icons = false,
          enhanced_diff_hl = true,
          signs = {
            fold_closed = use_ascii and "> " or "▶ ",
            fold_open = use_ascii and "v " or "▼ ",
            done = use_ascii and "v" or "✓",
          },
          file_panel = {
            win_config = {
              position = "left",
              width = 35,
            },
          },
          file_history_panel = {
            win_config = history_pos == "bottom" and {
              position = "bottom",
              height = 16,
            } or {
              position = "left",
              width = 38,
            },
          },
          view = {
            default = {
              layout = "diff2_horizontal",
              winbar_info = true,
            },
            file_history = {
              layout = "diff2_horizontal",
              winbar_info = true,
            },
          },
          keymaps = {
            view = {
              { "n", "1", function() switch_orbit_mode("board") end, { desc = "Switch to Board mode" } },
              { "n", "2", function() switch_orbit_mode("files") end, { desc = "Switch to Files mode" } },
              { "n", "3", function() switch_orbit_mode("diff") end, { desc = "Refresh Diff mode" } },
              { "n", "<tab>", open_and_focus_files, { desc = "Open and focus Diffview file panel" } },
              { "n", "<esc>", open_and_focus_files, { desc = "Open and focus Diffview file panel" } },
              { "n", "v", toggle_diff_layout, { desc = "Toggle single-pane / side-by-side diff" } },
              { "n", "w", toggle_diff_wrap, { desc = "Toggle synced line wrap in diff panes" } },
              { "n", diff_fold_key, toggle_diff_fold, { desc = "Toggle changed-hunks / full file diff" } },
              { "n", "b", function() actions.toggle_files(); vim.schedule(sync_diff_panes) end, { desc = "Toggle Diffview file panel" } },
              { "n", "q", close_dv, { desc = "Close Diffview and return to Board" } },
              { "n", "Q", quit_orbit, { desc = "Quit orbit-ui immediately" } },
            },
            file_panel = {
              { "n", "1", function() switch_orbit_mode("board") end, { desc = "Switch to Board mode" } },
              { "n", "2", function() switch_orbit_mode("files") end, { desc = "Switch to Files mode" } },
              { "n", "3", function() switch_orbit_mode("diff") end, { desc = "Refresh Diff mode" } },
              { "n", "<cr>", function() open_and_focus_diff(true) end, { desc = "Open diff, close file panel, focus code pane (or toggle folder)" } },
              { "n", "<space>", space_fold_or_preview, { desc = "Fold/unfold folder or preview diff" } },
              { "n", "<2-LeftMouse>", function() open_and_focus_diff(true) end, { desc = "Open diff, close file panel, focus code pane" } },
              { "n", "<c-u>", function() actions.scroll_view(-0.5); vim.schedule(sync_diff_panes) end, { desc = "Scroll diff view up" } },
              { "n", "<c-d>", function() actions.scroll_view(0.5); vim.schedule(sync_diff_panes) end, { desc = "Scroll diff view down" } },
              { "n", "<left>", actions.close_fold, { desc = "Collapse folder" } },
              { "n", "<right>", actions.open_fold, { desc = "Expand folder" } },
              { "n", "o", actions.toggle_fold, { desc = "Toggle folder fold" } },
              { "n", "za", actions.toggle_fold, { desc = "Toggle folder fold" } },
              { "n", "v", toggle_diff_layout, { desc = "Toggle single-pane / side-by-side diff" } },
              { "n", "b", function() actions.toggle_files(); vim.schedule(sync_diff_panes) end, { desc = "Toggle Diffview file panel" } },
              { "n", "<tab>", function() focus_diff_code_pane(true) end, { desc = "Close file panel and focus diff code pane" } },
              { "n", "q", close_dv, { desc = "Close Diffview" } },
              { "n", "Q", quit_orbit, { desc = "Quit orbit-ui immediately" } },
              { "n", "<esc>", close_dv, { desc = "Close Diffview" } },
            },
            file_history_panel = {
              { "n", "1", function() switch_orbit_mode("board") end, { desc = "Switch to Board mode" } },
              { "n", "2", function() switch_orbit_mode("files") end, { desc = "Switch to Files mode" } },
              { "n", "3", function() switch_orbit_mode("diff") end, { desc = "Refresh Diff mode" } },
              { "n", "<cr>", function() open_and_focus_diff(true) end, { desc = "Open commit diff, close panel, focus code pane" } },
              { "n", "<space>", space_fold_or_preview, { desc = "Fold/unfold commit or preview diff" } },
              { "n", "<2-LeftMouse>", function() open_and_focus_diff(true) end, { desc = "Open commit diff, close panel, focus code pane" } },
              { "n", "<c-u>", function() actions.scroll_view(-0.5); vim.schedule(sync_diff_panes) end, { desc = "Scroll diff view up" } },
              { "n", "<c-d>", function() actions.scroll_view(0.5); vim.schedule(sync_diff_panes) end, { desc = "Scroll diff view down" } },
              { "n", "<left>", actions.close_fold, { desc = "Collapse commit" } },
              { "n", "<right>", actions.open_fold, { desc = "Expand commit" } },
              { "n", "o", actions.toggle_fold, { desc = "Toggle commit fold" } },
              { "n", "za", actions.toggle_fold, { desc = "Toggle commit fold" } },
              { "n", "v", toggle_diff_layout, { desc = "Toggle single-pane / side-by-side diff" } },
              { "n", "b", function() actions.toggle_files(); vim.schedule(sync_diff_panes) end, { desc = "Toggle Diffview history panel" } },
              { "n", "<tab>", function() focus_diff_code_pane(true) end, { desc = "Close history panel and focus diff code pane" } },
              { "n", "q", close_dv, { desc = "Close history" } },
              { "n", "Q", quit_orbit, { desc = "Quit orbit-ui immediately" } },
              { "n", "<esc>", close_dv, { desc = "Close history" } },
            },
          },
          hooks = {
            diff_buf_read = function()
              vim.schedule(function()
                if switching then
                  return
                end
                local view = lib.get_current_view()
                if not view or not view.cur_entry or not view.cur_entry.layout then
                  return
                end
                local cur_file = view.cur_entry
                if not manual_overrides[cur_file.path or ""] then
                  local st = cur_file.status
                  local want = (st == "A" or st == "?") and Diff1 or Diff2Hor
                  if cur_file.layout.class ~= want then
                    convert_current_layout(view, cur_file, want)
                    return
                  end
                end
                if pending_focus_diff then
                  local close_p = pending_close_panel
                  pending_focus_diff = false
                  pending_close_panel = false
                  focus_diff_code_pane(close_p, true)
                  return
                end
                sync_diff_panes()
                if view.cur_layout and view.cur_layout.class ~= Diff1 then
                  local main = view.cur_layout:get_main_win()
                  if main and main.id then
                    jump_first_hunk_if_top(main.id)
                  end
                end
              end)
            end,
            view_closed = function()
              manual_overrides = {}
              pending_focus_diff = false
              pending_close_panel = false
              last_diff_pair_key = nil
              last_jumped_file_key = nil
              vim.schedule(function()
                local buf = vim.api.nvim_get_current_buf()
                if buf and vim.api.nvim_buf_is_valid(buf) and vim.bo[buf].buftype == "" then
                  local ok_b, orbit = pcall(require, "orbit")
                  if ok_b and type(orbit.attach_viewer_mode) == "function" then
                    orbit.attach_viewer_mode(buf)
                  end
                end
              end)
            end,
            diff_buf_win_enter = function(bufnr, winid)
              disable_render_markdown(bufnr)
              if type(_G.OrbitApplyDiffWindowOpts) == "function" then
                _G.OrbitApplyDiffWindowOpts(winid, bufnr)
                vim.schedule(function()
                  disable_render_markdown(bufnr)
                  _G.OrbitApplyDiffWindowOpts(winid, bufnr)
                  sync_diff_panes()
                end)
              end
              if bufnr and vim.api.nvim_buf_is_valid(bufnr) then
                local map_opts = { buffer = bufnr, silent = true, nowait = true }
                local function in_diffview_tab()
                  return lib.get_current_view() ~= nil
                end
                vim.keymap.set("n", "q", function()
                  if in_diffview_tab() then
                    close_dv()
                  else
                    local ok_sb, sb = pcall(require, "orbit.sidebar")
                    if ok_sb then
                      sb.quit_all()
                    end
                  end
                end, map_opts)
                vim.keymap.set("n", "<Esc>", function()
                  if in_diffview_tab() then
                    open_and_focus_files()
                  else
                    local ok_sb, sb = pcall(require, "orbit.sidebar")
                    if ok_sb then
                      sb.focus()
                    end
                  end
                end, map_opts)
                vim.keymap.set("n", "<Tab>", function()
                  if in_diffview_tab() then
                    open_and_focus_files()
                  else
                    local ok_sb, sb = pcall(require, "orbit.sidebar")
                    if ok_sb then
                      sb.toggle_focus()
                    end
                  end
                end, map_opts)
                vim.keymap.set("n", "v", function()
                  if in_diffview_tab() then
                    toggle_diff_layout()
                  else
                    vim.cmd("normal! v")
                  end
                end, map_opts)
                vim.keymap.set("n", "w", function()
                  if in_diffview_tab() then
                    toggle_diff_wrap()
                  else
                    vim.cmd("normal! w")
                  end
                end, map_opts)
                vim.keymap.set("n", "Q", quit_orbit, map_opts)
                vim.keymap.set("n", "1", function()
                  if in_diffview_tab() or vim.b[bufnr].orbit_edit_mode ~= true then
                    switch_orbit_mode("board")
                  end
                end, map_opts)
                vim.keymap.set("n", "2", function()
                  if in_diffview_tab() or vim.b[bufnr].orbit_edit_mode ~= true then
                    switch_orbit_mode("files")
                  end
                end, map_opts)
                vim.keymap.set("n", "3", function()
                  if in_diffview_tab() or vim.b[bufnr].orbit_edit_mode ~= true then
                    switch_orbit_mode("diff")
                  end
                end, map_opts)
                vim.keymap.set("n", diff_fold_key, function()
                  if in_diffview_tab() then
                    toggle_diff_fold()
                  else
                    vim.cmd("normal! " .. diff_fold_key)
                  end
                end, map_opts)
                vim.keymap.set("n", "b", function()
                  if in_diffview_tab() then
                    actions.toggle_files()
                  else
                    vim.cmd("normal! b")
                  end
                end, map_opts)
                vim.keymap.set("n", "g", function()
                  local ok_sb, sb = pcall(require, "orbit.sidebar")
                  if ok_sb and type(sb.pick_diff_scope) == "function" then
                    sb.pick_diff_scope()
                  end
                end, map_opts)
                vim.keymap.set("n", "H", function()
                  local ok_sb, sb = pcall(require, "orbit.sidebar")
                  if ok_sb and type(sb.open_diff_for_task) == "function" then
                    sb.open_diff_for_task(nil, "history")
                  end
                end, map_opts)
                -- Synchronized half-page/full-page scrolling inside side-by-side diff panes:
                -- execute native scroll then immediately syncbind so left/right toplines never drift.
                local function synced_scroll(raw_keys)
                  return function()
                    local cnt = vim.v.count > 0 and tostring(vim.v.count) or ""
                    pcall(vim.cmd, "normal! " .. cnt .. raw_keys)
                    if in_diffview_tab() and vim.wo.diff then
                      pcall(vim.cmd, "syncbind")
                    end
                  end
                end
                vim.keymap.set("n", "<C-d>", synced_scroll("\4"), map_opts)
                vim.keymap.set("n", "<C-u>", synced_scroll("\21"), map_opts)
                vim.keymap.set("n", "<C-f>", synced_scroll("\6"), map_opts)
                vim.keymap.set("n", "<C-b>", synced_scroll("\2"), map_opts)
              end
            end,
          },
        }
      end,
    },
    {
      "echasnovski/mini.pick",
      lazy = true,
      config = function()
        require("mini.pick").setup()
      end,
    },
    {
      "nvim-treesitter/nvim-treesitter",
      branch = "main",
      event = "BufReadPost",
      config = function()
        local ok_ts, ts = pcall(require, "nvim-treesitter")
        if ok_ts and type(ts.setup) == "function" then
          pcall(ts.setup, {})
        end
      end,
    },
  }

  lazy.setup(specs, {
    lockfile = repo_nvim_dir .. "/lazy-lock.json",
    install = { missing = is_sync },
    checker = { enabled = false },
    change_detection = { enabled = false },
    rocks = { enabled = false },
    performance = {
      rtp = {
        -- CRITICAL: keep repo_nvim_dir on rtp so require("orbit") resolves after lazy.setup
        reset = false,
      },
    },
  })
end

return M
