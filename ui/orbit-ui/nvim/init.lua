-- Isolated Neovim 0.10+ entry point for Orbit (NVIM_APPNAME=orbit).
-- Loaded via `NVIM_APPNAME=orbit nvim -u <repo>/ui/orbit-ui/nvim/init.lua` without overriding XDG_CONFIG_HOME.

local init_source = debug.getinfo(1, "S").source
if init_source:sub(1, 1) == "@" then
  init_source = init_source:sub(2)
end
local repo_nvim_dir = vim.fn.fnamemodify(init_source, ":p:h")
local repo_dir = vim.fn.fnamemodify(repo_nvim_dir, ":h:h:h")

vim.opt.rtp:prepend(repo_nvim_dir)

local bcfg = require("orbit.config")
local cfg = bcfg.load()

-- Core ergonomic options
vim.g.mapleader = " "
vim.g.maplocalleader = " "
vim.opt.mouse = "a"
vim.opt.updatetime = 300
vim.opt.timeoutlen = 250
vim.opt.splitright = true
vim.opt.splitbelow = true
vim.opt.number = true
vim.opt.signcolumn = "yes"
vim.opt.wrap = false
vim.opt.hidden = true
vim.opt.autoread = true
vim.opt.fillchars = {
  eob = " ",
  vert = "│",
  diff = (cfg.ui.icons == "ascii") and " " or "╱",
}
vim.opt.diffopt:append({
  "filler",
  "vertical",
  "algorithm:patience",
  "linematch:60",
  "context:" .. tostring(cfg.diff.context_lines or 4),
})
vim.opt.scrolloff = 3
vim.opt.scrollopt = { "ver", "hor" }
vim.opt.mousemodel = "extend"
vim.opt.background = "dark"
vim.opt.showtabline = 2
vim.opt.laststatus = 3
vim.opt.swapfile = false

local colorterm = (vim.env.COLORTERM or ""):lower()
local term_name = (vim.env.TERM or ""):lower()
local in_tmux = (vim.env.TMUX ~= nil and vim.env.TMUX ~= "")
if vim.env.ORBIT_NO_TRUECOLOR ~= "1" and (
  colorterm == "truecolor"
  or colorterm == "24bit"
  or term_name:match("kitty")
  or term_name:match("ghostty")
  or term_name:match("wezterm")
  or term_name:match("alacritty")
  or term_name:match("tmux%-256color")
  or term_name:match("xterm%-256color")
  or (in_tmux and term_name:match("256color"))
) then
  vim.opt.termguicolors = true
end

-- Cohesive dark-series palette (truecolor + 256-color tmux; eliminates harsh white/reverse highlights)
local function apply_dark_palette()
  local palette = {
    StatusLine = { fg = "#c0caf5", bg = "#1f2335", ctermfg = 252, ctermbg = 236, cterm = {} },
    StatusLineNC = { fg = "#8b949e", bg = "#16161e", ctermfg = 246, ctermbg = 234, cterm = {} },
    TabLine = { fg = "#8b949e", bg = "#16161e", ctermfg = 246, ctermbg = 234, cterm = {} },
    TabLineFill = { bg = "#16161e", ctermbg = 234, cterm = {} },
    TabLineSel = { fg = "#c0caf5", bg = "#24283b", ctermfg = 255, ctermbg = 236, bold = true, cterm = { bold = true } },
    WinBar = { fg = "#c0caf5", bg = "#24283b", ctermfg = 252, ctermbg = 237, underline = true, cterm = { underline = true } },
    WinBarNC = { fg = "#8b949e", bg = "#1c1f2e", ctermfg = 246, ctermbg = 235, underline = true, cterm = { underline = true } },
    OrbitHeader = { fg = "#79c0ff", ctermfg = 75, bold = true, cterm = { bold = true } },
    OrbitSection = { fg = "#d2a8ff", ctermfg = 177, bold = true, cterm = { bold = true } },
    OrbitAttention = { fg = "#ff7b72", ctermfg = 203, bold = true, cterm = { bold = true } },
    OrbitStale = { fg = "#ff7b72", ctermfg = 203, bold = true, cterm = { bold = true } },
    OrbitReview = { fg = "#ffd166", ctermfg = 221, bold = true, cterm = { bold = true } },
    OrbitRunning = { fg = "#56d4ff", ctermfg = 81, bold = true, cterm = { bold = true } },
    OrbitReady = { fg = "#7ee787", ctermfg = 114, bold = true, cterm = { bold = true } },
    OrbitTabActive = { fg = "#ffffff", bg = "#2e3c64", ctermfg = 255, ctermbg = 24, bold = true, cterm = { bold = true } },
    OrbitTabInactive = { fg = "#a9b1d6", bg = "#1f2335", ctermfg = 250, ctermbg = 236, cterm = {} },
    OrbitPillActive = { fg = "#1a1b26", bg = "#7aa2f7", ctermfg = 234, ctermbg = 111, bold = true, cterm = { bold = true } },
    OrbitPillInactive = { fg = "#a9b1d6", bg = "#24283b", ctermfg = 250, ctermbg = 236, cterm = {} },
    OrbitEditBadge = { fg = "#1a1b26", bg = "#ffd166", ctermfg = 234, ctermbg = 221, bold = true, cterm = { bold = true } },
    OrbitViewBadge = { fg = "#7ee787", bg = "#1e2b24", ctermfg = 114, ctermbg = 22, bold = true, cterm = { bold = true } },
    OrbitSearchBar = { fg = "#a9b1d6", bg = "#24283b", ctermfg = 250, ctermbg = 236, cterm = {} },
    OrbitSpinner = { fg = "#56d4ff", ctermfg = 81, bold = true, cterm = { bold = true } },
    OrbitAge = { fg = "#8b949e", ctermfg = 245 },
    OrbitMuted = { fg = "#8b949e", ctermfg = 246 },
    OrbitClosed = { fg = "#8b949e", ctermfg = 246 },
    OrbitFieldLabel = { fg = "#79c0ff", ctermfg = 75, bold = true, cterm = { bold = true } },
    OrbitStageValue = { fg = "#d2a8ff", ctermfg = 177, bold = true, cterm = { bold = true } },
    OrbitNextValue = { fg = "#56d4ff", ctermfg = 81, bold = true, cterm = { bold = true } },
    OrbitCurrentFile = { fg = "#ffffff", ctermfg = 255, bold = true, cterm = { bold = true } },
    OrbitHandoffMeta = { fg = "#8b949e", ctermfg = 246 },
    CursorLine = { bg = "#24283b", ctermbg = 236, cterm = {} },
    Visual = { fg = "#c0caf5", bg = "#2e3c64", ctermfg = 255, ctermbg = 24, cterm = {} },
    NormalFloat = { fg = "#c0caf5", bg = "#1a1b26", ctermfg = 252, ctermbg = 235 },
    FloatBorder = { fg = "#565f89", bg = "#1a1b26", ctermfg = 242, ctermbg = 235 },
    FloatTitle = { fg = "#7aa2f7", bg = "#1a1b26", ctermfg = 111, ctermbg = 235, bold = true },
    FloatFooter = { fg = "#8b949e", bg = "#1a1b26", ctermfg = 246, ctermbg = 235 },
    WinSeparator = { fg = "#444c6b", bg = "NONE", ctermfg = 240, ctermbg = "NONE" },
    DiffviewWinSeparator = { fg = "#444c6b", bg = "NONE", ctermfg = 240, ctermbg = "NONE" },
    Pmenu = { fg = "#c0caf5", bg = "#1f2335", ctermfg = 252, ctermbg = 236, cterm = {} },
    PmenuSel = { fg = "#ffffff", bg = "#33467c", ctermfg = 255, ctermbg = 24, bold = true, cterm = { bold = true } },
    RenderMarkdownH1Bg = { fg = "#79c0ff", bg = "#1e2436", ctermfg = 75, ctermbg = 236, bold = true, cterm = { bold = true } },
    RenderMarkdownH2Bg = { fg = "#56d4ff", bg = "#1b2630", ctermfg = 81, ctermbg = 235, bold = true, cterm = { bold = true } },
    RenderMarkdownH3Bg = { fg = "#d2a8ff", bg = "#221f33", ctermfg = 177, ctermbg = 235, bold = true, cterm = { bold = true } },
    RenderMarkdownH4Bg = { fg = "#7ee787", bg = "#1d2524", ctermfg = 114, ctermbg = 235 },
    RenderMarkdownH5Bg = { fg = "#7ee787", bg = "#1d2524", ctermfg = 114, ctermbg = 235 },
    RenderMarkdownH6Bg = { fg = "#7ee787", bg = "#1d2524", ctermfg = 114, ctermbg = 235 },
    RenderMarkdownCode = { fg = "#c0caf5", bg = "#1f2335", ctermfg = 252, ctermbg = 236, cterm = {} },
    RenderMarkdownCodeInline = { fg = "#79c0ff", bg = "#222738", ctermfg = 117, ctermbg = 236, cterm = {} },
    RenderMarkdownTableHead = { fg = "#89b4fa", ctermfg = 111, bold = true, cterm = { bold = true } },
    RenderMarkdownTableRow = { fg = "#a9b1d6", ctermfg = 250 },
    RenderMarkdownTableFill = { bg = "NONE", ctermbg = "NONE" },
    DiffAdd = { bg = "#1c3829", ctermbg = 22, cterm = {} },
    DiffChange = { bg = "#1b2b44", ctermbg = 17, cterm = {} },
    DiffDelete = { bg = "#3e1f26", ctermbg = 52, cterm = {} },
    DiffText = { bg = "#2f5282", ctermbg = 25, bold = true, cterm = { bold = true } },
    DiffviewDiffAdd = { bg = "#1c3829", ctermbg = 22, cterm = {} },
    DiffviewDiffAddAsDelete = { bg = "#3e1f26", ctermbg = 52, cterm = {} },
    DiffviewDiffDelete = { bg = "#3e1f26", ctermbg = 52, cterm = {} },
    DiffviewDiffChange = { bg = "#1b2b44", ctermbg = 17, cterm = {} },
    DiffviewDiffText = { bg = "#2f5282", ctermbg = 25, bold = true, cterm = { bold = true } },
    DiffviewDiffDeleteDim = { fg = "#3b4261", bg = "#151822", ctermfg = 240, ctermbg = 234, cterm = {} },
    Folded = { fg = "#9aa5ce", bg = "#1f2436", ctermfg = 246, ctermbg = 236, italic = true, cterm = {} },
    diffAdded = { fg = "#9ece6a", bg = "#1e3328", ctermfg = 114, ctermbg = 22, cterm = {} },
    diffRemoved = { fg = "#f7768e", bg = "#381f28", ctermfg = 210, ctermbg = 52, cterm = {} },
    diffChanged = { fg = "#7dcfff", bg = "#1f2a40", ctermfg = 117, ctermbg = 236, cterm = {} },
    diffFile = { fg = "#7aa2f7", ctermfg = 111, bold = true, cterm = { bold = true } },
    diffNewFile = { fg = "#9ece6a", ctermfg = 114, bold = true, cterm = { bold = true } },
    diffOldFile = { fg = "#f7768e", ctermfg = 210, bold = true, cterm = { bold = true } },
    diffLine = { fg = "#bb9af7", ctermfg = 141, bold = true, cterm = { bold = true } },
    diffSubname = { fg = "#7dcfff", ctermfg = 117 },
    ["@diff.plus"] = { fg = "#9ece6a", bg = "#1e3328", ctermfg = 114, ctermbg = 22 },
    ["@diff.minus"] = { fg = "#f7768e", bg = "#381f28", ctermfg = 210, ctermbg = 52 },
    ["@diff.delta"] = { fg = "#7dcfff", bg = "#1f2a40", ctermfg = 117, ctermbg = 236 },
  }
  for name, spec in pairs(palette) do
    vim.api.nvim_set_hl(0, name, spec)
  end
end

apply_dark_palette()
local theme_group = vim.api.nvim_create_augroup("OrbitDarkPalette", { clear = true })
vim.api.nvim_create_autocmd({ "ColorScheme", "UIEnter" }, {
  group = theme_group,
  callback = apply_dark_palette,
})
vim.api.nvim_create_autocmd("FileType", {
  group = theme_group,
  pattern = { "markdown", "diff", "DiffviewFiles", "DiffviewFileHistory" },
  callback = function()
    vim.schedule(apply_dark_palette)
  end,
})

-- Native Neovim 0.10+ OSC 52 clipboard over SSH (copy-only; skip in headless mode).
-- IMPORTANT: Never wire osc52.paste() here — on tmux 3.2a / terminals without OSC 52
-- passthrough, osc52.paste() blocks Neovim synchronously for up to 10s waiting for a reply.
if (vim.env.SSH_CONNECTION or vim.env.SSH_TTY) and #vim.api.nvim_list_uis() > 0 then
  local ok_osc, osc52 = pcall(require, "vim.ui.clipboard.osc52")
  if ok_osc then
    local function paste_local()
      return { vim.fn.split(vim.fn.getreg('"'), "\n", 1), vim.fn.getregtype('"') }
    end
    vim.g.clipboard = {
      name = "OSC 52",
      copy = {
        ["+"] = osc52.copy("+"),
        ["*"] = osc52.copy("*"),
      },
      paste = {
        ["+"] = paste_local,
        ["*"] = paste_local,
      },
    }
  end
end

-- Read-only protection on all 4 coord-managed files + runs/** logs (Isolation Boundary #2)
local function is_protected_path(path)
  if not path or path == "" then
    return false
  end
  local norm = vim.fs.normalize(vim.fn.fnamemodify(path, ":p"))
  if norm:match("/ORBIT%.md$") then
    return true
  end
  if norm:match("/%.orbit/shared/README%.md$") then
    return true
  end
  if norm:match("/%.orbit/tasks/README%.md$") then
    return true
  end
  if norm:match("/%.orbit/tasks/[^/]+/state%.md$") then
    return true
  end
  if norm:match("/%.orbit/tasks/[^/]+/runs/.+") then
    return true
  end
  return false
end

local function attach_viewer(buf)
  local ok, orbit = pcall(require, "orbit")
  if ok and type(orbit.attach_viewer_mode) == "function" then
    orbit.attach_viewer_mode(buf)
  else
    vim.schedule(function()
      local ok2, b2 = pcall(require, "orbit")
      if ok2 and vim.api.nvim_buf_is_valid(buf) then
        b2.attach_viewer_mode(buf)
      end
    end)
  end
end

local function enable_soft_wrap(buf, win)
  if win and vim.api.nvim_win_is_valid(win) then
    vim.wo[win].wrap = true
    vim.wo[win].linebreak = true
    vim.wo[win].breakindent = true
    vim.wo[win].breakindentopt = "shift:2"
  end
  local map_opts = { buffer = buf, silent = true }
  vim.keymap.set({ "n", "x" }, "j", "gj", map_opts)
  vim.keymap.set({ "n", "x" }, "k", "gk", map_opts)
  vim.keymap.set({ "n", "x" }, "<Down>", "g<Down>", map_opts)
  vim.keymap.set({ "n", "x" }, "<Up>", "g<Up>", map_opts)
end

local PROSE_FTS = { markdown = true, text = true, log = true, diff = true }

local function in_active_diffview_tab()
  local ok_dv, dv_lib = pcall(require, "diffview.lib")
  if ok_dv and type(dv_lib.get_current_view) == "function" then
    return dv_lib.get_current_view() ~= nil
  end
  return false
end

local function is_diff_win_or_buf(buf, win)
  if win and vim.api.nvim_win_is_valid(win) and vim.wo[win].diff then
    return true
  end
  if buf and vim.api.nvim_buf_is_valid(buf) then
    local ft = vim.bo[buf].filetype
    if ft == "DiffviewFiles" or ft == "DiffviewFileHistory" then
      return false
    end
    local name = vim.api.nvim_buf_get_name(buf)
    if name:match("^diffview://") then
      return true
    end
    if in_active_diffview_tab() then
      if not win or not vim.api.nvim_win_is_valid(win) or vim.api.nvim_win_get_config(win).relative == "" then
        return true
      end
    end
  end
  return false
end

local function apply_diff_window_opts(win, buf)
  if not win or not vim.api.nvim_win_is_valid(win) then
    return
  end
  local cfg = vim.api.nvim_win_get_config(win)
  if cfg.relative ~= "" then
    return
  end
  buf = buf or vim.api.nvim_win_get_buf(win)
  local ft = (buf and vim.api.nvim_buf_is_valid(buf)) and vim.bo[buf].filetype or ""
  if ft == "DiffviewFiles" or ft == "DiffviewFileHistory" then
    return
  end
  local name = (buf and vim.api.nvim_buf_is_valid(buf)) and vim.api.nvim_buf_get_name(buf) or ""
  local is_empty_diff_buf = (name == "diffview://null")
  if not is_empty_diff_buf and name:match("^diffview://") and buf and vim.api.nvim_buf_is_valid(buf) then
    if vim.api.nvim_buf_line_count(buf) == 1 and (vim.api.nvim_buf_get_lines(buf, 0, 1, false)[1] or "") == "" then
      is_empty_diff_buf = true
    end
  end

  local is_single_pane = false
  local ok_dv, dv_lib = pcall(require, "diffview.lib")
  if ok_dv and type(dv_lib.get_current_view) == "function" then
    local view = dv_lib.get_current_view()
    if view and view.cur_layout then
      local ok_d1, d1_mod = pcall(require, "diffview.scene.layouts.diff_1")
      if ok_d1 and d1_mod.Diff1 and view.cur_layout.class == d1_mod.Diff1 then
        is_single_pane = true
      end
    end
  end

  -- Synced dynamic wrapping on both diff panes so long lines adapt to window width
  -- instead of being clipped by the adjacent pane (toggle anytime with w or <Space>w).
  -- Always keep smoothscroll=false in diff panes: smoothscroll introduces per-window
  -- skipcol offsets on wrapped lines that Neovim's scrollbind does not mirror across panes.
  local want_wrap = vim.t.orbit_diff_wrap
  if want_wrap == nil then
    want_wrap = (bcfg.get().diff.wrap ~= false)
  end
  vim.wo[win].wrap = want_wrap
  vim.wo[win].linebreak = want_wrap
  vim.wo[win].breakindent = want_wrap
  vim.wo[win].smoothscroll = false

  if not is_single_pane and not is_empty_diff_buf and (vim.wo[win].diff or in_active_diffview_tab()) then
    local want_fold = vim.t.orbit_diff_fold
    if want_fold == nil then
      want_fold = (bcfg.get().diff.fold_unchanged ~= false)
    end
    vim.wo[win].scrollbind = true
    vim.wo[win].cursorbind = true
    if want_fold then
      vim.wo[win].foldmethod = "diff"
      vim.wo[win].foldenable = true
      vim.wo[win].foldlevel = 0
    else
      vim.wo[win].foldenable = false
    end
  else
    vim.wo[win].foldenable = false
    vim.wo[win].scrollbind = false
    vim.wo[win].cursorbind = false
  end
  vim.wo[win].conceallevel = 0
  vim.wo[win].number = not is_empty_diff_buf
  vim.wo[win].relativenumber = false
  vim.wo[win].signcolumn = "no"
  vim.wo[win].statuscolumn = ""
end

_G.OrbitApplyDiffWindowOpts = apply_diff_window_opts

local function apply_view_margins(buf, win)
  if not win or not vim.api.nvim_win_is_valid(win) then
    return
  end
  local cfg = vim.api.nvim_win_get_config(win)
  if cfg.relative ~= "" then
    return
  end
  local ft = vim.bo[buf].filetype
  if ft == "orbit_sidebar" or ft == "DiffviewFiles" or ft == "DiffviewFileHistory" then
    return
  end
  if is_diff_win_or_buf(buf, win) then
    apply_diff_window_opts(win)
    return
  end
  if PROSE_FTS[ft] and vim.b[buf].orbit_edit_mode ~= true then
    vim.wo[win].number = false
    vim.wo[win].relativenumber = false
    vim.wo[win].signcolumn = "no"
    vim.wo[win].statuscolumn = "  "
  elseif vim.bo[buf].buftype == "" then
    vim.wo[win].number = true
    vim.wo[win].signcolumn = "yes"
    vim.wo[win].statuscolumn = ""
  end
end

local BOARD_DECOR_NS = vim.api.nvim_create_namespace("orbit_board_decor")

local function state_value_hl(val)
  local low = vim.trim((val or ""):gsub("`", ""):gsub("%*", "")):lower()
  if low == "blocked" then
    return "OrbitAttention"
  elseif low == "review" then
    return "OrbitReview"
  elseif low == "running" then
    return "OrbitRunning"
  elseif low == "ready" then
    return "OrbitReady"
  elseif low == "done" or low == "cancelled" then
    return "OrbitClosed"
  end
  return "OrbitFieldLabel"
end

local function decorate_board_buffer(buf)
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  local name = vim.api.nvim_buf_get_name(buf)
  if not name or name == "" then
    return
  end
  local norm = vim.fs.normalize(vim.fn.fnamemodify(name, ":p"))
  if not (norm:match("/%.orbit/tasks/[^/]+/state%.md$") or norm:match("/%.orbit/tasks/[^/]+/history%.md$")) then
    return
  end

  vim.api.nvim_buf_clear_namespace(buf, BOARD_DECOR_NS, 0, -1)
  local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)

  local function mark(lidx, s_col, e_col, hl)
    if s_col < e_col and e_col <= #lines[lidx + 1] then
      pcall(vim.api.nvim_buf_set_extmark, buf, BOARD_DECOR_NS, lidx, s_col, {
        end_col = e_col,
        hl_group = hl,
        priority = 200,
      })
    end
  end

  for i, line in ipairs(lines) do
    local lidx = i - 1
    -- Key-value bullets under ## Current state: - State:, - Stage:, - Next:, - Blocked by / Unblock:
    local label_end, key, rest = line:match("^(%s*%-%s+[%*]*([A-Za-z][A-Za-z /]+)[%*]*:)(.*)$")
    if label_end and key then
      local key_low = vim.trim(key):lower()
      local val_start = #label_end
      local trimmed_rest = vim.trim(rest or "")
      if key_low == "state" or key_low == "status" then
        mark(lidx, 0, val_start, "OrbitFieldLabel")
        if trimmed_rest ~= "" then
          mark(lidx, val_start, #line, state_value_hl(trimmed_rest))
        end
      elseif key_low == "stage" then
        mark(lidx, 0, val_start, "OrbitFieldLabel")
        if trimmed_rest ~= "" then
          mark(lidx, val_start, #line, "OrbitStageValue")
        end
      elseif key_low == "next" then
        mark(lidx, 0, val_start, "OrbitFieldLabel")
        if trimmed_rest ~= "" then
          mark(lidx, val_start, #line, "OrbitNextValue")
        end
      elseif key_low == "blocked by / unblock" or key_low == "blocked by" then
        mark(lidx, 0, val_start, "OrbitFieldLabel")
        if trimmed_rest ~= "" then
          mark(lidx, val_start, #line, "OrbitAttention")
        end
      end
    else
      -- Handoff / Decision entry metadata: - YYYY-MM-DD HH:MM <actor> — ...
      local meta = line:match("^(%s*%-%s+%d%d%d%d%-%d%d%-%d%d%s+%d%d:%d%d%s+.-%s+—)")
      if not meta then
        meta = line:match("^(%s*%-%s+%d%d%d%d%-%d%d%-%d%d%s+%d%d:%d%d%s+.-%s+%-%-)")
      end
      if meta then
        mark(lidx, 0, #meta, "OrbitHandoffMeta")
      end
    end
  end
end

local protect_group = vim.api.nvim_create_augroup("OrbitProtectState", { clear = true })
vim.api.nvim_create_autocmd("SwapExists", {
  group = protect_group,
  callback = function()
    vim.v.swapchoice = "e"
  end,
})
vim.api.nvim_create_autocmd({ "BufReadPost", "BufNewFile", "BufEnter" }, {
  group = protect_group,
  callback = function(ev)
    local buf = ev.buf
    if not buf or not vim.api.nvim_buf_is_valid(buf) then
      return
    end
    local name = vim.api.nvim_buf_get_name(buf)
    if is_protected_path(name) then
      vim.bo[buf].swapfile = false
      vim.bo[buf].modifiable = false
      vim.bo[buf].readonly = true
      vim.b[buf].orbit_protected = true
      if vim.fs.normalize(vim.fn.fnamemodify(name, ":p")):match("/%.orbit/tasks/[^/]+/runs/.+") then
        enable_soft_wrap(buf, vim.api.nvim_get_current_win())
      end
    elseif (bcfg.get().launch.readonly == true or vim.env.ORBIT_READONLY == "1") and vim.bo[buf].buftype == "" then
      vim.bo[buf].swapfile = false
      vim.bo[buf].modifiable = false
      vim.bo[buf].readonly = true
    end
    if vim.bo[buf].buftype == "" and not in_active_diffview_tab() and not name:match("^diffview://") then
      attach_viewer(buf)
    end
  end,
})

local diffview_group = vim.api.nvim_create_augroup("OrbitDiffviewClose", { clear = true })
local function bind_diffview_keys(buf, is_panel)
  local map_opts = { buffer = buf, silent = true, nowait = true }
  local function close_dv()
    local ok, sb = pcall(require, "orbit.sidebar")
    if ok and type(sb.close_diff_and_return_board) == "function" then
      sb.close_diff_and_return_board()
    end
  end
  local function focus_files()
    local ok, actions = pcall(require, "diffview.actions")
    if ok and type(actions.focus_files) == "function" then
      actions.focus_files()
    else
      close_dv()
    end
  end
  vim.keymap.set("n", "q", close_dv, map_opts)
  if is_panel then
    vim.keymap.set("n", "<Esc>", close_dv, map_opts)
  else
    vim.keymap.set("n", "<Esc>", focus_files, map_opts)
    vim.keymap.set("n", "<Tab>", focus_files, map_opts)
  end
  vim.keymap.set("n", "1", function()
    local ok, sb = pcall(require, "orbit.sidebar")
    if ok and type(sb.switch_mode) == "function" then
      sb.switch_mode("board")
    end
  end, map_opts)
  vim.keymap.set("n", "2", function()
    local ok, sb = pcall(require, "orbit.sidebar")
    if ok and type(sb.switch_mode) == "function" then
      sb.switch_mode("files")
    end
  end, map_opts)
  vim.keymap.set("n", "3", function()
    local ok, sb = pcall(require, "orbit.sidebar")
    if ok and type(sb.switch_mode) == "function" then
      sb.switch_mode("diff")
    end
  end, map_opts)
  vim.keymap.set("n", "g", function()
    local ok, sb = pcall(require, "orbit.sidebar")
    if ok and type(sb.pick_diff_scope) == "function" then
      sb.pick_diff_scope()
    end
  end, map_opts)
  vim.keymap.set("n", "H", function()
    local ok, sb = pcall(require, "orbit.sidebar")
    if ok and type(sb.open_diff_for_task) == "function" then
      sb.open_diff_for_task(nil, "history")
    end
  end, map_opts)
end
vim.api.nvim_create_autocmd("FileType", {
  group = diffview_group,
  pattern = { "DiffviewFiles", "DiffviewFileHistory" },
  callback = function(ev)
    bind_diffview_keys(ev.buf, true)
  end,
})
vim.api.nvim_create_autocmd("BufEnter", {
  group = diffview_group,
  callback = function(ev)
    local ft = vim.bo[ev.buf].filetype
    if ft == "DiffviewFiles" or ft == "DiffviewFileHistory" then
      return
    end
    local name = vim.api.nvim_buf_get_name(ev.buf)
    if name:match("^diffview://") then
      bind_diffview_keys(ev.buf, false)
    end
  end,
})

local syncing_scroll = false
vim.api.nvim_create_autocmd("WinScrolled", {
  group = diffview_group,
  callback = function(ev)
    if syncing_scroll then
      return
    end
    local swin = tonumber(ev.match)
    if not swin or not vim.api.nvim_win_is_valid(swin) or not vim.wo[swin].diff then
      return
    end
    local diff_wins = {}
    for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
      if vim.api.nvim_win_is_valid(w) and vim.wo[w].diff then
        table.insert(diff_wins, w)
      end
    end
    if #diff_wins < 2 then
      return
    end
    -- Re-sync peer diff panes on every scroll event (Ctrl-d/Ctrl-u, mouse wheel, actions.scroll_view)
    -- so topline and topfill never drift apart between left and right panes.
    syncing_scroll = true
    pcall(vim.api.nvim_win_call, swin, function()
      pcall(vim.cmd, "syncbind")
    end)
    syncing_scroll = false
  end,
})

local ft_ux_group = vim.api.nvim_create_augroup("OrbitFiletypeUX", { clear = true })
vim.api.nvim_create_autocmd("FileType", {
  group = ft_ux_group,
  pattern = { "markdown", "text", "log", "diff", "lua", "c", "vim" },
  callback = function(ev)
    local ft = ev.match
    local wins = vim.fn.win_findbuf(ev.buf)
    if #wins == 0 then
      wins = { vim.api.nvim_get_current_win() }
    end
    for _, win in ipairs(wins) do
      if is_diff_win_or_buf(ev.buf, win) then
        apply_diff_window_opts(win)
      else
        if ft == "markdown" or ft == "text" or ft == "log" or ft == "diff" then
          enable_soft_wrap(ev.buf, win)
        end
        if ft == "markdown" and vim.api.nvim_win_is_valid(win) then
          vim.wo[win].conceallevel = 2
          vim.wo[win].concealcursor = "nc"
          vim.api.nvim_buf_call(ev.buf, function()
            local ok_rm, rm_api = pcall(require, "render-markdown.api")
            if ok_rm and type(rm_api.buf_enable) == "function" then
              pcall(rm_api.buf_enable)
            end
          end)
        end
        apply_view_margins(ev.buf, win)
      end
    end
    if ft == "markdown" or ft == "diff" or ft == "lua" or ft == "c" or ft == "vim" then
      pcall(vim.treesitter.start, ev.buf)
    end
    decorate_board_buffer(ev.buf)
  end,
})
vim.api.nvim_create_autocmd({ "BufWinEnter", "BufReadPost", "TextChanged" }, {
  group = ft_ux_group,
  callback = function(ev)
    local wins = vim.fn.win_findbuf(ev.buf)
    if #wins == 0 then
      wins = { vim.api.nvim_get_current_win() }
    end
    for _, win in ipairs(wins) do
      apply_view_margins(ev.buf, win)
    end
    decorate_board_buffer(ev.buf)
  end,
})

if bcfg.get().launch.readonly == true or vim.env.ORBIT_READONLY == "1" then
  vim.opt.readonly = true
end

-- Offline-safe optional plugin layer (Stage 2B adds nvim/lua/plugins.lua + lazy-lock.json)
if bcfg.get().launch.no_plugins ~= true and vim.env.ORBIT_NO_PLUGINS ~= "1" then
  local ok_plugins, plugins = pcall(require, "plugins")
  if ok_plugins and type(plugins) == "table" and type(plugins.setup) == "function" then
    pcall(plugins.setup, repo_nvim_dir)
  end
end

-- Optional user-local overrides (~/.config/orbit/local.lua)
local local_cfg = vim.fn.stdpath("config") .. "/local.lua"
if vim.uv.fs_stat(local_cfg) then
  pcall(dofile, local_cfg)
end

require("orbit").setup({
  repo_dir = repo_dir,
  nvim_dir = repo_nvim_dir,
})
