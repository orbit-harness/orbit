-- Async & sync coord.py JSON bridge, workspace validation, and CAS-safe mutation runner.

local M = {}

M.EXPECTED_SCHEMA_VERSION = 1

local state = {
  repo_dir = nil,
  is_fetching = false,
}

function M.configure(opts)
  opts = opts or {}
  if opts.repo_dir then
    state.repo_dir = opts.repo_dir
  end
end

function M.is_readonly()
  if vim.env.ORBIT_READONLY == "1" then
    return true
  elseif vim.env.ORBIT_READONLY == "0" then
    return false
  end
  local ok, bcfg = pcall(require, "orbit.config")
  return ok and bcfg.get().launch.readonly == true or false
end

function M.coord_script(root)
  if vim.env.ORBIT_COORD_SCRIPT and vim.env.ORBIT_COORD_SCRIPT ~= "" then
    return vim.env.ORBIT_COORD_SCRIPT
  end
  if root then
    local local_script = root .. "/.orbit/tools/coord.py"
    if vim.uv.fs_stat(local_script) then
      return local_script
    end
  end
  if state.repo_dir then
    local bundled = state.repo_dir .. "/orbit/tools/coord.py"
    if vim.uv.fs_stat(bundled) then
      return bundled
    end
  end
  return nil
end

function M.resolve_root(explicit_root)
  if explicit_root and explicit_root ~= "" then
    return vim.fs.normalize(vim.fn.fnamemodify(explicit_root, ":p")):gsub("/$", "")
  end
  if vim.env.ORBIT_TARGET_ROOT and vim.env.ORBIT_TARGET_ROOT ~= "" then
    return vim.fs.normalize(vim.fn.fnamemodify(vim.env.ORBIT_TARGET_ROOT, ":p")):gsub("/$", "")
  end
  local cwd = vim.fn.getcwd()
  local res = vim.system(
    { "git", "-C", cwd, "rev-parse", "--path-format=absolute", "--git-common-dir" },
    { text = true }
  ):wait()
  if res.code == 0 and res.stdout then
    local common = vim.trim(res.stdout)
    if vim.fn.fnamemodify(common, ":t") == ".git" then
      return vim.fs.normalize(vim.fn.fnamemodify(common, ":h")):gsub("/$", "")
    end
  end
  return vim.fs.normalize(cwd):gsub("/$", "")
end

--- Defensively resolve `- Workspace:` from state.md into a valid Git directory.
function M.resolve_workspace(root, raw_workspace)
  local norm_root = vim.fs.normalize(root):gsub("/$", "")
  local raw = vim.trim(raw_workspace or "")
  if raw == "" or raw == "(current workspace)" or raw == "-" then
    return { path = norm_root, is_worktree = false, warning = nil }
  end
  -- Strip surrounding backticks and trailing parenthetical notes like " (branch task/x)"
  local cleaned = raw:gsub("^`+", ""):gsub("`+$", "")
  cleaned = vim.trim(cleaned:gsub("%s+%b()$", ""))
  if cleaned == "" or cleaned == "(current workspace)" then
    return { path = norm_root, is_worktree = false, warning = nil }
  end
  local candidate = cleaned
  if not candidate:match("^/") and not candidate:match("^~") then
    candidate = norm_root .. "/" .. candidate
  else
    candidate = vim.fn.expand(candidate)
  end
  candidate = vim.fs.normalize(vim.fn.fnamemodify(candidate, ":p")):gsub("/$", "")
  local st = vim.uv.fs_stat(candidate)
  if not st or st.type ~= "directory" then
    return {
      path = norm_root,
      is_worktree = false,
      warning = "workspace directory missing (" .. raw .. "); using repo root",
    }
  end
  if not vim.uv.fs_stat(candidate .. "/.git") then
    return {
      path = norm_root,
      is_worktree = false,
      warning = "workspace is not a Git checkout (" .. raw .. "); using repo root",
    }
  end
  return {
    path = candidate,
    is_worktree = candidate ~= norm_root,
    warning = nil,
  }
end

function M.normalize_entry_text(lines)
  local parts = {}
  for _, line in ipairs(lines or {}) do
    local trimmed = vim.trim(line)
    if trimmed ~= "" then
      table.insert(parts, trimmed)
    end
  end
  local text = table.concat(parts, " ")
  if text == "" then
    return nil, "message cannot be empty"
  end
  if #text > 1024 then
    return nil, string.format("message exceeds 1024 characters (%d/1024)", #text)
  end
  return text, nil
end

local function parse_stage_key(raw)
  local clean = vim.trim(tostring(raw or "")):gsub("`", ""):lower()
  clean = clean:gsub("\\", "/")
  clean = clean:gsub("^.*/", "")
  clean = clean:gsub("%.md$", "")
  if clean == "" or clean == "single_stage" then
    return nil, clean
  end
  local num, slug = clean:match("^stage[_-]?(%d+)[_-]?(.*)$")
  if not num then
    num, slug = clean:match("^(%d+)[_-]?(.*)$")
  end
  if not num then
    return nil, clean
  end
  slug = (slug or ""):gsub("%-", "_"):gsub("^_+", ""):gsub("_+$", "")
  return { num = tonumber(num), slug = slug }, clean
end

--- Return true when a Stage board value matches a stages/*.md filename.
--- Supports exact stems (`02_foo`), paths (`stages/02_foo.md`), and common
--- `stage_N_slug` / `stage_N` variants matching `0N_slug.md`.
function M.stage_matches(active_stage_raw, filename)
  if not active_stage_raw or not filename then
    return false
  end
  local a_key, a_clean = parse_stage_key(active_stage_raw)
  if a_clean == "" or a_clean == "single_stage" then
    return false
  end
  local f_key, f_clean = parse_stage_key(filename)
  if a_clean == f_clean then
    return true
  end
  if a_key and f_key and a_key.num == f_key.num then
    return a_key.slug == "" or a_key.slug == f_key.slug
  end
  return false
end

--- Resolve active Stage value to a concrete filename under .orbit/tasks/<id>/stages/.
function M.resolve_stage_file(root, task_id, active_stage_raw)
  if not root or not task_id or not active_stage_raw then
    return nil
  end
  local _, clean = parse_stage_key(active_stage_raw)
  if clean == "" or clean == "single_stage" then
    return nil
  end
  local stages_dir = root .. "/.orbit/tasks/" .. task_id .. "/stages"
  local direct = stages_dir .. "/" .. clean .. ".md"
  local st = vim.uv.fs_stat(direct)
  if st and st.type == "file" then
    return clean .. ".md", direct
  end
  local h = vim.uv.fs_scandir(stages_dir)
  if not h then
    return nil
  end
  local files = {}
  while true do
    local name, ftype = vim.uv.fs_scandir_next(h)
    if not name then
      break
    end
    if name:sub(1, 1) ~= "." and name:match("%.md$") and (ftype == "file" or ftype == nil) then
      local fst = vim.uv.fs_stat(stages_dir .. "/" .. name)
      if fst and fst.type == "file" then
        table.insert(files, name)
      end
    end
  end
  table.sort(files)
  local matches = {}
  for _, fname in ipairs(files) do
    if M.stage_matches(active_stage_raw, fname) then
      table.insert(matches, fname)
    end
  end
  if #matches == 1 then
    return matches[1], stages_dir .. "/" .. matches[1]
  end
  return nil
end

function M.build_pickup_prompt(task_item, root)
  if not task_item or not task_item.task then
    return ""
  end
  local tid = task_item.task
  local board = ".orbit/tasks/" .. tid .. "/state.md"
  local stage = vim.trim((task_item.stage or ""):gsub("`", ""))
  local stage_part = ""
  if stage ~= "" and stage:lower() ~= "single_stage" then
    local resolved_fname = root and M.resolve_stage_file(root, tid, stage) or nil
    if resolved_fname then
      stage_part = " and .orbit/tasks/" .. tid .. "/stages/" .. resolved_fname
    elseif stage:match("^%d%d_[a-z0-9][a-z0-9_-]*$") then
      stage_part = " and .orbit/tasks/" .. tid .. "/stages/" .. stage .. ".md"
    end
  end
  local rev = (task_item.board_revision or ""):sub(1, 12)
  local rev_part = rev ~= "" and (" (rev=" .. rev .. ")") or ""
  local nxt = vim.trim(task_item.next or "")
  if nxt == "" then
    nxt = "continue task"
  end
  return string.format("Work on task %s: read ORBIT.md and %s%s%s, then pick up Next (%s).", tid, board, stage_part, rev_part, nxt)
end

function M.parse_status_payload(json_str)
  local ok, data = pcall(vim.json.decode, json_str)
  if not ok or type(data) ~= "table" then
    return nil, "invalid JSON from coord.py status"
  end
  local warnings = {}
  local sv = data.schema_version
  if sv == nil then
    table.insert(warnings, "coord.py status omitted schema_version (legacy v0.1.0 helper)")
  elseif sv ~= M.EXPECTED_SCHEMA_VERSION then
    table.insert(warnings, string.format("coord.py schema_version=%s (expected %d)", tostring(sv), M.EXPECTED_SCHEMA_VERSION))
  end

  local claims = data.claims or {}
  local stale_by_task = {}
  for _, c in ipairs(claims) do
    if c.stale_hints and #c.stale_hints > 0 then
      stale_by_task[c.task] = true
    end
  end

  local attention, active, closed = {}, {}, {}
  for _, t in ipairs(data.tasks or {}) do
    local st = vim.trim(t.state or ""):lower()
    if st == "done" or st == "cancelled" or st == "archived" or t.archived_only then
      table.insert(closed, t)
    else
      local holder = vim.trim((t.mode == "solo" and t.owner or t.planner) or "")
      local is_unassigned = holder == "" or holder:lower() == "(unassigned)"
      local reasons = {}
      if st == "blocked" or st == "review" then
        table.insert(reasons, st)
      end
      if is_unassigned then
        table.insert(reasons, "unassigned")
      end
      if stale_by_task[t.task] then
        table.insert(reasons, "stale claim")
      end
      t.attention_reasons = reasons
      if #reasons > 0 then
        table.insert(attention, t)
      else
        table.insert(active, t)
      end
    end
  end

  return {
    schema_version = sv,
    root = data.root,
    attention = attention,
    active = active,
    closed = closed,
    all_tasks = data.tasks or {},
    claims = claims,
    unreadable_tasks = data.unreadable_tasks or {},
    warnings = warnings,
  }, nil
end

local function classify_error(code, stderr_text)
  local payload = {}
  if stderr_text and stderr_text ~= "" then
    local ok, decoded = pcall(vim.json.decode, stderr_text)
    if ok and type(decoded) == "table" then
      payload = decoded
    end
  end
  local kind = "error"
  if code == 3 then
    kind = payload.code or "cas_conflict"
  elseif code == 4 then
    kind = "lock_busy"
  elseif code == 2 then
    kind = payload.code or "validation_error"
  end
  return {
    ok = false,
    exit_code = code,
    kind = kind,
    error = payload.error or vim.trim(stderr_text or ("coord.py exited with code " .. tostring(code))),
    details = payload,
  }
end

function M.fetch_status_sync(root)
  local script = M.coord_script(root)
  if not script then
    return nil, "coord.py not found"
  end
  local res = vim.system(
    { "python3", script, "--root", root, "status", "--all", "--format", "json" },
    { text = true }
  ):wait()
  if res.code ~= 0 then
    local err = classify_error(res.code, res.stderr)
    return nil, err.error
  end
  return M.parse_status_payload(res.stdout or "")
end

function M.fetch_status(root, cb)
  if state.is_fetching then
    return false
  end
  local script = M.coord_script(root)
  if not script then
    vim.schedule(function()
      cb(nil, "coord.py not found")
    end)
    return false
  end
  state.is_fetching = true
  vim.system(
    { "python3", script, "--root", root, "status", "--all", "--format", "json" },
    { text = true },
    function(res)
      state.is_fetching = false
      vim.schedule(function()
        if res.code ~= 0 then
          local err = classify_error(res.code, res.stderr)
          cb(nil, err.error)
          return
        end
        local parsed, perr = M.parse_status_payload(res.stdout or "")
        cb(parsed, perr)
      end)
    end
  )
  return true
end

function M.fetch_task_sync(root, task_id)
  local script = M.coord_script(root)
  if not script then
    return nil, "coord.py not found"
  end
  local res = vim.system(
    { "python3", script, "--root", root, "status", "--task", task_id, "--format", "json" },
    { text = true }
  ):wait()
  if res.code ~= 0 then
    local err = classify_error(res.code, res.stderr)
    return nil, err.error
  end
  local ok, data = pcall(vim.json.decode, res.stdout or "")
  if not ok or type(data) ~= "table" then
    return nil, "invalid JSON from coord.py status --task"
  end
  return data, nil
end

function M.run_mutation_sync(root, args, stdin_text)
  if M.is_readonly() then
    return { ok = false, exit_code = 2, kind = "readonly", error = "orbit-ui is in --readonly mode" }
  end
  local script = M.coord_script(root)
  if not script then
    return { ok = false, exit_code = 2, kind = "missing_script", error = "coord.py not found" }
  end
  local cmd = { "python3", script, "--root", root }
  vim.list_extend(cmd, args)
  local sys_opts = { text = true }
  if stdin_text ~= nil then
    sys_opts.stdin = stdin_text
  end
  local res = vim.system(cmd, sys_opts):wait()
  if res.code ~= 0 then
    return classify_error(res.code, res.stderr)
  end
  local ok, decoded = pcall(vim.json.decode, res.stdout or "{}")
  return { ok = true, exit_code = 0, data = ok and decoded or {} }
end

function M.run_mutation(root, args, stdin_text, cb)
  if M.is_readonly() then
    vim.schedule(function()
      cb({ ok = false, exit_code = 2, kind = "readonly", error = "orbit-ui is in --readonly mode" })
    end)
    return
  end
  local script = M.coord_script(root)
  if not script then
    vim.schedule(function()
      cb({ ok = false, exit_code = 2, kind = "missing_script", error = "coord.py not found" })
    end)
    return
  end
  local cmd = { "python3", script, "--root", root }
  vim.list_extend(cmd, args)
  local sys_opts = { text = true }
  if stdin_text ~= nil then
    sys_opts.stdin = stdin_text
  end
  vim.system(cmd, sys_opts, function(res)
    vim.schedule(function()
      if res.code ~= 0 then
        cb(classify_error(res.code, res.stderr))
        return
      end
      local ok, decoded = pcall(vim.json.decode, res.stdout or "{}")
      cb({ ok = true, exit_code = 0, data = ok and decoded or {} })
    end)
  end)
end

function M.handoff(root, opts, cb)
  local args = {
    "handoff",
    "--task", opts.task,
    "--by", opts.by or "user/orbit-ui",
    "--msg-file", "-",
  }
  if opts.expected and opts.expected ~= "" then
    vim.list_extend(args, { "--expected", opts.expected })
  end
  if opts.state and opts.state ~= "" then
    vim.list_extend(args, { "--state", opts.state })
  end
  if opts.next_action and opts.next_action ~= "" then
    vim.list_extend(args, { "--next", opts.next_action })
  end
  if cb then
    M.run_mutation(root, args, opts.msg, cb)
  else
    return M.run_mutation_sync(root, args, opts.msg)
  end
end

function M.decide(root, opts, cb)
  local args = {
    "decide",
    "--task", opts.task,
    "--by", opts.by or "user/orbit-ui",
    "--msg-file", "-",
  }
  if opts.expected and opts.expected ~= "" then
    vim.list_extend(args, { "--expected", opts.expected })
  end
  if cb then
    M.run_mutation(root, args, opts.msg, cb)
  else
    return M.run_mutation_sync(root, args, opts.msg)
  end
end

function M.release_claim(root, claim, cb)
  local args = {
    "release",
    "--task", claim.task,
    "--session", claim.session,
    "--claim", claim.claim,
  }
  if cb then
    M.run_mutation(root, args, nil, cb)
  else
    return M.run_mutation_sync(root, args, nil)
  end
end

return M
