-- Top bar (tabline), right-pane context strip (winbar), bottom statusline,
-- and unified <C-p> Command Palette for Orbit Cockpit v2 (orbit-ui).

local bcfg = require("orbit.config")
local coord = require("orbit.coord")

local M = {}

local state = {
  open_tabs = {},
  active_mode = "board", -- "board" | "files" | "changes"
  hostname = nil,
}

local MAX_TABS = 6

local function get_sidebar()
  local ok, sb = pcall(require, "orbit.sidebar")
  return ok and sb or nil
end

local function get_orbit()
  local ok, b = pcall(require, "orbit")
  return ok and b or nil
end

local function host_label()
  if not state.hostname then
    local ok, h = pcall(vim.uv.os_gethostname)
    state.hostname = (ok and h and h ~= "") and h or "local"
  end
  return state.hostname
end

local function short_path(p)
  if not p or p == "" then
    return ""
  end
  local home = vim.env.HOME or ""
  if home ~= "" and p:sub(1, #home) == home then
    return "~" .. p:sub(#home + 1)
  end
  return p
end

local function escape_stl(s)
  return tostring(s or ""):gsub("%%", "%%%%")
end

function M.get_mode()
  return state.active_mode
end

function M.set_mode(mode)
  if mode == "changes" then
    mode = "diff"
  end
  if mode == "board" or mode == "files" or mode == "diff" then
    state.active_mode = mode
    pcall(vim.cmd, "redrawtabline")
  end
end

function M.get_open_tabs()
  return state.open_tabs
end

function M.seed_active_tabs(data, explicit_task)
  state.open_tabs = {}
  if data then
    for _, t in ipairs(data.attention or {}) do
      if #state.open_tabs < MAX_TABS then
        M.ensure_tab(t.task)
      end
    end
    for _, t in ipairs(data.active or {}) do
      if #state.open_tabs < MAX_TABS then
        M.ensure_tab(t.task)
      end
    end
  end
  if explicit_task and explicit_task ~= "" then
    M.ensure_tab(explicit_task)
  end
  pcall(vim.cmd, "redrawtabline")
end

function M.ensure_tab(task_id)
  if not task_id or task_id == "" then
    return
  end
  for _, id in ipairs(state.open_tabs) do
    if id == task_id then
      pcall(vim.cmd, "redrawtabline")
      return
    end
  end
  table.insert(state.open_tabs, task_id)
  while #state.open_tabs > MAX_TABS do
    table.remove(state.open_tabs, 1)
  end
  pcall(vim.cmd, "redrawtabline")
end

function M.close_tab(task_id)
  if not task_id or #state.open_tabs == 0 then
    return
  end
  local idx = nil
  for i, id in ipairs(state.open_tabs) do
    if id == task_id then
      idx = i
      break
    end
  end
  if not idx then
    return
  end
  table.remove(state.open_tabs, idx)
  local sb = get_sidebar()
  if sb then
    local sel = sb.get_selected_task()
    if sel and sel.task == task_id and #state.open_tabs > 0 then
      local next_id = state.open_tabs[math.min(idx, #state.open_tabs)]
      sb.select_task(next_id, false)
    end
  end
  pcall(vim.cmd, "redrawtabline")
end

function M.cycle_tab(delta)
  delta = delta or 1
  if #state.open_tabs <= 1 then
    return
  end
  local sb = get_sidebar()
  if not sb then
    return
  end
  local sel = sb.get_selected_task()
  local cur_idx = 1
  if sel then
    for i, id in ipairs(state.open_tabs) do
      if id == sel.task then
        cur_idx = i
        break
      end
    end
  end
  local next_idx = ((cur_idx - 1 + delta) % #state.open_tabs) + 1
  sb.select_task(state.open_tabs[next_idx], false)
end

function M.tabline()
  local sb = get_sidebar()
  local sel = sb and sb.get_selected_task() or nil
  local sel_id = sel and sel.task or nil
  local ic = bcfg.icons()
  local use_ascii = (bcfg.get().ui.icons == "ascii")
  local dot_on = ic.dot
  local dot_off = ic.idle
  local close_sym = use_ascii and "x" or "×"

  local parts = { "%#TabLineFill#" }
  if #state.open_tabs == 0 and sel_id then
    table.insert(state.open_tabs, sel_id)
  end

  for i, id in ipairs(state.open_tabs) do
    local is_active = (id == sel_id)
    local hl = is_active and "%#OrbitTabActive#" or "%#OrbitTabInactive#"
    local dot = is_active and dot_on or dot_off
    table.insert(
      parts,
      string.format(
        "%s%%%d@v:lua.OrbitTabClick@ %s %s %%X%%%d@v:lua.OrbitTabClose@%s %%X%%#TabLineFill# ",
        hl,
        i,
        dot,
        escape_stl(id),
        i,
        close_sym
      )
    )
  end

  if #state.open_tabs == 0 then
    table.insert(parts, "%#TabLine# Orbit Cockpit %#TabLineFill#")
  end

  -- Right-aligned workspace mode pills
  table.insert(parts, "%=")
  local function pill(mode_key, icon_ch, label, fn_name)
    local hl = (state.active_mode == mode_key) and "%#OrbitPillActive#" or "%#OrbitPillInactive#"
    return string.format("%s%%@v:lua.%s@ %s %s %%X%%#TabLineFill# ", hl, fn_name, icon_ch, label)
  end
  table.insert(parts, pill("board", ic.board, "Board", "OrbitModeBoard"))
  table.insert(parts, pill("files", ic.files, "Files", "OrbitModeFiles"))
  table.insert(parts, pill("diff", ic.changes, "Diff", "OrbitModeDiff"))

  return table.concat(parts, "")
end

function M.winbar()
  local ok_dv, dv_lib = pcall(require, "diffview.lib")
  if ok_dv and dv_lib.get_current_view() ~= nil then
    return ""
  end
  local sb = get_sidebar()
  local st = sb and sb.get_state() or {}
  local t = sb and sb.get_selected_task() or nil
  local root = st.root or coord.resolve_root()
  local ws = coord.resolve_workspace(root, t and t.workspace or "")
  local task_name = t and t.task or "no task"
  local rev = t and (t.board_revision or ""):sub(1, 8) or ""
  local rev_str = rev ~= "" and ("rev: " .. rev) or "archived"
  local state_str = t and (t.state or ""):upper() or "-"

  local state_low = t and vim.trim(t.state or ""):lower() or ""
  local state_hl = "%#OrbitMuted#"
  if state_low == "blocked" then
    state_hl = "%#OrbitAttention#"
  elseif state_low == "review" then
    state_hl = "%#OrbitReview#"
  elseif state_low == "running" then
    state_hl = "%#OrbitRunning#"
  elseif state_low == "ready" then
    state_hl = "%#OrbitReady#"
  end

  local sep = (bcfg.get().ui.icons == "ascii") and "|" or "│"
  local left = string.format(
    "%%#WinBar# Task: %s  %s  %s  %s  %s  %s  %s[%s]%%#WinBar# ",
    escape_stl(task_name),
    sep,
    escape_stl(short_path(ws.path)),
    sep,
    escape_stl(rev_str),
    sep,
    state_hl,
    escape_stl(state_str)
  )

  local compact_pill = ""
  if t and tonumber(t.handoff_count or 0) > 15 then
    compact_pill = "%#OrbitReview# [COMPACT?] %#WinBar#"
  end

  local buf = vim.api.nvim_get_current_buf()
  local badge
  if vim.b[buf].orbit_protected or coord.is_readonly() or vim.bo[buf].buftype ~= "" then
    badge = "%#OrbitMuted# [READ-ONLY] %#WinBar#"
  elseif vim.b[buf].orbit_edit_mode == true then
    badge = "%#OrbitEditBadge# [EDIT · Ctrl+S save] %#WinBar#"
  else
    badge = "%#OrbitViewBadge# [VIEW] %#WinBar#"
  end

  return left .. "%=" .. compact_pill .. badge
end

function M.statusline()
  local sb = get_sidebar()
  local st = sb and sb.get_state() or {}
  if state.active_mode == "diff" then
    local sc = escape_stl(st.diff_scope or "working")
    return string.format(
      "%%#OrbitPillActive# [DIFF: %s] %%#StatusLine# orbit-ui | Tab: files · z: fold · w: wrap · g: scope · H: history · v: layout · q: back %%=%%l:%%c/%%L ",
      sc
    )
  end
  local buf = vim.api.nvim_get_current_buf()
  local mode_pill
  if coord.is_readonly() then
    mode_pill = "%#OrbitMuted# [RO] %#StatusLine#"
  elseif vim.b[buf].orbit_edit_mode == true then
    mode_pill = "%#OrbitEditBadge# [EDIT] %#StatusLine#"
  else
    mode_pill = "%#OrbitViewBadge# [VIEW] %#StatusLine#"
  end
  local wrap_tag = vim.wo.wrap and " [WRAP]" or ""
  local km = bcfg.get().keymaps or {}
  local qk = km.quit or "q"
  local ek = km.edit or "e"
  return string.format(
    "%s orbit-ui%s | %s | CAS: %s | j/k · Enter · 1/2/3 · %s: edit · ?: help · %s: quit %%=%%l:%%c/%%L ",
    mode_pill,
    wrap_tag,
    escape_stl(host_label()),
    escape_stl(st.cas_status or "OK"),
    escape_stl(ek),
    escape_stl(qk)
  )
end

function M.build_palette_items()
  local sb = get_sidebar()
  local orbit = get_orbit()
  local st = sb and sb.get_state() or {}
  local items = {}

  if st.data and st.data.all_tasks then
    for _, t in ipairs(st.data.all_tasks) do
      local nxt = vim.trim(t.next or "")
      local label = string.format("Task: %s [%s]%s", t.task, (t.state or "?"), nxt ~= "" and (" — " .. nxt) or "")
      table.insert(items, {
        text = label,
        kind = "task",
        task = t.task,
        run = function()
          if sb then
            sb.select_task(t.task, false)
            sb.switch_mode("board")
          end
        end,
      })
    end
  end

  local actions = {
    {
      text = "Action: Browse Project File Tree (2)",
      run = function()
        if sb then
          sb.switch_mode("files", false)
        end
      end,
    },
    {
      text = "Action: Find Files in Workspace (f / <Space>ff)",
      run = function()
        if sb then
          sb.switch_mode("files", true)
        elseif orbit then
          orbit.pick_files()
        end
      end,
    },
    {
      text = "Action: Live Grep in Workspace (F / <Space>fg)",
      run = function()
        M.set_mode("files")
        if orbit then
          orbit.grep_files()
        end
      end,
    },
    {
      text = "Action: Toggle Git Diff (3 / <Space>d)",
      run = function()
        if sb then
          sb.toggle_changes_mode()
        end
      end,
    },
    {
      text = "Action: Diff Scope Picker (Working / Unpushed / Branch / History) (g)",
      run = function()
        if sb then
          sb.pick_diff_scope()
        end
      end,
    },
    {
      text = "Action: Commit History Trace (H)",
      run = function()
        if sb then
          sb.open_diff_for_task(nil, "history")
        end
      end,
    },
    {
      text = "Action: Toggle Bottom Log Split (l)",
      run = function()
        if sb then
          sb.toggle_log_split()
        end
      end,
    },
    {
      text = "Action: Open Active Stage Plan / README (s)",
      run = function()
        if sb then
          sb.open_stage_for_task()
        end
      end,
    },
    {
      text = "Action: Handoff on Selected Task (h)",
      run = function()
        if sb then
          sb.open_handoff_for_task()
        end
      end,
    },
    {
      text = "Action: Decide on Selected Task (D)",
      run = function()
        if sb then
          sb.open_decide_for_task()
        end
      end,
    },
    {
      text = "Action: Change Task State (S)",
      run = function()
        if sb then
          sb.prompt_state_change()
        end
      end,
    },
    {
      text = "Action: Copy Pickup Prompt (p)",
      run = function()
        if sb then
          sb.copy_pickup_prompt()
        end
      end,
    },
    {
      text = "Action: Toggle Line Wrap (<Space>w)",
      run = function()
        local next_wrap = not vim.wo.wrap
        vim.wo.wrap = next_wrap
        if next_wrap then
          vim.wo.linebreak = true
          vim.wo.breakindent = true
        end
      end,
    },
    {
      text = "Action: Toggle Left Navigation Rail (<Space>b)",
      run = function()
        if sb then
          sb.toggle_rail()
        end
      end,
    },
    {
      text = "Action: Refresh Board Status (r)",
      run = function()
        if sb then
          sb.refresh()
        end
      end,
    },
    {
      text = "Action: Keyboard & Mouse Help (?)",
      run = function()
        if sb then
          sb.open_help()
        end
      end,
    },
    {
      text = "Action: Quit orbit-ui (q)",
      run = function()
        if sb then
          sb.quit_all()
        end
      end,
    },
  }

  for _, a in ipairs(actions) do
    a.kind = "action"
    table.insert(items, a)
  end

  return items
end

function M.open_palette()
  local items = M.build_palette_items()
  local ok_mini, mini_pick = pcall(require, "mini.pick")
  if ok_mini then
    mini_pick.start({
      source = {
        name = "Orbit: Search or run",
        items = items,
        show = function(buf_id, arr, query)
          local lines = {}
          for _, it in ipairs(arr) do
            table.insert(lines, it.text)
          end
          mini_pick.default_show(buf_id, lines, query)
        end,
        choose = function(item)
          if item and item.run then
            vim.schedule(item.run)
          end
        end,
      },
    })
    return
  end

  vim.ui.select(items, {
    prompt = "Orbit: Search or run:",
    format_item = function(item)
      return item.text
    end,
  }, function(choice)
    if choice and choice.run then
      choice.run()
    end
  end)
end

function M.setup()
  _G.OrbitTabClick = function(idx)
    local id = state.open_tabs[idx]
    local sb = get_sidebar()
    if id and sb then
      sb.select_task(id, false)
      sb.switch_mode("board")
    end
  end

  _G.OrbitTabClose = function(idx)
    local id = state.open_tabs[idx]
    if id then
      M.close_tab(id)
    end
  end

  _G.OrbitModeBoard = function()
    local sb = get_sidebar()
    if sb then
      sb.switch_mode("board")
    end
  end

  _G.OrbitModeFiles = function()
    local sb = get_sidebar()
    if sb then
      sb.switch_mode("files")
    end
  end

  _G.OrbitModeDiff = function()
    local sb = get_sidebar()
    if sb then
      sb.toggle_changes_mode()
    end
  end

  _G.OrbitModeChanges = _G.OrbitModeDiff

  vim.opt.showtabline = 2
  vim.o.tabline = "%!v:lua.require('orbit.chrome').tabline()"
  vim.o.statusline = "%!v:lua.require('orbit.chrome').statusline()"
end

return M
