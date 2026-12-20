-- Global configuration loader (~/.config/orbit/config.toml) and static icon presets
-- for Orbit's isolated Neovim cockpit (orbit-ui). Zero external dependencies.

local M = {}

local DEFAULTS = {
  launch = {
    command = "orbit-ui",
    popup = false,
    popup_width = "92%",
    popup_height = "90%",
    readonly = false,
    no_plugins = false,
    ascii = false,
  },
  ui = {
    icons = "unicode", -- "unicode" | "nerd" | "ascii"
    rail_width = 32,
    closed_expanded = false,
  },
  diff = {
    fold_unchanged = true,
    context_lines = 4,
    history_panel = "left", -- "left" | "bottom"
    default_scope = "auto", -- "auto" | "working" | "unpushed" | "branch" | "history"
    auto_close_files = true, -- <CR> on a file closes left file panel for full-width diff; <Tab> re-opens it
    wrap = true, -- dynamically wrap long lines to fit diff pane width (toggle with w or <Space>w)
  },
  keymaps = {
    quit = "q",
    edit = "e",
    palette = "<C-p>",
    diff_toggle_fold = "z",
  },
}

local ICON_PRESETS = {
  ascii = {
    search = "/",
    down = "v",
    right = ">",
    ptr = "*",
    branch = "`-",
    tee = "|-",
    rule = "-",
    ellip = "...",
    warn = "!",
    dot = "*",
    idle = "o",
    board = "#",
    files = "F",
    changes = "~",
    spaces = ">",
    queue = "@",
    claims = "!",
    file = "-",
    folder = "+",
    stage_active = "*",
    worktree = "wt:",
  },
  unicode = {
    search = "⌕",
    down = "▼",
    right = "▶",
    ptr = "▸",
    branch = "└─",
    tee = "├─",
    rule = "─",
    ellip = "…",
    warn = "!",
    dot = "●",
    idle = "○",
    board = "◫",
    files = "▤",
    changes = "±",
    spaces = "◈",
    queue = "◎",
    claims = "⚿",
    file = "▫",
    folder = "▸",
    stage_active = "◆",
    worktree = "⑂",
  },
  nerd = {
    search = "",
    down = "",
    right = "",
    ptr = "▸",
    branch = "└─",
    tee = "├─",
    rule = "─",
    ellip = "…",
    warn = "",
    dot = "●",
    idle = "○",
    board = "󰕮",
    files = "󰉋",
    changes = "",
    spaces = "󰙅",
    queue = "󰒋",
    claims = "",
    file = "󰈙",
    folder = "󰉋",
    stage_active = "◆",
    worktree = "",
  },
}

local state = {
  loaded = false,
  has_file = false,
  path = nil,
  cfg = nil,
}

local function deepcopy(tbl)
  if type(tbl) ~= "table" then
    return tbl
  end
  local out = {}
  for k, v in pairs(tbl) do
    out[k] = deepcopy(v)
  end
  return out
end

function M.config_path()
  if vim.env.ORBIT_CONFIG_FILE and vim.env.ORBIT_CONFIG_FILE ~= "" then
    return vim.fs.normalize(vim.fn.expand(vim.env.ORBIT_CONFIG_FILE))
  end
  local xdg = vim.env.XDG_CONFIG_HOME
  if xdg and xdg ~= "" then
    return vim.fs.normalize(xdg .. "/orbit/config.toml")
  end
  local home = vim.env.HOME or ""
  return vim.fs.normalize(home .. "/.config/orbit/config.toml")
end

local function strip_inline_comment(val)
  local in_single = false
  local in_double = false
  local escaped = false
  for i = 1, #val do
    local ch = val:sub(i, i)
    if escaped then
      escaped = false
    elseif in_double then
      if ch == "\\" then
        escaped = true
      elseif ch == '"' then
        in_double = false
      end
    elseif in_single then
      if ch == "'" then
        in_single = false
      end
    else
      if ch == '"' then
        in_double = true
      elseif ch == "'" then
        in_single = true
      elseif ch == "#" then
        return vim.trim(val:sub(1, i - 1))
      end
    end
  end
  return vim.trim(val)
end

local function parse_scalar(raw)
  local v = strip_inline_comment(raw)
  if v == "" then
    return nil
  end
  if v == "true" then
    return true
  elseif v == "false" then
    return false
  end
  local dq = v:match('^"(.*)"$')
  if dq ~= nil then
    return dq:gsub('\\"', '"'):gsub("\\\\", "\\")
  end
  local sq = v:match("^'(.*)'$")
  if sq ~= nil then
    return sq
  end
  local num = tonumber(v)
  if num ~= nil then
    return num
  end
  return v
end

local function parse_toml_lines(lines, target)
  local section = nil
  for _, raw_line in ipairs(lines) do
    local line = vim.trim(raw_line)
    if line ~= "" and line:sub(1, 1) ~= "#" then
      local sec = line:match("^%[([A-Za-z0-9_%-]+)%]$")
      if sec then
        section = sec
      else
        local key, val_raw = line:match("^([A-Za-z0-9_%-]+)%s*=%s*(.+)$")
        if key and val_raw and section and type(target[section]) == "table" then
          local parsed = parse_scalar(val_raw)
          if parsed ~= nil then
            target[section][key] = parsed
          end
        end
      end
    end
  end
end

local function sanitize(cfg)
  if cfg.ui.icons ~= "unicode" and cfg.ui.icons ~= "nerd" and cfg.ui.icons ~= "ascii" then
    cfg.ui.icons = "unicode"
  end
  local rw = tonumber(cfg.ui.rail_width)
  if not rw or rw < 20 or rw > 60 then
    cfg.ui.rail_width = 32
  else
    cfg.ui.rail_width = math.floor(rw)
  end

  local cl = tonumber(cfg.diff.context_lines)
  if not cl or cl < 0 or cl > 50 then
    cfg.diff.context_lines = 4
  else
    cfg.diff.context_lines = math.floor(cl)
  end

  if cfg.diff.history_panel ~= "left" and cfg.diff.history_panel ~= "bottom" then
    cfg.diff.history_panel = "left"
  end

  local valid_scopes = { auto = true, working = true, unpushed = true, branch = true, history = true }
  if not valid_scopes[cfg.diff.default_scope] then
    cfg.diff.default_scope = "auto"
  end

  for k, def in pairs(DEFAULTS.keymaps) do
    if type(cfg.keymaps[k]) ~= "string" or vim.trim(cfg.keymaps[k]) == "" then
      cfg.keymaps[k] = def
    end
  end
end

function M.load()
  local cfg = deepcopy(DEFAULTS)
  local path = M.config_path()
  state.path = path
  state.has_file = false

  if path and path ~= "" and vim.uv.fs_stat(path) then
    local ok, lines = pcall(vim.fn.readfile, path)
    if ok and type(lines) == "table" then
      parse_toml_lines(lines, cfg)
      state.has_file = true
    end
  end

  if cfg.launch.ascii == true then
    cfg.ui.icons = "ascii"
  end

  -- CLI / environment overrides take precedence over config.toml
  if vim.env.ORBIT_READONLY == "1" then
    cfg.launch.readonly = true
  elseif vim.env.ORBIT_READONLY == "0" then
    cfg.launch.readonly = false
  end

  if vim.env.ORBIT_NO_PLUGINS == "1" then
    cfg.launch.no_plugins = true
  elseif vim.env.ORBIT_NO_PLUGINS == "0" then
    cfg.launch.no_plugins = false
  end

  if vim.env.ORBIT_ASCII == "1" then
    cfg.launch.ascii = true
    cfg.ui.icons = "ascii"
  elseif vim.env.ORBIT_ICONS and vim.env.ORBIT_ICONS ~= "" then
    cfg.ui.icons = vim.env.ORBIT_ICONS:lower()
  end

  if vim.env.ORBIT_DIFF_FOLD == "0" then
    cfg.diff.fold_unchanged = false
  elseif vim.env.ORBIT_DIFF_FOLD == "1" then
    cfg.diff.fold_unchanged = true
  end

  sanitize(cfg)
  state.cfg = cfg
  state.loaded = true
  return cfg
end

function M.get()
  if not state.loaded or not state.cfg then
    return M.load()
  end
  return state.cfg
end

function M.has_config()
  if not state.loaded then
    M.load()
  end
  return state.has_file
end

function M.icons()
  local cfg = M.get()
  local mode = cfg.ui.icons
  if vim.env.ORBIT_ASCII == "1" then
    mode = "ascii"
  end
  return ICON_PRESETS[mode] or ICON_PRESETS.unicode
end

function M.default_toml_template()
  return [[# Orbit Terminal Cockpit (orbit-ui) global configuration
# Location: ~/.config/orbit/config.toml (all fields optional; CLI flags always override)

[launch]
popup = false            # default to tmux >= 3.2 popup when inside tmux
popup_width = "92%"
popup_height = "90%"
readonly = false         # default to read-only inspection mode
no_plugins = false       # force pure-Lua offline mode
ascii = false            # plain ASCII icons (overrides ui.icons)

[ui]
icons = "unicode"        # "unicode" (zero-font default) | "nerd" | "ascii"
rail_width = 32          # left navigation rail width on >=120-col terminals
closed_expanded = false  # start with Closed tasks collapsed

[diff]
fold_unchanged = true    # fold unchanged lines in M-files (changed hunks + context)
context_lines = 4        # unchanged context lines shown around each diff hunk
history_panel = "left"   # "left" (matches file panel) | "bottom"
default_scope = "auto"   # "auto" | "working" | "unpushed" | "branch" | "history"

[keymaps]
# Optional overrides for core commands (omit or keep defaults for minimal daily UX)
quit = "q"
edit = "e"
palette = "<C-p>"
diff_toggle_fold = "z"
]]
end

return M
