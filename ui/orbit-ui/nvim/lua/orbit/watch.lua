-- GPFS/NFS-safe mtime polling (libuv fs_stat) and runs/*.log auto-tailing.

local M = {}

local uv = vim.uv or vim.loop

local state = {
  timer = nil,
  root = nil,
  last_sig = nil,
  on_change = nil,
  paused = false,
  augroup = nil,
  log_timers = {},
}

local function stat_token(path)
  local st = uv.fs_stat(path)
  if not st then
    return "-"
  end
  local sec = st.mtime and st.mtime.sec or 0
  local nsec = st.mtime and st.mtime.nsec or 0
  return string.format("%d.%d:%d", sec, nsec, st.size or 0)
end

--- Compute a cheap filesystem mtime signature covering ORBIT.md, shared/README.md,
--- tasks/ directory mtime (catches new/removed tasks), and every tasks/*/state.md.
function M.compute_signature(root)
  local parts = {
    "cw:" .. stat_token(root .. "/ORBIT.md"),
    "sh:" .. stat_token(root .. "/.orbit/shared/README.md"),
    "td:" .. stat_token(root .. "/.orbit/tasks"),
  }
  local tasks_dir = root .. "/.orbit/tasks"
  local handle = uv.fs_scandir(tasks_dir)
  if handle then
    local names = {}
    while true do
      local name, ftype = uv.fs_scandir_next(handle)
      if not name then
        break
      end
      if ftype == "directory" or ftype == nil then
        table.insert(names, name)
      end
    end
    table.sort(names)
    for _, name in ipairs(names) do
      local tdir = tasks_dir .. "/" .. name
      local dtok = stat_token(tdir)
      if dtok ~= "-" then
        table.insert(parts, name .. "/d:" .. dtok)
      end
      local board = tdir .. "/state.md"
      local tok = stat_token(board)
      if tok ~= "-" then
        table.insert(parts, name .. ":" .. tok)
      end
      local stok = stat_token(tdir .. "/stages")
      if stok ~= "-" then
        table.insert(parts, name .. "/st:" .. stok)
      end
    end
  end
  return table.concat(parts, "|")
end

function M.stop()
  if state.timer then
    pcall(function()
      state.timer:stop()
      state.timer:close()
    end)
    state.timer = nil
  end
  if state.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, state.augroup)
    state.augroup = nil
  end
  for buf, t in pairs(state.log_timers) do
    pcall(function()
      t:stop()
      t:close()
    end)
    state.log_timers[buf] = nil
  end
  state.paused = false
end

function M.check_now()
  if not state.root or not state.on_change then
    return false
  end
  local sig = M.compute_signature(state.root)
  if state.last_sig ~= nil and sig ~= state.last_sig then
    state.last_sig = sig
    state.on_change(sig)
    return true
  end
  state.last_sig = sig
  return false
end

function M.start(root, on_change, interval_ms)
  M.stop()
  state.root = root
  state.on_change = on_change
  state.last_sig = M.compute_signature(root)
  state.paused = false

  local timer = uv.new_timer()
  state.timer = timer
  local ms = interval_ms or 2500
  timer:start(ms, ms, vim.schedule_wrap(function()
    if state.paused then
      return
    end
    M.check_now()
  end))

  state.augroup = vim.api.nvim_create_augroup("OrbitWatchFocus", { clear = true })
  vim.api.nvim_create_autocmd("FocusLost", {
    group = state.augroup,
    callback = function()
      state.paused = true
    end,
  })
  vim.api.nvim_create_autocmd("FocusGained", {
    group = state.augroup,
    callback = function()
      state.paused = false
      M.check_now()
    end,
  })
  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = state.augroup,
    callback = function()
      M.stop()
    end,
  })
end

--- Attach auto-tailing (`checktime` + auto-scroll when cursor is on last line) to a runs/ log buffer.
function M.attach_log_tail(buf, win, interval_ms)
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  if state.log_timers[buf] then
    return
  end
  vim.bo[buf].autoread = true
  local t = uv.new_timer()
  state.log_timers[buf] = t
  local ms = interval_ms or 1500
  t:start(ms, ms, vim.schedule_wrap(function()
    if not vim.api.nvim_buf_is_valid(buf) then
      pcall(function()
        t:stop()
        t:close()
      end)
      state.log_timers[buf] = nil
      return
    end
    local at_end = false
    if win and vim.api.nvim_win_is_valid(win) and vim.api.nvim_win_get_buf(win) == buf then
      local cur = vim.api.nvim_win_get_cursor(win)[1]
      local total = vim.api.nvim_buf_line_count(buf)
      at_end = cur >= total
    end
    pcall(vim.cmd, "silent! checktime " .. buf)
    if at_end and win and vim.api.nvim_win_is_valid(win) and vim.api.nvim_win_get_buf(win) == buf then
      local new_total = vim.api.nvim_buf_line_count(buf)
      pcall(vim.api.nvim_win_set_cursor, win, { new_total, 0 })
    end
  end))
end

return M
