-- Main entry module for Orbit's isolated Neovim cockpit (orbit-ui).

local bcfg = require("orbit.config")
local coord = require("orbit.coord")
local chrome = require("orbit.chrome")
local sidebar = require("orbit.sidebar")

local M = {}

local config = {
  repo_dir = nil,
  nvim_dir = nil,
  root = nil,
}

local VIEW_GUARD_KEYS = {
  "i", "I", "a", "A", "o", "O",
  "c", "C", "s", "S", "d", "D",
  "x", "X", "r", "R", "p", "P", "u",
}

local function active_workspace_dir()
  local root = config.root or coord.resolve_root()
  local t = sidebar.get_selected_task()
  local ws = coord.resolve_workspace(root, t and t.workspace or "")
  return ws.path
end

function M.statusline()
  return chrome.statusline()
end

local function is_viewer_eligible(buf)
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return false
  end
  if vim.bo[buf].buftype ~= "" then
    return false
  end
  local ft = vim.bo[buf].filetype
  if ft == "orbit_sidebar" or ft == "orbit_composer" then
    return false
  end
  return true
end

local PROSE_FTS = { markdown = true, text = true, log = true, diff = true }

local function sync_window_margins(buf, edit_enabled)
  local ft = vim.bo[buf].filetype
  if not PROSE_FTS[ft] then
    return
  end
  for _, w in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_is_valid(w) and vim.api.nvim_win_get_buf(w) == buf then
      local cfg = vim.api.nvim_win_get_config(w)
      if cfg.relative == "" then
        vim.wo[w].number = edit_enabled
        vim.wo[w].relativenumber = false
        vim.wo[w].signcolumn = edit_enabled and "yes" or "no"
        vim.wo[w].statuscolumn = edit_enabled and "" or "  "
      end
    end
  end
end

function M.set_edit_mode(buf, enabled)
  buf = buf or vim.api.nvim_get_current_buf()
  if not is_viewer_eligible(buf) then
    return false
  end

  local is_locked = (vim.b[buf].orbit_protected == true) or coord.is_readonly()
  if enabled and is_locked then
    vim.notify("orbit: read-only file (use h/D/S to update via coord.py)", vim.log.levels.WARN)
    return false
  end

  local map_opts = { buffer = buf, silent = true, nowait = true }
  local km = bcfg.get().keymaps or {}
  local quit_key = km.quit or "q"
  local edit_key = km.edit or "e"

  if enabled then
    vim.b[buf].orbit_edit_mode = true
    for _, key in ipairs({ quit_key, "q", "<Esc>", edit_key, "e", "<Space>", "<PageDown>", "<PageUp>", "1", "2", "3" }) do
      pcall(vim.keymap.del, "n", key, { buffer = buf })
    end
    for _, key in ipairs(VIEW_GUARD_KEYS) do
      pcall(vim.keymap.del, "n", key, { buffer = buf })
    end

    vim.keymap.set({ "n", "i" }, "<C-s>", function()
      vim.cmd("stopinsert")
      local ok_w, err_w = pcall(vim.cmd, "silent write")
      if not ok_w then
        vim.notify("orbit: write failed: " .. tostring(err_w), vim.log.levels.ERROR)
        return
      end
      M.set_edit_mode(buf, false)
      vim.notify("orbit: saved — back in [VIEW] mode (" .. quit_key .. " to quit)", vim.log.levels.INFO)
    end, map_opts)

    vim.keymap.set("n", "<Esc><Esc>", function()
      M.set_edit_mode(buf, false)
      vim.notify("orbit: [VIEW] mode (" .. quit_key .. " to quit)", vim.log.levels.INFO)
    end, map_opts)

    sync_window_margins(buf, true)
    pcall(vim.cmd, "redrawstatus")
    return true
  end

  -- Enter [VIEW] mode
  vim.b[buf].orbit_edit_mode = false
  pcall(vim.keymap.del, "n", "<C-s>", { buffer = buf })
  pcall(vim.keymap.del, "i", "<C-s>", { buffer = buf })
  pcall(vim.keymap.del, "n", "<Esc><Esc>", { buffer = buf })

  vim.keymap.set("n", quit_key, sidebar.quit_all, map_opts)
  vim.keymap.set("n", "<Esc>", sidebar.focus, map_opts)
  vim.keymap.set("n", "1", function() sidebar.switch_mode("board") end, map_opts)
  vim.keymap.set("n", "2", function() sidebar.switch_mode("files") end, map_opts)
  vim.keymap.set("n", "3", function() sidebar.switch_mode("diff") end, map_opts)
  vim.keymap.set("n", "<Space>", "<C-f>", { buffer = buf, silent = true })
  vim.keymap.set("n", "<PageDown>", "<C-f>", { buffer = buf, silent = true })
  vim.keymap.set("n", "<PageUp>", "<C-b>", { buffer = buf, silent = true })

  if not is_locked then
    vim.keymap.set("n", edit_key, function()
      if M.set_edit_mode(buf, true) then
        vim.notify("orbit: [EDIT] mode — <C-s> save&view · <Space>e or <Esc><Esc> view", vim.log.levels.INFO)
      end
    end, map_opts)
    for _, key in ipairs(VIEW_GUARD_KEYS) do
      if key ~= edit_key and key ~= quit_key then
        vim.keymap.set("n", key, function()
          vim.notify("orbit: [VIEW] mode — press '" .. edit_key .. "' to edit", vim.log.levels.INFO)
        end, map_opts)
      end
    end
  end

  sync_window_margins(buf, false)
  pcall(vim.cmd, "redrawstatus")
  return true
end

function M.attach_viewer_mode(buf)
  buf = buf or vim.api.nvim_get_current_buf()
  if not is_viewer_eligible(buf) then
    return
  end
  if vim.b[buf].orbit_edit_mode == true then
    return
  end
  M.set_edit_mode(buf, false)
end

function M.quote_visual_to_handoff()
  local start_line = vim.fn.line("'<")
  local end_line = vim.fn.line("'>")
  if start_line > end_line then
    start_line, end_line = end_line, start_line
  end
  local bufname = vim.api.nvim_buf_get_name(0)
  if not bufname or bufname == "" then
    vim.notify("orbit: current buffer has no file path", vim.log.levels.WARN)
    return
  end
  local ws_dir = active_workspace_dir()
  local norm_file = vim.fs.normalize(vim.fn.fnamemodify(bufname, ":p"))
  local rel = norm_file
  if norm_file:sub(1, #ws_dir + 1) == ws_dir .. "/" then
    rel = norm_file:sub(#ws_dir + 2)
  end
  local range = start_line == end_line and ("L" .. start_line) or ("L" .. start_line .. "-L" .. end_line)
  sidebar.open_handoff_for_task(nil, string.format("%s:%s — ", rel, range))
end

local function focus_right_before_pick()
  if type(sidebar.close_float_rail_if_open) == "function" then
    sidebar.close_float_rail_if_open()
  end
  if type(sidebar.ensure_right_win) == "function" then
    local rwin = sidebar.ensure_right_win()
    if rwin and vim.api.nvim_win_is_valid(rwin) then
      vim.api.nvim_set_current_win(rwin)
    end
  end
end

function M.pick_files()
  local cwd = active_workspace_dir()
  focus_right_before_pick()
  local ok_mini, mini_pick = pcall(require, "mini.pick")
  if ok_mini then
    mini_pick.builtin.files(nil, {
      source = {
        cwd = cwd,
        choose = function(item)
          if type(item) == "string" and item ~= "" then
            local full = item:sub(1, 1) == "/" and item or (cwd .. "/" .. item)
            vim.schedule(function()
              sidebar.open_file_in_right_pane(full, true)
            end)
            return
          end
          return mini_pick.default_choose(item)
        end,
      },
    })
    return
  end
  local ok_fzf, fzf = pcall(require, "fzf-lua")
  if ok_fzf then
    fzf.files({ cwd = cwd })
    return
  end
  local res = vim.system({ "git", "-C", cwd, "ls-files" }, { text = true }):wait()
  if res.code ~= 0 then
    vim.notify("orbit: git ls-files failed in " .. cwd, vim.log.levels.WARN)
    return
  end
  local files = vim.split(vim.trim(res.stdout or ""), "\n", { plain = true, trimempty = true })
  vim.ui.select(files, { prompt = "Files (" .. vim.fn.fnamemodify(cwd, ":t") .. "):" }, function(choice)
    if choice then
      sidebar.open_file_in_right_pane(cwd .. "/" .. choice, true)
    end
  end)
end

function M.grep_files()
  local cwd = active_workspace_dir()
  focus_right_before_pick()
  local ok_mini, mini_pick = pcall(require, "mini.pick")
  if ok_mini then
    mini_pick.builtin.grep_live(nil, { source = { cwd = cwd } })
    return
  end
  local ok_fzf, fzf = pcall(require, "fzf-lua")
  if ok_fzf then
    fzf.live_grep({ cwd = cwd })
    return
  end
  vim.ui.input({ prompt = "git grep: " }, function(query)
    if not query or vim.trim(query) == "" then
      return
    end
    local res = vim.system({ "git", "-C", cwd, "grep", "-n", "--no-color", query }, { text = true }):wait()
    local lines = vim.split(vim.trim(res.stdout or ""), "\n", { plain = true, trimempty = true })
    if #lines == 0 then
      vim.notify("orbit: no matches for '" .. query .. "'", vim.log.levels.INFO)
      return
    end
    local qf = {}
    for _, line in ipairs(lines) do
      local f, lnum, text = line:match("^([^:]+):(%d+):(.*)$")
      if f and lnum then
        table.insert(qf, { filename = cwd .. "/" .. f, lnum = tonumber(lnum), text = text })
      end
    end
    vim.fn.setqflist(qf, "r")
    vim.cmd("copen")
  end)
end

function M.setup(opts)
  opts = opts or {}
  config.repo_dir = opts.repo_dir or vim.env.ORBIT_REPO_DIR
  config.nvim_dir = opts.nvim_dir
  coord.configure({ repo_dir = config.repo_dir })
  chrome.setup()

  vim.api.nvim_create_user_command("OrbitOpen", function(cmd_opts)
    local root = coord.resolve_root(cmd_opts.args ~= "" and cmd_opts.args or nil)
    config.root = root
    sidebar.open(root, vim.env.ORBIT_INITIAL_TASK)
  end, { nargs = "?", complete = "dir" })

  vim.api.nvim_create_user_command("OrbitClose", function()
    sidebar.close()
  end, {})

  vim.api.nvim_create_user_command("OrbitRefresh", function()
    sidebar.refresh()
  end, {})

  vim.api.nvim_create_user_command("OrbitSync", function()
    local ok_lazy = pcall(require, "lazy")
    if ok_lazy then
      vim.cmd("Lazy! restore")
    else
      vim.notify("orbit: plugin layer not installed; pure-Lua core mode active", vim.log.levels.INFO)
    end
  end, {})

  vim.keymap.set("v", "<leader>h", function()
    vim.cmd("normal! \27")
    M.quote_visual_to_handoff()
  end, { silent = true, desc = "Orbit: Quote lines to Handoff" })

  local palette_key = (bcfg.get().keymaps and bcfg.get().keymaps.palette) or "<C-p>"
  vim.keymap.set("n", palette_key, chrome.open_palette, { silent = true, desc = "Orbit: Search or run palette" })
  vim.keymap.set("n", "<leader>p", chrome.open_palette, { silent = true, desc = "Orbit: Search or run palette" })
  vim.keymap.set("n", "<leader>ff", function() sidebar.switch_mode("files", true) end, { silent = true, desc = "Orbit: Find files" })
  vim.keymap.set("n", "<leader>fg", M.grep_files, { silent = true, desc = "Orbit: git grep" })
  vim.keymap.set("n", "<leader>b", sidebar.toggle_rail, { silent = true, desc = "Orbit: Toggle left rail" })
  vim.keymap.set("n", "<leader>1", function() sidebar.switch_mode("board") end, { silent = true, desc = "Orbit: Board mode" })
  vim.keymap.set("n", "<leader>2", function() sidebar.switch_mode("files") end, { silent = true, desc = "Orbit: Files mode" })
  vim.keymap.set("n", "<leader>3", function() sidebar.switch_mode("diff") end, { silent = true, desc = "Orbit: Diff mode" })
  vim.keymap.set("n", "<leader>d", sidebar.toggle_changes_mode, { silent = true, desc = "Orbit: Toggle Diff mode" })
  vim.keymap.set("n", "<leader>e", function()
    local buf = vim.api.nvim_get_current_buf()
    local st = sidebar.get_state()
    if vim.api.nvim_get_current_win() ~= st.win and is_viewer_eligible(buf) and not vim.b[buf].orbit_protected and not coord.is_readonly() then
      local next_edit = not (vim.b[buf].orbit_edit_mode == true)
      if M.set_edit_mode(buf, next_edit) then
        vim.notify(next_edit and "orbit: [EDIT] mode — <C-s> save&view · <Space>e view" or "orbit: [VIEW] mode (q to quit)", vim.log.levels.INFO)
      end
    else
      sidebar.switch_mode("files")
    end
  end, { silent = true, desc = "Orbit: Toggle Edit/View or Files mode" })
  vim.keymap.set("n", "<Tab>", sidebar.toggle_focus, { silent = true, desc = "Orbit: Toggle sidebar/right pane" })
  vim.keymap.set("n", "<S-Tab>", function() chrome.cycle_tab(1) end, { silent = true, desc = "Orbit: Next open task tab" })
  -- Global anti-stuck exit fallbacks:
  -- 1) `q` never falls through to Vim macro recording on unmapped/unnamed/auxiliary buffers
  -- 2) `Q` and `<C-q>` always exit orbit-ui immediately from any pane or mode
  local quit_key = (bcfg.get().keymaps and bcfg.get().keymaps.quit) or "q"
  local function smart_global_quit()
    local buf = vim.api.nvim_get_current_buf()
    if vim.b[buf].orbit_edit_mode == true then
      M.set_edit_mode(buf, false)
      vim.notify("orbit: back in [VIEW] mode — press '" .. quit_key .. "' again to quit", vim.log.levels.INFO)
      return
    end
    local ok_dv, dv_lib = pcall(require, "diffview.lib")
    if ok_dv and type(dv_lib.get_current_view) == "function" and dv_lib.get_current_view() ~= nil then
      sidebar.close_diff_and_return_board()
      return
    end
    local win = vim.api.nvim_get_current_win()
    if vim.api.nvim_win_get_config(win).relative ~= "" then
      pcall(vim.api.nvim_win_close, win, true)
      return
    end
    local bt = vim.bo[buf].buftype
    if bt == "quickfix" or bt == "help" then
      pcall(vim.api.nvim_win_close, win, false)
      return
    end
    sidebar.quit_all()
  end
  vim.keymap.set("n", quit_key, smart_global_quit, { silent = true, nowait = true, desc = "Orbit: Smart quit (never macro-record)" })
  if quit_key ~= "q" then
    vim.keymap.set("n", "q", smart_global_quit, { silent = true, nowait = true, desc = "Orbit: Smart quit (never macro-record)" })
  end
  vim.keymap.set({ "n", "v", "x" }, "Q", sidebar.quit_all, { silent = true, nowait = true, desc = "Orbit: Force quit cockpit" })
  vim.keymap.set({ "n", "v", "x" }, "<C-q>", sidebar.quit_all, { silent = true, desc = "Orbit: Quit cockpit" })
  vim.keymap.set("i", "<C-q>", function()
    vim.cmd("stopinsert")
    sidebar.quit_all()
  end, { silent = true, desc = "Orbit: Quit cockpit from insert mode" })
  vim.keymap.set("n", "<leader>w", function()
    local next_wrap = not vim.wo.wrap
    if vim.wo.diff then
      vim.t.orbit_diff_wrap = next_wrap
      for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
        if vim.api.nvim_win_is_valid(w) and vim.wo[w].diff then
          vim.wo[w].wrap = next_wrap
          vim.wo[w].linebreak = next_wrap
          vim.wo[w].breakindent = next_wrap
          vim.wo[w].smoothscroll = false
        end
      end
      pcall(vim.cmd, "syncbind")
    else
      vim.wo.wrap = next_wrap
      if next_wrap then
        vim.wo.linebreak = true
        vim.wo.breakindent = true
      end
    end
    local notify = _G.OrbitNotify or vim.notify
    notify("orbit: " .. (next_wrap and "[WRAP ON]" or "[WRAP OFF]"), vim.log.levels.INFO)
  end, { silent = true, desc = "Orbit: Toggle line wrap" })
  vim.keymap.set("n", "<leader>?", sidebar.open_help, { silent = true, desc = "Orbit: Open help cheatsheet" })
end

return M
