-- Dual-section Navigation Rail (SPACES/TASKS + AGENTS/QUEUE), animated spinner,
-- elapsed age, responsive <90-col float, ~25% bottom log split, and Markdown composer.

local bcfg = require("orbit.config")
local coord = require("orbit.coord")
local chrome = require("orbit.chrome")
local watch = require("orbit.watch")

local M = {}

local NS = vim.api.nvim_create_namespace("orbit_sidebar")

local SPINNER_UNICODE = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" }
local SPINNER_ASCII = { "|", "/", "-", "\\" }

local ui = {
  root = nil,
  buf = nil,
  win = nil,
  is_float = false,
  log_win = nil,
  data = nil,
  selected_task = nil,
  current_file = nil,
  last_code_file = nil,
  rail_mode = "board", -- "board" | "files"
  file_tree_root = nil,
  file_tree_expanded = {},
  git_status_map = {},
  git_dirty_dirs = {},
  diff_scope = "auto",
  attention_only = false,
  spaces_expanded = true,
  expanded_tasks = {},
  expanded_stages = {},
  expanded_task_dirs = {},
  closed_expanded = false,
  claims_expanded = false,
  line_map = {},
  cas_status = "OK",
  resize_augroup = nil,
  initial_loaded = false,
  initial_task_arg = nil,
  help_win = nil,
  spinner_timer = nil,
  spinner_idx = 1,
}

local function use_ascii()
  return (bcfg.get().ui.icons == "ascii") or (vim.env.ORBIT_ASCII == "1")
end

local function icons()
  return bcfg.icons()
end

local function spinner_char()
  local frames = use_ascii() and SPINNER_ASCII or SPINNER_UNICODE
  return frames[((ui.spinner_idx - 1) % #frames) + 1]
end

local function truncate(text, max_len)
  text = tostring(text or "")
  if max_len <= 0 then
    return ""
  end
  if vim.fn.strdisplaywidth(text) <= max_len then
    return text
  end
  local ellip = icons().ellip
  local el_w = vim.fn.strdisplaywidth(ellip)
  local target = math.max(1, max_len - el_w)
  local out = text
  while #out > 0 and vim.fn.strdisplaywidth(out) > target do
    out = out:sub(1, #out - 1)
  end
  return out .. ellip
end

local function format_age(root, task_item)
  if not root or not task_item then
    return ""
  end
  local p = root .. "/.orbit/tasks/" .. task_item.task .. "/state.md"
  local st = vim.uv.fs_stat(p)
  if not st then
    st = vim.uv.fs_stat(root .. "/.orbit/tasks/" .. task_item.task .. "/README.md")
  end
  if not st or not st.mtime or not st.mtime.sec then
    return ""
  end
  local diff = math.max(0, os.time() - st.mtime.sec)
  if diff < 60 then
    return "<1m"
  elseif diff < 3600 then
    return tostring(math.floor(diff / 60)) .. "m"
  elseif diff < 86400 then
    return tostring(math.floor(diff / 3600)) .. "h"
  end
  return tostring(math.floor(diff / 86400)) .. "d"
end

function M.sidebar_width(total_cols)
  total_cols = total_cols or vim.o.columns
  local wide_w = (bcfg.get().ui and bcfg.get().ui.rail_width) or 32
  if total_cols >= 120 then
    return wide_w
  elseif total_cols >= 90 then
    return math.min(26, wide_w)
  end
  return 0
end

local function is_closed_task(t)
  if not t then
    return false
  end
  if t.archived_only then
    return true
  end
  local st = vim.trim(t.state or ""):lower()
  return st == "done" or st == "cancelled" or st == "archived"
end

local function list_task_stage_files(root, task_id)
  if not root or not task_id then
    return {}
  end
  local stages_dir = root .. "/.orbit/tasks/" .. task_id .. "/stages"
  local h = vim.uv.fs_scandir(stages_dir)
  if not h then
    return {}
  end
  local files = {}
  while true do
    local name, ftype = vim.uv.fs_scandir_next(h)
    if not name then
      break
    end
    if name:sub(1, 1) ~= "." and name:match("%.md$") and (ftype == "file" or ftype == nil) then
      local st = vim.uv.fs_stat(stages_dir .. "/" .. name)
      if st and st.type == "file" then
        table.insert(files, name)
      end
    end
  end
  table.sort(files)
  return files
end

local function list_task_extra_docs(root, task_id)
  if not root or not task_id then
    return {}
  end
  local tdir = root .. "/.orbit/tasks/" .. task_id
  local h = vim.uv.fs_scandir(tdir)
  if not h then
    return {}
  end
  local docs = {}
  while true do
    local name, ftype = vim.uv.fs_scandir_next(h)
    if not name then
      break
    end
    if name:sub(1, 1) ~= "." and name:match("%.md$") and name ~= "state.md" and name ~= "README.md" and (ftype == "file" or ftype == nil) then
      local st = vim.uv.fs_stat(tdir .. "/" .. name)
      if st and st.type == "file" then
        table.insert(docs, name)
      end
    end
  end
  table.sort(docs)
  return docs
end

local function list_task_custom_dirs(root, task_id)
  if not root or not task_id then
    return {}
  end
  local tdir = root .. "/.orbit/tasks/" .. task_id
  local h = vim.uv.fs_scandir(tdir)
  if not h then
    return {}
  end
  local dirs = {}
  while true do
    local name, ftype = vim.uv.fs_scandir_next(h)
    if not name then
      break
    end
    if name:sub(1, 1) ~= "." and name ~= "stages" and name ~= "runs" and name ~= "__pycache__" and (ftype == "directory" or ftype == nil) then
      local st = vim.uv.fs_lstat(tdir .. "/" .. name)
      if st and st.type == "directory" then
        table.insert(dirs, name)
      end
    end
  end
  table.sort(dirs, function(a, b)
    if a == "assets" and b ~= "assets" then
      return true
    end
    if b == "assets" and a ~= "assets" then
      return false
    end
    return a < b
  end)
  return dirs
end

local function list_task_subdir_entries(abs_dir)
  local h = vim.uv.fs_scandir(abs_dir)
  if not h then
    return {}, {}
  end
  local dirs, files = {}, {}
  local cap = 80
  while (#dirs + #files) < cap do
    local name, ftype = vim.uv.fs_scandir_next(h)
    if not name then
      break
    end
    if name:sub(1, 1) ~= "." and name ~= "__pycache__" then
      local st = vim.uv.fs_lstat(abs_dir .. "/" .. name)
      if st and st.type == "directory" then
        table.insert(dirs, name)
      elseif st and st.type == "file" then
        table.insert(files, name)
      end
    end
  end
  table.sort(dirs)
  table.sort(files)
  return dirs, files
end

function M.setup_highlights()
  local defs = {
    OrbitHeader = { bold = true, fg = "#79c0ff", ctermfg = 75 },
    OrbitSection = { bold = true, fg = "#d2a8ff", ctermfg = 177 },
    OrbitAttention = { bold = true, fg = "#ff7b72", ctermfg = 203 },
    OrbitRunning = { bold = true, fg = "#56d4ff", ctermfg = 81 },
    OrbitReview = { bold = true, fg = "#ffd166", ctermfg = 221 },
    OrbitReady = { bold = true, fg = "#7ee787", ctermfg = 114 },
    OrbitClosed = { fg = "#8b949e", ctermfg = 246 },
    OrbitMuted = { fg = "#8b949e", ctermfg = 246 },
    OrbitStale = { bold = true, fg = "#ff7b72", ctermfg = 203 },
    OrbitCurrentFile = { bold = true, fg = "#ffffff", ctermfg = 255 },
  }
  for name, spec in pairs(defs) do
    spec.default = true
    vim.api.nvim_set_hl(0, name, spec)
  end
end

local function state_badge(st)
  local low = vim.trim(st or ""):lower()
  if low == "blocked" then
    return "[BLK]", "OrbitAttention"
  elseif low == "review" then
    return "[REV]", "OrbitReview"
  elseif low == "running" then
    return "[RUN]", "OrbitRunning"
  elseif low == "ready" then
    return "[RDY]", "OrbitReady"
  elseif low == "done" then
    return "[DON]", "OrbitClosed"
  elseif low == "cancelled" then
    return "[CAN]", "OrbitClosed"
  elseif low == "archived" then
    return "[ARC]", "OrbitClosed"
  end
  return "[???]", "OrbitMuted"
end

--- Pure deterministic renderer (also called directly by headless tests).
function M.build_render(data, ui_state, width)
  width = (width and width > 0) and width or 32
  ui_state = ui_state or {}
  local root = data.root or ui_state.root
  local ic = icons()
  local lines = {}
  local highlights = {}
  local line_map = {}

  local function push(text, hl, meta)
    table.insert(lines, text)
    local lnum = #lines
    if hl then
      table.insert(highlights, { line = lnum - 1, col = 0, end_col = #text, hl = hl })
    end
    if meta then
      line_map[lnum] = meta
    end
    return lnum
  end

  -- 1. Clickable Command Palette bar
  local hint = use_ascii() and "^P" or "Ctrl+P"
  local left_s = " " .. ic.search .. " Search or run"
  local pad = math.max(1, width - vim.fn.strdisplaywidth(left_s) - #hint - 1)
  push(truncate(left_s .. string.rep(" ", pad) .. hint .. " ", width), "OrbitSearchBar", { kind = "palette" })
  push(" " .. string.rep(ic.rule, math.max(8, width - 2)), "OrbitMuted")

  -- Partition active into Working (running) and Ready (other active)
  local needs_you = data.attention or {}
  local working, ready = {}, {}
  for _, t in ipairs(data.active or {}) do
    if vim.trim(t.state or ""):lower() == "running" then
      table.insert(working, t)
    else
      table.insert(ready, t)
    end
  end
  local closed = data.closed or {}
  local claims = data.claims or {}

  -- 2. Upper Section: SPACES / TASKS
  local spaces_expanded = (ui_state.spaces_expanded ~= false)
  local repo_name = root and vim.fn.fnamemodify(root, ":t") or "project"
  local ro_tag = coord.is_readonly() and " [RO]" or ""
  push(truncate(" " .. ic.spaces .. " SPACES / TASKS" .. ro_tag, width), "OrbitSection", { kind = "toggle_spaces" })
  local sp_ic = spaces_expanded and ic.down or ic.right
  push(truncate(" " .. sp_ic .. " " .. repo_name, width), "OrbitHeader", { kind = "toggle_spaces" })

  if data.missing_store then
    push("   (no .orbit/ yet)", "OrbitMuted")
    push(truncate("   2 [Files] · 3 [Diff]", width), "OrbitMuted")
  elseif spaces_expanded then
    local tree_tasks = {}
    for _, t in ipairs(needs_you) do
      table.insert(tree_tasks, { task = t, mark = ic.warn, hl = "OrbitAttention" })
    end
    for _, t in ipairs(working) do
      table.insert(tree_tasks, { task = t, mark = spinner_char(), hl = "OrbitSpinner" })
    end
    for _, t in ipairs(ready) do
      table.insert(tree_tasks, { task = t, mark = ic.dot, hl = "OrbitReady" })
    end
    if #tree_tasks == 0 then
      push("   (no active tasks)", "OrbitMuted")
    else
      local exp_map = ui_state.expanded_tasks or {}
      local tee = ic.tee
      local ell = ic.branch
      for _, entry in ipairs(tree_tasks) do
        local t = entry.task
        local is_sel = (ui_state.selected_task == t.task)
        local is_exp = (exp_map[t.task] == true)
        local caret = is_exp and ic.down or ic.right
        local pfx = "  " .. caret .. " "
        local avail = math.max(6, width - vim.fn.strdisplaywidth(pfx) - vim.fn.strdisplaywidth(entry.mark) - 2)
        local name = truncate(t.task, avail)
        local gap = math.max(1, width - vim.fn.strdisplaywidth(pfx) - vim.fn.strdisplaywidth(name) - vim.fn.strdisplaywidth(entry.mark) - 1)
        local text = pfx .. name .. string.rep(" ", gap) .. entry.mark
        local lnum = push(text, is_sel and "OrbitHeader" or nil, { kind = "space_task", task = t })
        local m_start = #text - #entry.mark
        table.insert(highlights, { line = lnum - 1, col = m_start, end_col = #text, hl = entry.hl })

        if is_exp and root then
          local tdir = root .. "/.orbit/tasks/" .. t.task
          local state_p = tdir .. "/state.md"
          local readme_p = tdir .. "/README.md"
          local extra_docs = list_task_extra_docs(root, t.task)
          local stages = list_task_stage_files(root, t.task)
          local custom_dirs = list_task_custom_dirs(root, t.task)
          local ws = coord.resolve_workspace(root, t.workspace or "")

          local cur_file = ui_state.current_file
          local function is_cur(p)
            if not cur_file or cur_file == "" then
              return false
            end
            return vim.fs.normalize(vim.fn.fnamemodify(p, ":p")) == cur_file
          end

          local has_state = vim.uv.fs_stat(state_p) ~= nil
          local has_readme = vim.uv.fs_stat(readme_p) ~= nil
          local doc_entries = {}
          if has_state then
            table.insert(doc_entries, { label = "state.md", path = state_p })
          end
          if has_readme then
            table.insert(doc_entries, { label = "README.md", path = readme_p })
          end
          for _, dname in ipairs(extra_docs) do
            table.insert(doc_entries, { label = dname, path = tdir .. "/" .. dname })
          end

          for idx, doc in ipairs(doc_entries) do
            local has_more = (idx < #doc_entries) or (#stages > 0) or (#custom_dirs > 0) or ws.is_worktree
            local br = has_more and tee or ell
            local dpfx = "    " .. br .. " " .. ic.file .. " "
            push(dpfx .. truncate(doc.label, math.max(6, width - vim.fn.strdisplaywidth(dpfx))), is_cur(doc.path) and "OrbitCurrentFile" or "OrbitMuted", {
              kind = "file",
              task = t,
              path = doc.path,
              label = doc.label,
            })
          end

          if #stages > 0 then
            local st_map = ui_state.expanded_stages or {}
            local stages_exp = (st_map[t.task] == true)
            local br = ((#custom_dirs > 0) or ws.is_worktree) and tee or ell
            local st_ic = stages_exp and ic.down or ic.right
            local st_label = stages_exp and (st_ic .. " stages/") or string.format("%s stages/ (%d)", st_ic, #stages)
            push("    " .. br .. " " .. st_label, "OrbitMuted", { kind = "toggle_stages", task = t })
            if stages_exp then
              for s_idx, fname in ipairs(stages) do
                local stem = fname:gsub("%.md$", "")
                local is_active = coord.stage_matches(t.stage, fname)
                local full_sp = tdir .. "/stages/" .. fname
                local is_open = is_cur(full_sp)
                local s_br = (s_idx < #stages) and tee or ell
                local lead = is_active and (ic.stage_active .. " ") or (ic.file .. " ")
                local fpfx = "      " .. s_br .. " " .. lead
                local flabel = truncate(stem, math.max(6, width - vim.fn.strdisplaywidth(fpfx)))
                local row_hl = is_open and "OrbitCurrentFile" or (is_active and "OrbitStageValue" or "OrbitMuted")
                local slnum = push(fpfx .. flabel, row_hl, {
                  kind = "file",
                  task = t,
                  path = full_sp,
                  label = fname,
                })
                if is_active and is_open then
                  local dot_start = #("      " .. s_br .. " ")
                  table.insert(highlights, { line = slnum - 1, col = dot_start, end_col = dot_start + #ic.stage_active, hl = "OrbitStageValue" })
                end
              end
            end
          end

          if #custom_dirs > 0 then
            local td_map = ui_state.expanded_task_dirs or {}
            local function render_custom_dir(abs_dir, rel_sub, depth, is_last)
              local dir_key = t.task .. "/" .. rel_sub
              local d_exp = (td_map[dir_key] == true)
              local indent = string.rep("  ", depth + 2)
              local d_br = is_last and ell or tee
              local d_ic = d_exp and ic.down or ic.right
              local d_name = vim.fn.fnamemodify(rel_sub, ":t")
              local dpfx = indent .. d_br .. " " .. d_ic .. " "
              push(dpfx .. truncate(d_name .. "/", math.max(6, width - vim.fn.strdisplaywidth(dpfx))), "OrbitMuted", {
                kind = "toggle_task_dir",
                task = t,
                dir_key = dir_key,
              })
              if d_exp and depth < 3 then
                local sub_dirs, sub_files = list_task_subdir_entries(abs_dir)
                local total_children = #sub_dirs + #sub_files
                for sd_i, sd_name in ipairs(sub_dirs) do
                  local child_last = (sd_i == total_children)
                  render_custom_dir(abs_dir .. "/" .. sd_name, rel_sub .. "/" .. sd_name, depth + 1, child_last)
                end
                for sf_i, sf_name in ipairs(sub_files) do
                  local child_last = ((#sub_dirs + sf_i) == total_children)
                  local c_indent = string.rep("  ", depth + 3)
                  local c_br = child_last and ell or tee
                  local full_fp = abs_dir .. "/" .. sf_name
                  local fpfx = c_indent .. c_br .. " " .. ic.file .. " "
                  push(fpfx .. truncate(sf_name, math.max(6, width - vim.fn.strdisplaywidth(fpfx))), is_cur(full_fp) and "OrbitCurrentFile" or "OrbitMuted", {
                    kind = "file",
                    task = t,
                    path = full_fp,
                    label = sf_name,
                    parent_dir_key = dir_key,
                  })
                end
              end
            end
            for cd_i, cd_name in ipairs(custom_dirs) do
              local cd_last = (cd_i == #custom_dirs) and (not ws.is_worktree)
              render_custom_dir(tdir .. "/" .. cd_name, cd_name, 0, cd_last)
            end
          end

          if ws.is_worktree then
            local wt_pfx = "    " .. ell .. " " .. ic.worktree .. " "
            local wt_name = vim.fn.fnamemodify(ws.path, ":t")
            push(wt_pfx .. truncate(wt_name, math.max(6, width - vim.fn.strdisplaywidth(wt_pfx))), "OrbitMuted", { kind = "task", task = t })
          end
        end
      end
    end
  end

  push(" " .. string.rep(ic.rule, math.max(8, width - 2)), "OrbitMuted")

  -- 3. Lower Section: AGENTS / QUEUE
  local total_tasks = #needs_you + #working + #ready + #closed
  local filter_tag = ui_state.attention_only and " [ATTN]" or ""
  push(truncate(string.format(" %s AGENTS / QUEUE (%d)%s", ic.queue, total_tasks, filter_tag), width), "OrbitSection")

  local function push_queue_task(t, show_detail, is_working)
    local badge, badge_hl = state_badge(t.state)
    local is_sel = (ui_state.selected_task == t.task)
    local lead = is_working and spinner_char() or (is_sel and ic.ptr or " ")
    local prefix = " " .. lead .. " "
    local age = format_age(root, t)
    local age_str = age ~= "" and (" " .. age) or ""
    local avail = math.max(5, width - vim.fn.strdisplaywidth(prefix) - #badge - 1 - #age_str - 1)
    local label = truncate(t.task, avail)
    local left_part = prefix .. badge .. " " .. label
    local gap = math.max(1, width - vim.fn.strdisplaywidth(left_part) - #age_str - 1)
    local text = age_str ~= "" and (left_part .. string.rep(" ", gap) .. age) or left_part
    local lnum = push(text, nil, { kind = "task", task = t })
    if is_working then
      table.insert(highlights, { line = lnum - 1, col = 1, end_col = 1 + #lead, hl = "OrbitSpinner" })
    end
    local b_start = #prefix
    table.insert(highlights, { line = lnum - 1, col = b_start, end_col = b_start + #badge, hl = badge_hl })
    if age_str ~= "" then
      table.insert(highlights, { line = lnum - 1, col = #text - #age, end_col = #text, hl = "OrbitAge" })
    end
    if show_detail then
      local detail = vim.trim(t.blocked or "")
      if detail == "" and t.attention_reasons and #t.attention_reasons > 0 then
        detail = table.concat(t.attention_reasons, ", ")
      end
      if detail ~= "" then
        local d_prefix = "     " .. ic.branch .. " "
        local d_avail = math.max(6, width - vim.fn.strdisplaywidth(d_prefix))
        push(d_prefix .. truncate(detail, d_avail), "OrbitMuted", { kind = "task", task = t })
      end
    end
  end

  -- Needs you
  push(truncate(string.format(" Needs you (%d)", #needs_you), width), "OrbitAttention")
  if #needs_you == 0 then
    push("   (none)", "OrbitMuted")
  else
    for _, t in ipairs(needs_you) do
      push_queue_task(t, true, false)
    end
  end

  -- Working
  if not ui_state.attention_only then
    push(truncate(string.format(" Working (%d)", #working), width), "OrbitRunning")
    if #working == 0 then
      push("   (none)", "OrbitMuted")
    else
      for _, t in ipairs(working) do
        push_queue_task(t, false, true)
      end
    end

    -- Ready (only show heading if non-empty to keep rail crisp)
    if #ready > 0 then
      push(truncate(string.format(" Ready (%d)", #ready), width), "OrbitReady")
      for _, t in ipairs(ready) do
        push_queue_task(t, false, false)
      end
    end

    -- Closed / Archived (collapsible)
    local c_ic = ui_state.closed_expanded and ic.down or ic.right
    local c_hint = ui_state.closed_expanded and "" or " [c]"
    push(truncate(string.format(" %s Closed (%d)%s", c_ic, #closed, c_hint), width), "OrbitClosed", { kind = "toggle_closed" })
    if ui_state.closed_expanded then
      for _, t in ipairs(closed) do
        push_queue_task(t, false, false)
      end
    end
  end

  -- CLAIMS (collapsible)
  local cl_ic = ui_state.claims_expanded and ic.down or ic.right
  local cl_hint = ui_state.claims_expanded and "" or " [C]"
  push(truncate(string.format(" %s %s CLAIMS (%d)%s", cl_ic, ic.claims, #claims, cl_hint), width), "OrbitSection", { kind = "toggle_claims" })
  if ui_state.claims_expanded then
    if #claims == 0 then
      push("   (none)", "OrbitMuted")
    else
      for _, c in ipairs(claims) do
        local is_stale = c.stale_hints and #c.stale_hints > 0
        local tag = is_stale and "[STALE?] " or ""
        local res_str = table.concat(c.resources or {}, ",")
        local text = "   " .. truncate(tag .. c.task .. " " .. res_str, math.max(6, width - 3))
        push(text, is_stale and "OrbitStale" or "OrbitMuted", { kind = "claim", claim = c })
      end
    end
  end

  -- Compact Footer (core daily rail hints; press ? for full cheatsheet)
  push(" " .. string.rep(ic.rule, math.max(8, width - 2)), "OrbitMuted")
  push(truncate(" Enter/Space fold · 1/2/3 mode", width), "OrbitMuted")
  push(truncate(" l log · d diff · ? help", width), "OrbitMuted")

  return { lines = lines, highlights = highlights, line_map = line_map }
end

local SKIP_DIRS = {
  [".git"] = true,
  ["__pycache__"] = true,
  ["node_modules"] = true,
  [".pytest_cache"] = true,
  [".mypy_cache"] = true,
  [".ruff_cache"] = true,
  [".DS_Store"] = true,
}

local function refresh_git_status_map(ws_path)
  ui.git_status_map = {}
  ui.git_dirty_dirs = {}
  if not ws_path or ws_path == "" then
    return
  end
  local res = vim.system({ "git", "-C", ws_path, "status", "--porcelain" }, { text = true }):wait()
  if res.code ~= 0 then
    return
  end
  local out = (res.stdout or ""):gsub("[%r%n]+$", "")
  if out == "" then
    return
  end
  for _, line in ipairs(vim.split(out, "\n", { plain = true, trimempty = true })) do
    if #line >= 4 then
      local xy = line:sub(1, 2)
      local rel = vim.trim(line:sub(4)):gsub('^"(.*)"$', "%1")
      local arrow = rel:find(" -> ", 1, true)
      if arrow then
        rel = rel:sub(arrow + 4)
      end
      local badge = "M"
      if xy == "??" then
        badge = "?"
      elseif xy:find("A", 1, true) then
        badge = "A"
      elseif xy:find("D", 1, true) then
        badge = "D"
      elseif xy:find("R", 1, true) then
        badge = "R"
      end
      ui.git_status_map[rel] = badge
      local parts = vim.split(rel, "/", { plain = true, trimempty = true })
      local acc = ""
      for i = 1, #parts - 1 do
        acc = (acc == "") and parts[i] or (acc .. "/" .. parts[i])
        ui.git_dirty_dirs[acc] = true
      end
    end
  end
end

--- Pure-Lua lazy-loaded Project File Tree renderer for [Files] mode.
function M.build_files_render(ui_state, width)
  width = (width and width > 0) and width or 32
  ui_state = ui_state or {}
  local ws_root = ui_state.file_tree_root or ui_state.root
  local ic = icons()
  local lines = {}
  local highlights = {}
  local line_map = {}

  local function push(text, hl, meta)
    table.insert(lines, text)
    local lnum = #lines
    if hl then
      table.insert(highlights, { line = lnum - 1, col = 0, end_col = #text, hl = hl })
    end
    if meta then
      line_map[lnum] = meta
    end
    return lnum
  end

  local find_hint = "[f]"
  local find_l = " " .. ic.search .. " Find file"
  local find_pad = math.max(1, width - vim.fn.strdisplaywidth(find_l) - #find_hint - 1)
  push(truncate(find_l .. string.rep(" ", find_pad) .. find_hint .. " ", width), "OrbitSearchBar", { kind = "pick_files" })

  local grep_hint = "[F]"
  local grep_l = " " .. ic.search .. " Live grep"
  local grep_pad = math.max(1, width - vim.fn.strdisplaywidth(grep_l) - #grep_hint - 1)
  push(truncate(grep_l .. string.rep(" ", grep_pad) .. grep_hint .. " ", width), "OrbitMuted", { kind = "grep_files" })
  push(" " .. string.rep(ic.rule, math.max(8, width - 2)), "OrbitMuted")

  local ws_name = ws_root and vim.fn.fnamemodify(ws_root, ":t") or "workspace"
  push(truncate(" " .. ic.files .. " FILES — " .. ws_name, width), "OrbitSection")

  if not ws_root or not vim.uv.fs_stat(ws_root) then
    push("   (workspace not found)", "OrbitMuted")
  else
    local expanded = ui_state.file_tree_expanded or {}
    local git_map = ui_state.git_status_map or {}
    local dirty_dirs = ui_state.git_dirty_dirs or {}
    local cur_file = ui_state.current_file or ""
    local max_rows = 400
    local rendered_count = 0
    local truncated = false

    local function walk(abs_dir, rel_dir, depth)
      if rendered_count >= max_rows then
        truncated = true
        return
      end
      local h = vim.uv.fs_scandir(abs_dir)
      if not h then
        return
      end
      local dirs, files = {}, {}
      while true do
        local name, ftype = vim.uv.fs_scandir_next(h)
        if not name then
          break
        end
        if not SKIP_DIRS[name] then
          local full = abs_dir .. "/" .. name
          local is_dir = (ftype == "directory")
          if ftype == nil then
            local st = vim.uv.fs_stat(full)
            is_dir = (st ~= nil and st.type == "directory")
          end
          if is_dir then
            table.insert(dirs, name)
          else
            table.insert(files, name)
          end
        end
      end
      table.sort(dirs)
      table.sort(files)

      local indent = string.rep("  ", depth)
      for _, dname in ipairs(dirs) do
        if rendered_count >= max_rows then
          truncated = true
          return
        end
        rendered_count = rendered_count + 1
        local rel = (rel_dir == "") and dname or (rel_dir .. "/" .. dname)
        local full = abs_dir .. "/" .. dname
        local is_exp = (expanded[rel] == true)
        local caret = is_exp and ic.down or ic.right
        local mark = dirty_dirs[rel] and ic.dot or ""
        local pfx = " " .. indent .. caret .. " "
        local mark_w = mark ~= "" and (vim.fn.strdisplaywidth(mark) + 1) or 0
        local label = truncate(dname .. "/", math.max(5, width - vim.fn.strdisplaywidth(pfx) - mark_w - 1))
        local text = pfx .. label
        if mark ~= "" then
          local gap = math.max(1, width - vim.fn.strdisplaywidth(text) - vim.fn.strdisplaywidth(mark) - 1)
          text = text .. string.rep(" ", gap) .. mark
        end
        local lnum = push(text, "OrbitHeader", {
          kind = "fs_dir",
          rel = rel,
          path = full,
          parent_rel = rel_dir,
        })
        if mark ~= "" then
          table.insert(highlights, { line = lnum - 1, col = #text - #mark, end_col = #text, hl = "OrbitReview" })
        end
        if is_exp then
          walk(full, rel, depth + 1)
        end
      end

      for _, fname in ipairs(files) do
        if rendered_count >= max_rows then
          truncated = true
          return
        end
        rendered_count = rendered_count + 1
        local rel = (rel_dir == "") and fname or (rel_dir .. "/" .. fname)
        local full = abs_dir .. "/" .. fname
        local norm_full = vim.fs.normalize(vim.fn.fnamemodify(full, ":p"))
        local is_open = (cur_file ~= "" and norm_full == cur_file)
        local badge = git_map[rel] or ""
        local pfx = " " .. indent .. " " .. ic.file .. " "
        local badge_w = badge ~= "" and (#badge + 1) or 0
        local label = truncate(fname, math.max(5, width - vim.fn.strdisplaywidth(pfx) - badge_w - 1))
        local text = pfx .. label
        if badge ~= "" then
          local gap = math.max(1, width - vim.fn.strdisplaywidth(text) - #badge - 1)
          text = text .. string.rep(" ", gap) .. badge
        end
        local lnum = push(text, is_open and "OrbitCurrentFile" or "OrbitMuted", {
          kind = "fs_file",
          rel = rel,
          path = full,
          parent_rel = rel_dir,
        })
        if badge ~= "" then
          local bhl = (badge == "M" or badge == "R") and "OrbitReview" or (badge == "D" and "OrbitAttention" or "OrbitReady")
          table.insert(highlights, { line = lnum - 1, col = #text - #badge, end_col = #text, hl = bhl })
        end
      end
    end

    walk(ws_root, "", 0)
    if truncated then
      push(truncate("   … (press f to fuzzy find)", width), "OrbitMuted")
    end
  end

  push(" " .. string.rep(ic.rule, math.max(8, width - 2)), "OrbitMuted")
  push(truncate(" Enter/Space fold · f find · F grep", width), "OrbitMuted")
  push(truncate(" 1/2/3 mode · e edit · ? help", width), "OrbitMuted")

  return { lines = lines, highlights = highlights, line_map = line_map }
end

function M.get_state()
  return ui
end

function M.get_selected_task()
  if not ui.data then
    return nil
  end
  for _, t in ipairs(ui.data.all_tasks or {}) do
    if t.task == ui.selected_task then
      return t
    end
  end
  if ui.data.attention and ui.data.attention[1] then
    return ui.data.attention[1]
  end
  if ui.data.active and ui.data.active[1] then
    return ui.data.active[1]
  end
  if ui.data.closed and ui.data.closed[1] then
    return ui.data.closed[1]
  end
  return nil
end

local function item_under_cursor()
  if not ui.win or not vim.api.nvim_win_is_valid(ui.win) then
    return nil
  end
  local lnum = vim.api.nvim_win_get_cursor(ui.win)[1]
  return ui.line_map[lnum]
end

local function ensure_right_win()
  local wins = vim.api.nvim_tabpage_list_wins(0)
  for _, w in ipairs(wins) do
    if w ~= ui.win and w ~= ui.log_win and vim.api.nvim_win_is_valid(w) then
      local cfg = vim.api.nvim_win_get_config(w)
      if cfg.relative == "" then
        return w
      end
    end
  end
  if ui.win and vim.api.nvim_win_is_valid(ui.win) and not ui.is_float then
    vim.api.nvim_set_current_win(ui.win)
    vim.cmd("rightbelow vsplit")
    return vim.api.nvim_get_current_win()
  end
  return vim.api.nvim_get_current_win()
end

local function apply_right_winbar(win)
  if win and vim.api.nvim_win_is_valid(win) then
    local cfg = vim.api.nvim_win_get_config(win)
    if cfg.relative == "" then
      vim.wo[win].winbar = "%!v:lua.require('orbit.chrome').winbar()"
    end
  end
end

local function close_float_rail_if_open()
  if ui.is_float and ui.win and vim.api.nvim_win_is_valid(ui.win) then
    pcall(vim.api.nvim_win_close, ui.win, true)
    ui.win = nil
    ui.is_float = false
  end
end

local function open_in_right_pane(filepath, tail_log, focus_right)
  if focus_right == nil then
    focus_right = true
  end
  if not filepath or not vim.uv.fs_stat(filepath) then
    vim.notify("orbit: file not found: " .. tostring(filepath), vim.log.levels.WARN)
    return
  end
  if focus_right then
    close_float_rail_if_open()
  end
  local rwin = ensure_right_win()
  vim.api.nvim_set_current_win(rwin)
  local ok_edit, err_edit = pcall(vim.cmd, "silent noswapfile edit " .. vim.fn.fnameescape(filepath))
  if not ok_edit then
    vim.notify("orbit: could not open " .. tostring(filepath) .. ": " .. tostring(err_edit), vim.log.levels.WARN)
    if not focus_right and ui.win and vim.api.nvim_win_is_valid(ui.win) then
      vim.api.nvim_set_current_win(ui.win)
    end
    return
  end
  apply_right_winbar(rwin)
  ui.current_file = vim.fs.normalize(vim.fn.fnamemodify(filepath, ":p"))
  M.render()
  if tail_log then
    local buf = vim.api.nvim_get_current_buf()
    watch.attach_log_tail(buf, rwin)
    local last = vim.api.nvim_buf_line_count(buf)
    pcall(vim.api.nvim_win_set_cursor, rwin, { last, 0 })
  end
  if not focus_right and ui.win and vim.api.nvim_win_is_valid(ui.win) then
    vim.api.nvim_set_current_win(ui.win)
  end
  pcall(vim.cmd, "redrawtabline")
  pcall(vim.cmd, "redrawstatus")
end

M.ensure_right_win = ensure_right_win
M.close_float_rail_if_open = close_float_rail_if_open

function M.open_file_in_right_pane(filepath, focus_right)
  if not filepath or filepath == "" then
    return
  end
  local norm = vim.fs.normalize(vim.fn.fnamemodify(filepath, ":p"))
  if not norm:match("/%.orbit/") then
    ui.last_code_file = norm
  end
  open_in_right_pane(norm, false, focus_right ~= false)
end

local function interactive_lines()
  local rows = {}
  for lnum, _ in pairs(ui.line_map or {}) do
    table.insert(rows, lnum)
  end
  table.sort(rows)
  return rows
end

local function find_line_for_task(task_id)
  if not task_id then
    return nil
  end
  for _, lnum in ipairs(interactive_lines()) do
    local item = ui.line_map[lnum]
    if item and (item.kind == "task" or item.kind == "space_task") and item.task and item.task.task == task_id then
      return lnum
    end
  end
  return nil
end

local function task_primary_doc(root, task_item)
  if not root or not task_item then
    return nil
  end
  local state_path = root .. "/.orbit/tasks/" .. task_item.task .. "/state.md"
  if vim.uv.fs_stat(state_path) then
    return state_path
  end
  local readme_path = root .. "/.orbit/tasks/" .. task_item.task .. "/README.md"
  if vim.uv.fs_stat(readme_path) then
    return readme_path
  end
  return state_path
end

local function is_archived_only(root, task_item)
  if not task_item then
    return false
  end
  if task_item.archived_only then
    return true
  end
  if root then
    local state_path = root .. "/.orbit/tasks/" .. task_item.task .. "/state.md"
    if not vim.uv.fs_stat(state_path) then
      return true
    end
  end
  return false
end

local function preview_task_state(task_item, focus_right)
  if not task_item or not ui.root then
    return
  end
  if focus_right == true or not is_closed_task(task_item) then
    chrome.ensure_tab(task_item.task)
  end
  local doc = task_primary_doc(ui.root, task_item)
  if doc and vim.uv.fs_stat(doc) then
    open_in_right_pane(doc, false, focus_right == true)
  end
end

local function jump_interactive(dir)
  if not ui.win or not vim.api.nvim_win_is_valid(ui.win) then
    return
  end
  local rows = interactive_lines()
  if #rows == 0 then
    return
  end
  local cur = vim.api.nvim_win_get_cursor(ui.win)[1]
  local target = nil
  if dir > 0 then
    for _, r in ipairs(rows) do
      if r > cur then
        target = r
        break
      end
    end
    target = target or rows[1]
  else
    for i = #rows, 1, -1 do
      if rows[i] < cur then
        target = rows[i]
        break
      end
    end
    target = target or rows[#rows]
  end
  if not target then
    return
  end
  pcall(vim.api.nvim_win_set_cursor, ui.win, { target, 0 })
  local item = ui.line_map[target]
  if item and (item.kind == "task" or item.kind == "space_task") and item.task then
    if ui.selected_task ~= item.task.task then
      ui.selected_task = item.task.task
      M.render()
      pcall(vim.api.nvim_win_set_cursor, ui.win, { target, 0 })
      preview_task_state(item.task, false)
    end
  elseif item and item.kind == "file" and item.path then
    if item.task then
      ui.selected_task = item.task.task
    end
    open_in_right_pane(item.path, false, false)
  end
end

function M.select_task(task_id, focus_right)
  if not task_id or not ui.data then
    return
  end
  for _, t in ipairs(ui.data.all_tasks or {}) do
    if t.task == task_id then
      ui.selected_task = task_id
      chrome.ensure_tab(task_id)
      M.render()
      local line = find_line_for_task(task_id)
      if line and ui.win and vim.api.nvim_win_is_valid(ui.win) then
        pcall(vim.api.nvim_win_set_cursor, ui.win, { line, 0 })
      end
      preview_task_state(t, focus_right == true)
      return
    end
  end
end

function M.open_composer(opts)
  if coord.is_readonly() then
    vim.notify("orbit-ui is in --readonly mode", vim.log.levels.WARN)
    return
  end
  local title = opts.title or "Orbit Entry"
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].filetype = "orbit_composer"
  vim.bo[buf].swapfile = false
  if opts.prefill and opts.prefill ~= "" then
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, vim.split(opts.prefill, "\n", { plain = true }))
  end

  local width = math.min(72, math.max(40, vim.o.columns - 8))
  local height = 6
  local row = math.max(1, math.floor((vim.o.lines - height) / 2) - 1)
  local col = math.max(1, math.floor((vim.o.columns - width) / 2))

  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = row,
    col = col,
    style = "minimal",
    border = "rounded",
    title = " " .. title .. " ",
    title_pos = "left",
    footer = " <C-s> submit · q/<Esc> cancel · 0/1024 ",
    footer_pos = "right",
  })
  vim.wo[win].wrap = true
  vim.wo[win].linebreak = true

  local function update_counter()
    if not vim.api.nvim_win_is_valid(win) or not vim.api.nvim_buf_is_valid(buf) then
      return
    end
    local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
    local joined = coord.normalize_entry_text(lines)
    local count = joined and #joined or 0
    local warn = count > 1024 and " [OVER LIMIT]" or ""
    pcall(vim.api.nvim_win_set_config, win, {
      footer = string.format(" <C-s> submit · q/<Esc> cancel · %d/1024%s ", count, warn),
      footer_pos = "right",
    })
  end

  vim.api.nvim_create_autocmd({ "TextChanged", "TextChangedI" }, {
    buffer = buf,
    callback = update_counter,
  })
  update_counter()

  local function close_float()
    if vim.api.nvim_win_is_valid(win) then
      vim.api.nvim_win_close(win, true)
    end
  end

  local function submit()
    local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
    local text, err = coord.normalize_entry_text(lines)
    if err then
      vim.notify("orbit: " .. err, vim.log.levels.ERROR)
      return
    end
    close_float()
    if opts.on_submit then
      opts.on_submit(text)
    end
  end

  vim.keymap.set({ "n", "i" }, "<C-s>", submit, { buffer = buf, silent = true })
  vim.keymap.set("n", "q", close_float, { buffer = buf, silent = true })
  vim.keymap.set("n", "<Esc>", close_float, { buffer = buf, silent = true })
  vim.cmd("startinsert!")
end

local function handle_mutation_result(res, success_msg)
  if res.ok then
    ui.cas_status = "OK"
    vim.notify("orbit: " .. success_msg, vim.log.levels.INFO)
    M.refresh()
  elseif res.exit_code == 3 then
    ui.cas_status = "STALE"
    vim.notify("orbit: CAS conflict / guard (exit 3): " .. res.error .. " — refreshing board", vim.log.levels.WARN)
    M.refresh()
  elseif res.exit_code == 4 then
    ui.cas_status = "BUSY"
    vim.notify("orbit: coordination lock busy (exit 4); retry in a moment", vim.log.levels.WARN)
  else
    vim.notify("orbit: " .. res.error, vim.log.levels.ERROR)
  end
end

function M.open_handoff_for_task(task_item, prefill, new_state)
  task_item = task_item or M.get_selected_task()
  if not task_item then
    vim.notify("orbit: no task selected", vim.log.levels.WARN)
    return
  end
  if is_archived_only(ui.root, task_item) then
    vim.notify("orbit: task is archived (README.md only; no state.md board)", vim.log.levels.INFO)
    return
  end
  local label = new_state and ("Handoff [" .. new_state .. "]: " .. task_item.task) or ("Handoff: " .. task_item.task)
  M.open_composer({
    title = label,
    prefill = prefill or "",
    on_submit = function(msg)
      coord.handoff(ui.root, {
        task = task_item.task,
        expected = task_item.board_revision,
        state = new_state,
        msg = msg,
      }, function(res)
        handle_mutation_result(res, "handoff recorded on " .. task_item.task)
      end)
    end,
  })
end

function M.open_decide_for_task(task_item)
  task_item = task_item or M.get_selected_task()
  if not task_item then
    vim.notify("orbit: no task selected", vim.log.levels.WARN)
    return
  end
  if is_archived_only(ui.root, task_item) then
    vim.notify("orbit: task is archived (README.md only; no state.md board)", vim.log.levels.INFO)
    return
  end
  M.open_composer({
    title = "Decide: " .. task_item.task,
    on_submit = function(msg)
      coord.decide(ui.root, {
        task = task_item.task,
        expected = task_item.board_revision,
        msg = msg,
      }, function(res)
        handle_mutation_result(res, "decision recorded on " .. task_item.task)
      end)
    end,
  })
end

function M.prompt_state_change(task_item)
  if coord.is_readonly() then
    vim.notify("orbit-ui is in --readonly mode", vim.log.levels.WARN)
    return
  end
  local t = task_item or M.get_selected_task()
  if not t then
    return
  end
  if is_archived_only(ui.root, t) then
    vim.notify("orbit: task is archived (README.md only; no state.md board)", vim.log.levels.INFO)
    return
  end
  vim.ui.select({ "ready", "running", "blocked", "review" }, {
    prompt = "Move " .. t.task .. " to state:",
  }, function(choice)
    if choice then
      M.open_handoff_for_task(t, "", choice)
    end
  end)
end

function M.copy_pickup_prompt(task_item)
  local t = task_item or M.get_selected_task()
  if not t then
    return
  end
  local prompt = coord.build_pickup_prompt(t, ui.root)
  pcall(vim.fn.setreg, "+", prompt)
  pcall(vim.fn.setreg, '"', prompt)
  vim.notify("orbit: copied pickup prompt for " .. t.task, vim.log.levels.INFO)
end

function M.open_stage_for_task(task_item)
  local t = task_item or M.get_selected_task()
  if not t then
    return
  end
  ui.selected_task = t.task
  chrome.ensure_tab(t.task)
  M.render()
  local _, stage_path = coord.resolve_stage_file(ui.root, t.task, t.stage)
  if stage_path and vim.uv.fs_stat(stage_path) then
    open_in_right_pane(stage_path, false, true)
  else
    open_in_right_pane(ui.root .. "/.orbit/tasks/" .. t.task .. "/README.md", false, true)
  end
end

local function git_run(cwd, args)
  local cmd = { "git", "-C", cwd }
  vim.list_extend(cmd, args)
  local res = vim.system(cmd, { text = true }):wait()
  return res.code, vim.trim(res.stdout or "")
end

local function detect_base_branch(cwd)
  for _, ref in ipairs({ "main", "master", "origin/main", "origin/master" }) do
    local code = git_run(cwd, { "rev-parse", "--verify", "--quiet", ref })
    if code == 0 then
      return ref
    end
  end
  return nil
end

function M.detect_diff_context(cwd)
  local ctx = {
    has_code_dirty = false,
    has_any_dirty = false,
    unpushed_count = 0,
    base_branch = nil,
    branch_ahead_count = 0,
  }
  local st_res = vim.system({ "git", "-C", cwd, "status", "--porcelain" }, { text = true }):wait()
  local st_out = (st_res.stdout or ""):gsub("[%r%n]+$", "")
  if st_res.code == 0 and st_out ~= "" then
    ctx.has_any_dirty = true
    for _, line in ipairs(vim.split(st_out, "\n", { plain = true, trimempty = true })) do
      local path = vim.trim(line:sub(4))
      if path ~= "" and not path:match("^%.orbit/") and not path:match("^\"%.orbit/") then
        ctx.has_code_dirty = true
        break
      end
    end
  end

  local up_code, up_out = git_run(cwd, { "rev-list", "--count", "@{u}..HEAD" })
  if up_code == 0 then
    ctx.unpushed_count = tonumber(up_out) or 0
  end

  local base = detect_base_branch(cwd)
  ctx.base_branch = base
  if base then
    local br_code, br_out = git_run(cwd, { "rev-list", "--count", base .. "..HEAD" })
    if br_code == 0 then
      ctx.branch_ahead_count = tonumber(br_out) or 0
    end
  end

  return ctx
end

function M.choose_default_diff_scope(cwd)
  local ctx = M.detect_diff_context(cwd)
  if ctx.has_code_dirty then
    return "working", ctx
  elseif ctx.unpushed_count > 0 then
    return "unpushed", ctx
  elseif ctx.base_branch and ctx.branch_ahead_count > 0 then
    return "branch", ctx
  elseif ctx.has_any_dirty then
    return "working", ctx
  end
  return "history", ctx
end

function M.pick_diff_scope(task_item)
  task_item = task_item or M.get_selected_task()
  local ws = coord.resolve_workspace(ui.root or coord.resolve_root(), task_item and task_item.workspace or "")
  local ctx = M.detect_diff_context(ws.path)
  local choices = {
    { scope = "working", label = "Working Tree (uncommitted edits)" },
    {
      scope = "unpushed",
      label = string.format("Unpushed (@{u}..HEAD, %d commit%s)", ctx.unpushed_count, ctx.unpushed_count == 1 and "" or "s"),
    },
    {
      scope = "branch",
      label = string.format("Branch vs %s (%d commit%s)", ctx.base_branch or "base", ctx.branch_ahead_count, ctx.branch_ahead_count == 1 and "" or "s"),
    },
    { scope = "history", label = "Commit History (commit-by-commit trace)" },
  }
  vim.ui.select(choices, {
    prompt = "Orbit Diff Scope (" .. vim.fn.fnamemodify(ws.path, ":t") .. "):",
    format_item = function(item)
      return item.label
    end,
  }, function(choice)
    if choice then
      M.open_diff_for_task(task_item, choice.scope)
    end
  end)
end

function M.open_diff_for_task(task_item, scope)
  task_item = task_item or M.get_selected_task()
  local ws = coord.resolve_workspace(ui.root, task_item and task_item.workspace or "")
  if ws.warning then
    vim.notify("orbit: " .. ws.warning, vim.log.levels.WARN)
  end

  local ctx
  if not scope or scope == "auto" then
    local cfg_scope = bcfg.get().diff and bcfg.get().diff.default_scope or "auto"
    if cfg_scope ~= "auto" then
      scope = cfg_scope
      ctx = M.detect_diff_context(ws.path)
    else
      scope, ctx = M.choose_default_diff_scope(ws.path)
    end
  else
    ctx = M.detect_diff_context(ws.path)
  end

  -- Graceful fallback when explicit scope has no upstream/base
  if scope == "unpushed" and ctx.unpushed_count == 0 then
    if ctx.base_branch and ctx.branch_ahead_count > 0 then
      scope = "branch"
    elseif ctx.has_any_dirty then
      scope = "working"
    else
      scope = "history"
    end
  elseif scope == "branch" and (not ctx.base_branch or ctx.branch_ahead_count == 0) then
    scope = ctx.has_any_dirty and "working" or "history"
  end

  ui.diff_scope = scope
  chrome.set_mode("diff")
  local ok_dv = pcall(require, "diffview")
  if ok_dv then
    pcall(vim.cmd, "DiffviewClose")
    local esc_ws = vim.fn.fnameescape(ws.path)
    local dv_cmd
    if scope == "unpushed" then
      dv_cmd = "DiffviewOpen -C=" .. esc_ws .. " @{u}"
    elseif scope == "branch" and ctx.base_branch then
      dv_cmd = "DiffviewOpen -C=" .. esc_ws .. " " .. ctx.base_branch .. "...HEAD"
    elseif scope == "history" then
      dv_cmd = "DiffviewFileHistory -C=" .. esc_ws .. " --max-count=30"
    else
      dv_cmd = "DiffviewOpen -C=" .. esc_ws
    end
    local ok_open, open_err = pcall(vim.cmd, dv_cmd)
    if ok_open then
      pcall(vim.cmd, "redrawstatus")
      return
    end
    notify_fit("orbit: Diffview fallback (" .. tostring(open_err) .. ")", vim.log.levels.WARN)
  end

  local header, out = "", ""
  if scope == "unpushed" then
    header = string.format("# Unpushed diff (@{u}..HEAD, %d commits) in %s  [g: scope | H: history]", ctx.unpushed_count, ws.path)
    _, out = git_run(ws.path, { "diff", "--no-color", "@{u}" })
  elseif scope == "branch" and ctx.base_branch then
    header = string.format("# Branch diff (%s...HEAD, %d commits) in %s  [g: scope | H: history]", ctx.base_branch, ctx.branch_ahead_count, ws.path)
    _, out = git_run(ws.path, { "diff", "--no-color", ctx.base_branch .. "...HEAD" })
  elseif scope == "history" then
    header = string.format("# Recent commit history (git log -n 20 --stat) in %s  [g: scope]", ws.path)
    _, out = git_run(ws.path, { "log", "-n", "20", "--stat", "--no-color" })
  else
    header = "# git diff (" .. ws.path .. ")  [g: scope | H: history]"
    _, out = git_run(ws.path, { "diff", "--no-color" })
    if out == "" then
      local _, staged_out = git_run(ws.path, { "diff", "--cached", "--no-color" })
      if staged_out ~= "" then
        header = "# No unstaged changes — showing staged diff (git diff --cached) in " .. ws.path
        out = staged_out
      else
        header = "# Working tree clean in " .. ws.path .. " — showing latest commit (git show --stat -p HEAD)"
        _, out = git_run(ws.path, { "show", "--stat", "-p", "--no-color", "HEAD" })
      end
    end
  end
  if out == "" then
    out = "(no commits or diff output available)"
  end

  local lines = { header, "" }
  vim.list_extend(lines, vim.split(out, "\n", { plain = true }))

  close_float_rail_if_open()
  local rwin = ensure_right_win()
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].swapfile = false
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  vim.bo[buf].readonly = true
  vim.api.nvim_win_set_buf(rwin, buf)
  vim.api.nvim_set_current_win(rwin)
  apply_right_winbar(rwin)
  vim.bo[buf].filetype = "diff"
  vim.wo[rwin].wrap = true
  vim.wo[rwin].linebreak = true
  vim.wo[rwin].breakindent = true
  local map_opts = { buffer = buf, silent = true, nowait = true }
  vim.keymap.set("n", "q", M.quit_all, map_opts)
  vim.keymap.set("n", "<Esc>", M.focus, map_opts)
  vim.keymap.set("n", "g", function() M.pick_diff_scope(task_item) end, map_opts)
  vim.keymap.set("n", "H", function() M.open_diff_for_task(task_item, "history") end, map_opts)
end

function M.close_diff_and_return_board()
  pcall(vim.cmd, "DiffviewClose")
  ui.rail_mode = "board"
  chrome.set_mode("board")
  M.render()
  local t = M.get_selected_task()
  if t then
    preview_task_state(t, false)
  end
  M.focus()
end

function M.switch_mode(mode, force_picker)
  if mode == "changes" then
    mode = "diff"
  end
  if mode == "board" then
    pcall(vim.cmd, "DiffviewClose")
    ui.rail_mode = "board"
    chrome.set_mode("board")
    if not (ui.win and vim.api.nvim_win_is_valid(ui.win)) and M.sidebar_width() > 0 then
      M.toggle_rail()
    end
    M.render()
    local t = M.get_selected_task()
    if t then
      preview_task_state(t, false)
    end
    M.focus()
  elseif mode == "files" then
    pcall(vim.cmd, "DiffviewClose")
    ui.rail_mode = "files"
    chrome.set_mode("files")
    local t = M.get_selected_task()
    local root = ui.root or coord.resolve_root()
    local ws = coord.resolve_workspace(root, t and t.workspace or "")
    ui.file_tree_root = ws.path
    refresh_git_status_map(ws.path)
    if not (ui.win and vim.api.nvim_win_is_valid(ui.win)) and M.sidebar_width() > 0 then
      M.toggle_rail()
    end
    M.render()
    if force_picker then
      local ok_b, orbit = pcall(require, "orbit")
      if ok_b then
        orbit.pick_files()
      end
      return
    end
    if ui.last_code_file and vim.uv.fs_stat(ui.last_code_file) then
      M.open_file_in_right_pane(ui.last_code_file, false)
    end
    M.focus()
  elseif mode == "diff" then
    M.open_diff_for_task()
  end
end

function M.toggle_changes_mode()
  if chrome.get_mode() == "diff" then
    M.switch_mode("board")
  else
    M.switch_mode("diff")
  end
end

local function find_latest_run_file(root, task_id)
  local runs_dir = root .. "/.orbit/tasks/" .. task_id .. "/runs"
  if not vim.uv.fs_stat(runs_dir) then
    return nil
  end
  local newest_path, newest_mtime = nil, -1
  local function walk(dir)
    local h = vim.uv.fs_scandir(dir)
    if not h then
      return
    end
    while true do
      local name, ftype = vim.uv.fs_scandir_next(h)
      if not name then
        break
      end
      local full = dir .. "/" .. name
      local st = vim.uv.fs_stat(full)
      if st then
        if st.type == "directory" or ftype == "directory" then
          walk(full)
        elseif st.type == "file" then
          local mt = st.mtime and st.mtime.sec or 0
          if mt > newest_mtime then
            newest_mtime = mt
            newest_path = full
          end
        end
      end
    end
  end
  walk(runs_dir)
  return newest_path
end

function M.toggle_log_split(task_item)
  if ui.log_win and vim.api.nvim_win_is_valid(ui.log_win) then
    pcall(vim.api.nvim_win_close, ui.log_win, true)
    ui.log_win = nil
    return false
  end
  local t = task_item or M.get_selected_task()
  if not t or not ui.root then
    return false
  end
  local latest = find_latest_run_file(ui.root, t.task)
  if not latest then
    vim.notify("orbit: no runs/ files found for " .. t.task, vim.log.levels.INFO)
    return false
  end
  local rwin = ensure_right_win()
  vim.api.nvim_set_current_win(rwin)
  vim.cmd("belowright split " .. vim.fn.fnameescape(latest))
  local lwin = vim.api.nvim_get_current_win()
  ui.log_win = lwin
  local h = math.max(6, math.floor(vim.o.lines * 0.25))
  pcall(vim.api.nvim_win_set_height, lwin, h)
  local buf = vim.api.nvim_get_current_buf()
  watch.attach_log_tail(buf, lwin)
  local rel = latest
  local prefix = ui.root .. "/.orbit/tasks/" .. t.task .. "/"
  if latest:sub(1, #prefix) == prefix then
    rel = latest:sub(#prefix + 1)
  end
  local dot = use_ascii() and "*" or "●"
  vim.wo[lwin].winbar = string.format("%%#WinBar# [%s]  (auto-tail %s) %%=%%#OrbitMuted# l: hide ", rel:gsub("%%", "%%%%"), dot)
  vim.keymap.set("n", "l", function() M.toggle_log_split() end, { buffer = buf, silent = true, nowait = true })
  local last = vim.api.nvim_buf_line_count(buf)
  pcall(vim.api.nvim_win_set_cursor, lwin, { last, 0 })
  return true
end

local function stop_spinner()
  if ui.spinner_timer then
    pcall(function()
      ui.spinner_timer:stop()
      ui.spinner_timer:close()
    end)
    ui.spinner_timer = nil
  end
end

local function sync_spinner()
  local has_running = false
  if ui.data and ui.data.active then
    for _, t in ipairs(ui.data.active) do
      if vim.trim(t.state or ""):lower() == "running" then
        has_running = true
        break
      end
    end
  end
  if not has_running or not (ui.win and vim.api.nvim_win_is_valid(ui.win)) then
    stop_spinner()
    return
  end
  if not ui.spinner_timer then
    ui.spinner_timer = vim.uv.new_timer()
    ui.spinner_timer:start(250, 250, vim.schedule_wrap(function()
      if not (ui.win and vim.api.nvim_win_is_valid(ui.win)) then
        stop_spinner()
        return
      end
      -- Skip redraw/fs_stat while hidden in another tabpage (e.g., Diffview), in [Files], or inside a floating modal.
      if ui.rail_mode ~= "board" then
        return
      end
      if vim.api.nvim_win_get_tabpage(ui.win) ~= vim.api.nvim_get_current_tabpage() then
        return
      end
      local cur_win = vim.api.nvim_get_current_win()
      if cur_win and vim.api.nvim_win_is_valid(cur_win) and vim.api.nvim_win_get_config(cur_win).relative ~= "" then
        return
      end
      ui.spinner_idx = ui.spinner_idx + 1
      M.render()
    end))
  end
end

function M.render()
  if not ui.buf or not vim.api.nvim_buf_is_valid(ui.buf) then
    return
  end
  if ui.rail_mode ~= "files" and not ui.data then
    return
  end
  local width = (ui.win and vim.api.nvim_win_is_valid(ui.win)) and vim.api.nvim_win_get_width(ui.win) or M.sidebar_width()
  local rendered = (ui.rail_mode == "files") and M.build_files_render(ui, width) or M.build_render(ui.data, ui, width)
  ui.line_map = rendered.line_map

  local saved_cur = (ui.win and vim.api.nvim_win_is_valid(ui.win)) and vim.api.nvim_win_get_cursor(ui.win) or nil

  vim.bo[ui.buf].modifiable = true
  vim.api.nvim_buf_set_lines(ui.buf, 0, -1, false, rendered.lines)
  vim.bo[ui.buf].modifiable = false

  vim.api.nvim_buf_clear_namespace(ui.buf, NS, 0, -1)
  for _, h in ipairs(rendered.highlights) do
    pcall(vim.api.nvim_buf_set_extmark, ui.buf, NS, h.line, h.col, {
      end_col = h.end_col,
      hl_group = h.hl,
    })
  end

  if saved_cur and ui.win and vim.api.nvim_win_is_valid(ui.win) then
    local max_l = #rendered.lines
    pcall(vim.api.nvim_win_set_cursor, ui.win, { math.min(saved_cur[1], max_l), 0 })
  end
end

local function notify_fit(msg, level)
  local flat = vim.trim(tostring(msg or ""):gsub("%s+", " "))
  local max_w = math.max(24, (vim.o.columns or 80) - 16)
  vim.notify(truncate(flat, max_w), level or vim.log.levels.INFO)
end

_G.OrbitNotify = notify_fit

local function short_err(err)
  local lines = vim.split(tostring(err or ""), "\n", { plain = true, trimempty = true })
  local last = ""
  for i = #lines, 1, -1 do
    local s = vim.trim(lines[i])
    if s ~= "" then
      last = s
      break
    end
  end
  if last == "" then
    last = "unknown error"
  end
  return last
end

function M.refresh(cb)
  if not ui.root then
    return
  end
  if not vim.uv.fs_stat(ui.root .. "/.orbit") then
    ui.data = {
      root = ui.root,
      attention = {},
      active = {},
      closed = {},
      claims = {},
      all_tasks = {},
      missing_store = true,
    }
    ui.initial_loaded = true
    M.render()
    stop_spinner()
    pcall(vim.cmd, "redrawtabline")
    pcall(vim.cmd, "redrawstatus")
    if cb then
      cb(true)
    end
    return
  end
  coord.fetch_status(ui.root, function(parsed, err)
    if err then
      notify_fit("orbit: " .. short_err(err), vim.log.levels.ERROR)
      if cb then
        cb(false)
      end
      return
    end
    ui.data = parsed
    if not ui.selected_task then
      local first = M.get_selected_task()
      ui.selected_task = first and first.task or nil
    end
    if not ui.initial_loaded then
      ui.initial_loaded = true
      chrome.seed_active_tabs(parsed, ui.initial_task_arg)
      M.render()
      sync_spinner()
      local target_line = find_line_for_task(ui.selected_task)
      if not target_line then
        for _, lnum in ipairs(interactive_lines()) do
          local item = ui.line_map[lnum]
          if item and (item.kind == "task" or item.kind == "space_task") then
            target_line = lnum
            ui.selected_task = item.task.task
            break
          end
        end
      end
      if target_line and ui.win and vim.api.nvim_win_is_valid(ui.win) then
        pcall(vim.api.nvim_win_set_cursor, ui.win, { target_line, 0 })
      end
      local sel = M.get_selected_task()
      if sel then
        preview_task_state(sel, false)
      end
    else
      M.render()
      sync_spinner()
    end
    pcall(vim.cmd, "redrawtabline")
    pcall(vim.cmd, "redrawstatus")
    if cb then
      cb(true)
    end
  end)
end

local function activate_cursor_item(focus_right)
  local item = item_under_cursor()
  if not item then
    return
  end
  if item.kind == "palette" then
    chrome.open_palette()
    return
  elseif item.kind == "pick_files" then
    local ok_b, orbit = pcall(require, "orbit")
    if ok_b then
      orbit.pick_files()
    end
    return
  elseif item.kind == "grep_files" then
    local ok_b, orbit = pcall(require, "orbit")
    if ok_b then
      orbit.grep_files()
    end
    return
  elseif item.kind == "fs_dir" and item.rel then
    ui.file_tree_expanded[item.rel] = not (ui.file_tree_expanded[item.rel] == true)
    local cur = ui.win and vim.api.nvim_win_is_valid(ui.win) and vim.api.nvim_win_get_cursor(ui.win) or nil
    M.render()
    if cur and ui.win and vim.api.nvim_win_is_valid(ui.win) then
      pcall(vim.api.nvim_win_set_cursor, ui.win, cur)
    end
    return
  elseif item.kind == "fs_file" and item.path then
    chrome.set_mode("files")
    M.open_file_in_right_pane(item.path, focus_right)
    return
  elseif item.kind == "toggle_spaces" then
    ui.spaces_expanded = not ui.spaces_expanded
    M.render()
    return
  elseif item.kind == "toggle_stages" and item.task then
    local cur_st = (ui.expanded_stages[item.task.task] == true)
    ui.expanded_stages[item.task.task] = not cur_st
    M.render()
    return
  elseif item.kind == "toggle_task_dir" and item.dir_key then
    ui.expanded_task_dirs[item.dir_key] = not (ui.expanded_task_dirs[item.dir_key] == true)
    M.render()
    return
  elseif item.kind == "toggle_closed" then
    ui.closed_expanded = not ui.closed_expanded
    M.render()
    return
  elseif item.kind == "toggle_claims" then
    ui.claims_expanded = not ui.claims_expanded
    M.render()
    return
  elseif item.kind == "space_task" and item.task then
    local cur_exp = (ui.expanded_tasks[item.task.task] == true)
    ui.expanded_tasks[item.task.task] = not cur_exp
    ui.selected_task = item.task.task
    if not is_closed_task(item.task) then
      chrome.ensure_tab(item.task.task)
    end
    local cur = ui.win and vim.api.nvim_win_is_valid(ui.win) and vim.api.nvim_win_get_cursor(ui.win) or nil
    M.render()
    if cur and ui.win and vim.api.nvim_win_is_valid(ui.win) then
      pcall(vim.api.nvim_win_set_cursor, ui.win, cur)
    end
    chrome.set_mode("board")
    open_in_right_pane(task_primary_doc(ui.root, item.task), false, false)
  elseif item.kind == "task" and item.task then
    ui.selected_task = item.task.task
    if focus_right or not is_closed_task(item.task) then
      chrome.ensure_tab(item.task.task)
    end
    local cur = ui.win and vim.api.nvim_win_is_valid(ui.win) and vim.api.nvim_win_get_cursor(ui.win) or nil
    M.render()
    if cur and ui.win and vim.api.nvim_win_is_valid(ui.win) then
      pcall(vim.api.nvim_win_set_cursor, ui.win, cur)
    end
    chrome.set_mode("board")
    open_in_right_pane(task_primary_doc(ui.root, item.task), false, focus_right)
  elseif item.kind == "file" and item.path then
    if item.task then
      ui.selected_task = item.task.task
      chrome.ensure_tab(item.task.task)
    end
    chrome.set_mode("board")
    open_in_right_pane(item.path, false, focus_right)
  end
end

function M.open_help()
  if ui.help_win and vim.api.nvim_win_is_valid(ui.help_win) then
    vim.api.nvim_win_close(ui.help_win, true)
    ui.help_win = nil
    return
  end
  local help_lines = {
    "# Orbit-UI Cockpit v2 — Keyboard & Mouse Cheatsheet",
    "",
    "## Universal Controls (Viewer-First Mode)",
    "  q               Quit orbit-ui from ANY view pane (closes Diffview first)",
    "  <Esc>           Return focus to Left Navigation Rail",
    "  <Tab>           Toggle focus between Left Rail and Right Workspace",
    "  <S-Tab>         Switch between open task tabs in the Top Bar",
    "  <C-p> / <Spc>p  Open unified 'Search or run' Command Palette",
    "  <Space>b        Toggle Left Rail (opens as float on narrow <90-col terminals)",
    "  ? / <Space>?    Toggle this help cheatsheet",
    "",
    "## Editing Files (Opt-in [EDIT] Mode)",
    "  e               Enter [EDIT] mode on editable files (stages/*.md, README, code)",
    "  <C-s>           Save file & immediately return to [VIEW] mode (so q quits)",
    "  <Space>e / Escx2 Return to [VIEW] mode without closing",
    "",
    "## Left Navigation Rail",
    "  j / k / ↑ / ↓   Next / previous item (auto-previews task on right)",
    "  <CR> / <Space>  Fold/unfold task dir, stages/, SPACES, Closed, CLAIMS (or open file/queue task)",
    "  Click (1x)      Select & preview task, toggle section, or open palette",
    "  Double-click    Open task & focus right pane (or release claim)",
    "  1 / 2 / 3       Switch [Board] / [Files] / [Diff] from ANY non-editing pane (<Space>1/2/3 globally)",
    "  f / F (Files)   Fuzzy find file / Live grep inside active task workspace",
    "  o / za / ← / →  Fold / unfold tree nodes, project dirs, or Diffview folders",
    "  <CR> (Diffview) Open diff & focus code pane (<C-u>/<C-d> scroll, <Esc>/<Tab> back to list)",
    "  z / ]c / [c     Toggle changed-hunks vs full file / jump next or prev hunk (Diffview)",
    "  v / b (Diffview) Toggle single-pane/side-by-side layout / toggle Diffview file panel",
    "  Config          ~/.config/orbit/config.toml (run 'orbit-ui --init-config' to generate)",
    "  s               Open active stage plan (or task README.md)",
    "  l               Toggle bottom ~25% runs/*.log auto-tail split",
    "  d / <Space>d    Toggle [Diff] (smart auto-scope: working/unpushed/branch/history)",
    "  g               Diff Scope picker (Working / Unpushed / Branch / Commit History)",
    "  H               Open Commit History trace (commit-by-commit code diff)",
    "  p               Copy task pickup prompt to clipboard (OSC 52)",
    "  h / D / S       Handoff / Decide / State transition (CAS-safe)",
    "  x               Release claim under cursor (with confirmation)",
    "  a / c / C       Toggle Attention-only / Closed / Claims",
    "  r               Refresh board status",
    "",
    "## Top Bar & Workspace",
    "  Click tab / ×   Switch task tab or close tab in Top Bar",
    "  [Board]/[Files]/[Diff]     Click pills or press 1/2/3 (<Space>1/2/3 from anywhere)",
    "  <Space>ff / fg  Find files / live grep in selected task workspace",
    "  <Space>w        Toggle line wrapping in current window",
    "  <Space>h (Vis)  Quote selected lines into Handoff composer",
  }
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].swapfile = false
  vim.bo[buf].filetype = "markdown"
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, help_lines)
  vim.bo[buf].modifiable = false

  local width = math.min(78, math.max(50, vim.o.columns - 8))
  local height = math.min(#help_lines, math.max(14, vim.o.lines - 6))
  local row = math.max(1, math.floor((vim.o.lines - height) / 2) - 1)
  local col = math.max(1, math.floor((vim.o.columns - width) / 2))

  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = row,
    col = col,
    style = "minimal",
    border = "rounded",
    title = " Orbit-UI Help ",
    title_pos = "center",
    footer = " q / <Esc> / ? to close ",
    footer_pos = "right",
  })
  ui.help_win = win
  vim.wo[win].wrap = true
  vim.wo[win].linebreak = true

  local function close_help()
    if vim.api.nvim_win_is_valid(win) then
      vim.api.nvim_win_close(win, true)
    end
    ui.help_win = nil
  end
  local hopts = { buffer = buf, silent = true, nowait = true }
  vim.keymap.set("n", "q", close_help, hopts)
  vim.keymap.set("n", "<Esc>", close_help, hopts)
  vim.keymap.set("n", "?", close_help, hopts)
end

local function bind_keymaps(buf)
  local opts = { buffer = buf, silent = true, nowait = true }

  vim.keymap.set("n", "j", function() jump_interactive(1) end, opts)
  vim.keymap.set("n", "<Down>", function() jump_interactive(1) end, opts)
  vim.keymap.set("n", "k", function() jump_interactive(-1) end, opts)
  vim.keymap.set("n", "<Up>", function() jump_interactive(-1) end, opts)

  local function set_fold_under_cursor(mode)
    local item = item_under_cursor()
    if not item then
      return false
    end
    local function apply_val(cur)
      if mode == "open" then
        return true
      elseif mode == "close" then
        return false
      end
      return not cur
    end

    if item.kind == "fs_dir" and item.rel then
      local cur_d = (ui.file_tree_expanded[item.rel] == true)
      local nxt = apply_val(cur_d)
      if nxt ~= cur_d then
        ui.file_tree_expanded[item.rel] = nxt
        M.render()
        return true
      end
      return false
    elseif item.kind == "fs_file" and mode == "close" and item.parent_rel and item.parent_rel ~= "" then
      ui.file_tree_expanded[item.parent_rel] = false
      M.render()
      for lnum, meta in pairs(ui.line_map) do
        if meta.kind == "fs_dir" and meta.rel == item.parent_rel then
          pcall(vim.api.nvim_win_set_cursor, ui.win, { lnum, 0 })
          break
        end
      end
      return true
    elseif item.kind == "toggle_spaces" then
      local nxt = apply_val(ui.spaces_expanded ~= false)
      if nxt ~= ui.spaces_expanded then
        ui.spaces_expanded = nxt
        M.render()
        return true
      end
      return false
    elseif item.kind == "toggle_stages" and item.task then
      local cur_st = (ui.expanded_stages[item.task.task] == true)
      local nxt = apply_val(cur_st)
      if nxt ~= cur_st then
        ui.expanded_stages[item.task.task] = nxt
        M.render()
        return true
      end
      return false
    elseif item.kind == "toggle_task_dir" and item.dir_key then
      local cur_d = (ui.expanded_task_dirs[item.dir_key] == true)
      local nxt = apply_val(cur_d)
      if nxt ~= cur_d then
        ui.expanded_task_dirs[item.dir_key] = nxt
        M.render()
        return true
      end
      return false
    elseif item.kind == "toggle_closed" then
      local nxt = apply_val(ui.closed_expanded)
      if nxt ~= ui.closed_expanded then
        ui.closed_expanded = nxt
        M.render()
        return true
      end
      return false
    elseif item.kind == "toggle_claims" then
      local nxt = apply_val(ui.claims_expanded)
      if nxt ~= ui.claims_expanded then
        ui.claims_expanded = nxt
        M.render()
        return true
      end
      return false
    elseif (item.kind == "space_task" or item.kind == "task") and item.task then
      local cur_exp = (ui.expanded_tasks[item.task.task] == true)
      local nxt = apply_val(cur_exp)
      if nxt ~= cur_exp then
        ui.expanded_tasks[item.task.task] = nxt
        M.render()
        return true
      end
      return false
    elseif item.kind == "file" and mode == "close" and item.task then
      if item.parent_dir_key then
        ui.expanded_task_dirs[item.parent_dir_key] = false
        M.render()
        for lnum, meta in pairs(ui.line_map) do
          if meta.kind == "toggle_task_dir" and meta.dir_key == item.parent_dir_key then
            pcall(vim.api.nvim_win_set_cursor, ui.win, { lnum, 0 })
            break
          end
        end
        return true
      elseif item.path and item.path:match("/stages/[^/]+%.md$") then
        ui.expanded_stages[item.task.task] = false
        M.render()
        for lnum, meta in pairs(ui.line_map) do
          if meta.kind == "toggle_stages" and meta.task and meta.task.task == item.task.task then
            pcall(vim.api.nvim_win_set_cursor, ui.win, { lnum, 0 })
            break
          end
        end
        return true
      else
        ui.expanded_tasks[item.task.task] = false
        M.render()
        local tline = find_line_for_task(item.task.task)
        if tline then
          pcall(vim.api.nvim_win_set_cursor, ui.win, { tline, 0 })
        end
        return true
      end
    end
    return false
  end

  vim.keymap.set("n", "<CR>", function()
    activate_cursor_item(true)
  end, opts)

  -- Bind <Space> without nowait so <Space>1/2/3 leader chords work cleanly from the left rail
  vim.keymap.set("n", "<Space>", function()
    if not set_fold_under_cursor("toggle") then
      activate_cursor_item(true)
    end
  end, { buffer = buf, silent = true })

  vim.keymap.set("n", "<Right>", function()
    if not set_fold_under_cursor("open") then
      activate_cursor_item(true)
    end
  end, opts)

  vim.keymap.set("n", "<Left>", function()
    set_fold_under_cursor("close")
  end, opts)

  vim.keymap.set("n", "o", function() set_fold_under_cursor("toggle") end, opts)
  vim.keymap.set("n", "za", function() set_fold_under_cursor("toggle") end, opts)
  vim.keymap.set("n", "zo", function() set_fold_under_cursor("open") end, opts)
  vim.keymap.set("n", "zc", function() set_fold_under_cursor("close") end, opts)

  vim.keymap.set("n", "<LeftRelease>", function()
    vim.schedule(function()
      if ui.win and vim.api.nvim_win_is_valid(ui.win) and vim.api.nvim_get_current_win() == ui.win then
        local item = item_under_cursor()
        local col = vim.api.nvim_win_get_cursor(ui.win)[2]
        if item and item.kind == "space_task" and col <= 4 then
          set_fold_under_cursor("toggle")
        else
          activate_cursor_item(false)
        end
      end
    end)
  end, opts)

  vim.keymap.set("n", "<2-LeftMouse>", function()
    vim.schedule(function()
      if not (ui.win and vim.api.nvim_win_is_valid(ui.win) and vim.api.nvim_get_current_win() == ui.win) then
        return
      end
      local item = item_under_cursor()
      if item and item.kind == "claim" then
        vim.api.nvim_feedkeys("x", "m", false)
      else
        activate_cursor_item(true)
      end
    end)
  end, opts)

  vim.keymap.set("n", "1", function() M.switch_mode("board") end, opts)
  vim.keymap.set("n", "2", function() M.switch_mode("files") end, opts)
  vim.keymap.set("n", "3", function() M.switch_mode("diff") end, opts)
  vim.keymap.set("n", "f", function() M.switch_mode("files", true) end, opts)
  vim.keymap.set("n", "F", function()
    local ok_b, orbit = pcall(require, "orbit")
    if ok_b then
      orbit.grep_files()
    end
  end, opts)

  vim.keymap.set("n", "s", function()
    local item = item_under_cursor()
    local t = (item and item.kind == "task") and item.task or M.get_selected_task()
    M.open_stage_for_task(t)
  end, opts)

  vim.keymap.set("n", "d", function()
    local item = item_under_cursor()
    local t = (item and (item.kind == "task" or item.kind == "space_task")) and item.task or M.get_selected_task()
    if t then
      ui.selected_task = t.task
      chrome.ensure_tab(t.task)
      M.render()
    end
    M.open_diff_for_task(t, "auto")
  end, opts)

  vim.keymap.set("n", "g", function()
    local item = item_under_cursor()
    local t = (item and (item.kind == "task" or item.kind == "space_task")) and item.task or M.get_selected_task()
    M.pick_diff_scope(t)
  end, opts)

  vim.keymap.set("n", "H", function()
    local item = item_under_cursor()
    local t = (item and (item.kind == "task" or item.kind == "space_task")) and item.task or M.get_selected_task()
    M.open_diff_for_task(t, "history")
  end, opts)

  vim.keymap.set("n", "l", function()
    local item = item_under_cursor()
    local t = (item and item.kind == "task") and item.task or M.get_selected_task()
    M.toggle_log_split(t)
  end, opts)

  vim.keymap.set("n", "p", function()
    local item = item_under_cursor()
    local t = (item and item.kind == "task") and item.task or M.get_selected_task()
    M.copy_pickup_prompt(t)
  end, opts)

  vim.keymap.set("n", "h", function()
    local item = item_under_cursor()
    local t = (item and item.kind == "task") and item.task or M.get_selected_task()
    M.open_handoff_for_task(t)
  end, opts)

  vim.keymap.set("n", "D", function()
    local item = item_under_cursor()
    local t = (item and item.kind == "task") and item.task or M.get_selected_task()
    M.open_decide_for_task(t)
  end, opts)

  vim.keymap.set("n", "S", function()
    local item = item_under_cursor()
    local t = (item and item.kind == "task") and item.task or M.get_selected_task()
    M.prompt_state_change(t)
  end, opts)

  vim.keymap.set("n", "x", function()
    if coord.is_readonly() then
      vim.notify("orbit-ui is in --readonly mode", vim.log.levels.WARN)
      return
    end
    local item = item_under_cursor()
    if not item or item.kind ~= "claim" then
      vim.notify("orbit: move cursor onto a claim row under CLAIMS to release", vim.log.levels.INFO)
      return
    end
    local c = item.claim
    local prompt = string.format(
      "Confirm job is stopped and release claim %s?\nTask: %s | Session: %s\nResources: %s | Job: %s",
      (c.claim or ""):sub(1, 8), c.task, c.session, table.concat(c.resources or {}, ", "), c.job or "-"
    )
    local choice = vim.fn.confirm(prompt, "&Cancel\n&Release", 1)
    if choice == 2 then
      coord.release_claim(ui.root, c, function(res)
        handle_mutation_result(res, "released claim " .. (c.claim or ""):sub(1, 8))
      end)
    end
  end, opts)

  vim.keymap.set("n", "a", function()
    ui.attention_only = not ui.attention_only
    M.render()
  end, opts)

  vim.keymap.set("n", "c", function()
    ui.closed_expanded = not ui.closed_expanded
    M.render()
  end, opts)

  vim.keymap.set("n", "C", function()
    ui.claims_expanded = not ui.claims_expanded
    M.render()
  end, opts)

  vim.keymap.set("n", "r", function()
    M.refresh()
  end, opts)

  vim.keymap.set("n", "?", function()
    M.open_help()
  end, opts)

  local quit_key = (bcfg.get().keymaps and bcfg.get().keymaps.quit) or "q"
  vim.keymap.set("n", quit_key, function()
    if ui.is_float then
      close_float_rail_if_open()
    else
      M.quit_all()
    end
  end, opts)
  if quit_key ~= "q" then
    vim.keymap.set("n", "q", function()
      if ui.is_float then
        close_float_rail_if_open()
      else
        M.quit_all()
      end
    end, opts)
  end

  vim.keymap.set("n", "Q", function()
    M.quit_all()
  end, opts)

  vim.keymap.set("n", "<Esc>", function()
    if ui.is_float then
      close_float_rail_if_open()
    end
  end, opts)
end

local function ensure_sidebar_buf()
  if not ui.buf or not vim.api.nvim_buf_is_valid(ui.buf) then
    ui.buf = vim.api.nvim_create_buf(false, true)
    vim.bo[ui.buf].buftype = "nofile"
    vim.bo[ui.buf].bufhidden = "hide"
    vim.bo[ui.buf].swapfile = false
    vim.bo[ui.buf].filetype = "orbit_sidebar"
    vim.bo[ui.buf].modifiable = false
    bind_keymaps(ui.buf)
  end
  return ui.buf
end

local function configure_rail_win(win)
  vim.wo[win].winfixwidth = true
  vim.wo[win].number = false
  vim.wo[win].relativenumber = false
  vim.wo[win].signcolumn = "no"
  vim.wo[win].wrap = false
  vim.wo[win].cursorline = true
  vim.wo[win].winbar = ""
end

local function open_docked_rail(width)
  local buf = ensure_sidebar_buf()
  vim.cmd("topleft vsplit")
  ui.win = vim.api.nvim_get_current_win()
  ui.is_float = false
  vim.api.nvim_win_set_buf(ui.win, buf)
  vim.api.nvim_win_set_width(ui.win, width)
  configure_rail_win(ui.win)
end

local function open_float_rail()
  local buf = ensure_sidebar_buf()
  local width = math.min(34, math.max(24, vim.o.columns - 4))
  local height = math.max(12, vim.o.lines - 5)
  ui.win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = 1,
    col = 1,
    style = "minimal",
    border = "rounded",
    title = " Orbit Rail ",
    title_pos = "left",
    footer = " <Esc>/q hide · <CR> open ",
    footer_pos = "right",
  })
  ui.is_float = true
  configure_rail_win(ui.win)
  M.render()
  sync_spinner()
end

function M.toggle_rail()
  if ui.win and vim.api.nvim_win_is_valid(ui.win) then
    pcall(vim.api.nvim_win_close, ui.win, true)
    ui.win = nil
    ui.is_float = false
    stop_spinner()
    return
  end
  local w = M.sidebar_width()
  if w > 0 then
    open_docked_rail(w)
    M.render()
    sync_spinner()
  else
    open_float_rail()
  end
end

function M.open(root, initial_task)
  M.setup_highlights()
  ui.root = root
  ui.initial_loaded = false
  ui.closed_expanded = (bcfg.get().ui and bcfg.get().ui.closed_expanded == true) or false
  ui.initial_task_arg = (initial_task and initial_task ~= "") and initial_task or nil
  if initial_task and initial_task ~= "" then
    ui.selected_task = initial_task
  end

  if ui.win and vim.api.nvim_win_is_valid(ui.win) then
    vim.api.nvim_set_current_win(ui.win)
    M.refresh()
    return
  end

  ensure_sidebar_buf()
  local w = M.sidebar_width()
  if w > 0 then
    open_docked_rail(w)
  else
    -- Narrow terminal (<90 cols): keep full-width right workspace; user can toggle float via <Space>b
    ui.win = nil
    ui.is_float = false
    apply_right_winbar(vim.api.nvim_get_current_win())
  end

  ui.resize_augroup = vim.api.nvim_create_augroup("OrbitSidebarResize", { clear = true })
  vim.api.nvim_create_autocmd("VimResized", {
    group = ui.resize_augroup,
    callback = function()
      local nw = M.sidebar_width()
      if nw == 0 then
        if ui.win and vim.api.nvim_win_is_valid(ui.win) and not ui.is_float then
          pcall(vim.api.nvim_win_close, ui.win, true)
          ui.win = nil
          stop_spinner()
        end
      else
        if ui.win and vim.api.nvim_win_is_valid(ui.win) and not ui.is_float then
          vim.api.nvim_win_set_width(ui.win, nw)
          M.render()
        end
      end
    end,
  })

  watch.start(root, function()
    M.refresh()
  end)
  M.refresh()
end

function M.quit_all()
  watch.stop()
  stop_spinner()
  if ui.resize_augroup then
    pcall(vim.api.nvim_del_augroup_by_id, ui.resize_augroup)
    ui.resize_augroup = nil
  end
  if ui.help_win and vim.api.nvim_win_is_valid(ui.help_win) then
    pcall(vim.api.nvim_win_close, ui.help_win, true)
    ui.help_win = nil
  end
  if ui.log_win and vim.api.nvim_win_is_valid(ui.log_win) then
    pcall(vim.api.nvim_win_close, ui.log_win, true)
    ui.log_win = nil
  end
  if vim.env.ORBIT_STANDALONE == "1" then
    local has_dirty = false
    for _, b in ipairs(vim.api.nvim_list_bufs()) do
      if vim.api.nvim_buf_is_loaded(b) and vim.bo[b].buftype == "" and vim.bo[b].modified then
        has_dirty = true
        break
      end
    end
    if not has_dirty then
      pcall(vim.cmd, "qa!")
      return
    end
    local choice = vim.fn.confirm("Unsaved file changes. Quit?", "&Cancel\n&Save all & quit\n&Discard & quit", 1)
    if choice == 2 then
      pcall(vim.cmd, "wqa")
    elseif choice == 3 then
      pcall(vim.cmd, "qa!")
    end
    return
  end
  if ui.win and vim.api.nvim_win_is_valid(ui.win) then
    pcall(vim.api.nvim_win_close, ui.win, true)
  end
  ui.win = nil
  ui.is_float = false
end

function M.close()
  M.quit_all()
end

function M.focus()
  if ui.win and vim.api.nvim_win_is_valid(ui.win) then
    vim.api.nvim_set_current_win(ui.win)
  elseif M.sidebar_width() == 0 then
    open_float_rail()
  end
end

function M.toggle_focus()
  if ui.win and vim.api.nvim_win_is_valid(ui.win) then
    if vim.api.nvim_get_current_win() == ui.win then
      if ui.is_float then
        close_float_rail_if_open()
      end
      local rwin = ensure_right_win()
      if rwin and vim.api.nvim_win_is_valid(rwin) then
        vim.api.nvim_set_current_win(rwin)
      end
    else
      vim.api.nvim_set_current_win(ui.win)
    end
  else
    M.toggle_rail()
  end
end

return M
