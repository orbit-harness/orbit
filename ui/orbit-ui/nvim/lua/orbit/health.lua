-- :checkhealth orbit diagnostics (Neovim, python3, coord.py, git, optional plugins & tmux).

local M = {}

local function run_cmd(cmd)
  local res = vim.system(cmd, { text = true }):wait()
  return res.code, vim.trim(res.stdout or ""), vim.trim(res.stderr or "")
end

function M.check()
  local health = vim.health
  health.start("orbit")

  -- 1. Neovim version >= 0.10
  local v = vim.version()
  if v.major > 0 or v.minor >= 10 then
    health.ok(string.format("Neovim %d.%d.%d (>= 0.10)", v.major, v.minor, v.patch))
  else
    health.error(string.format("Neovim %d.%d.%d is unsupported; requires >= 0.10", v.major, v.minor, v.patch))
  end

  -- 2. python3
  if vim.fn.executable("python3") == 1 then
    local code, out = run_cmd({ "python3", "--version" })
    if code == 0 then
      health.ok("python3 available: " .. out)
    else
      health.warn("python3 found but --version returned non-zero")
    end
  else
    health.error("python3 not found on PATH")
  end

  -- 3. coord.py
  local coord = require("orbit.coord")
  local root = coord.resolve_root()
  local script = coord.coord_script(root)
  if script and vim.uv.fs_stat(script) then
    health.ok("coord.py found: " .. script)
  else
    health.error("coord.py not found for root: " .. tostring(root))
  end

  -- 4. git
  if vim.fn.executable("git") == 1 then
    local code, out = run_cmd({ "git", "--version" })
    if code == 0 then
      health.ok("git available: " .. out)
    else
      health.warn("git found but --version returned non-zero")
    end
  else
    health.error("git not found on PATH")
  end

  -- 5. Optional gcc (Tree-sitter)
  if vim.fn.executable("gcc") == 1 or vim.fn.executable("cc") == 1 then
    health.ok("C compiler available (Tree-sitter parsers supported)")
  else
    health.info("No C compiler found; Tree-sitter falls back to built-in Vim syntax")
  end

  -- 5b. Global config (~/.config/orbit/config.toml)
  local ok_cfg, bcfg = pcall(require, "orbit.config")
  if ok_cfg then
    local cfg = bcfg.get()
    if bcfg.has_config() then
      health.ok("config loaded: " .. bcfg.config_path() .. " (icons=" .. cfg.ui.icons .. ", fold_unchanged=" .. tostring(cfg.diff.fold_unchanged) .. ")")
    else
      health.info("no config.toml at " .. bcfg.config_path() .. " (using clean built-in defaults; run 'orbit-ui --init-config' to customize)")
    end
  end

  -- 6. Optional plugins
  for _, spec in ipairs({
    { "nvim-treesitter", "syntax highlighting" },
    { "render-markdown", "Markdown rendering" },
    { "diffview", "side-by-side Git diff" },
    { "mini.pick", "pure-Lua file/grep picker" },
  }) do
    if pcall(require, spec[1]) then
      health.ok("plugin loaded: " .. spec[1] .. " (" .. spec[2] .. ")")
    else
      health.info("optional plugin not installed: " .. spec[1] .. " (pure-Lua fallback active)")
    end
  end

  -- 7. Optional tmux diagnostics (only when inside tmux)
  if vim.env.TMUX and vim.env.TMUX ~= "" then
    if vim.fn.executable("tmux") == 1 then
      local code, ver = run_cmd({ "tmux", "-V" })
      if code == 0 then
        local _, maj, min = ver:match("tmux%s+(next%-)?(%d+)%.(%d+)")
        maj, min = tonumber(maj) or 0, tonumber(min) or 0
        if maj > 3 or (maj == 3 and min >= 2) then
          health.ok("tmux popup supported: " .. ver)
        else
          health.warn(ver .. " does not support display-popup (requires >= 3.2); direct launch still works")
        end

        if vim.env.TMUX_PANE and vim.env.TMUX_PANE ~= "" then
          local sc_code, sess = run_cmd({ "tmux", "display-message", "-p", "-t", vim.env.TMUX_PANE, "#{session_name}" })
          if sc_code == 0 and sess ~= "" then
            local _, cl_out = run_cmd({ "tmux", "list-clients", "-t", sess, "-F", "#{client_tty}" })
            if cl_out ~= "" then
              health.ok("tmux popup target: pane " .. vim.env.TMUX_PANE .. " -> session '" .. sess .. "' -> client " .. vim.split(cl_out, "\n")[1])
            else
              health.warn("tmux session '" .. sess .. "' (pane " .. vim.env.TMUX_PANE .. ") has no attached client; --popup will fall back to direct launch")
            end
          else
            health.warn("TMUX_PANE (" .. vim.env.TMUX_PANE .. ") could not be resolved to an active session")
          end
        end

        local _, fe = run_cmd({ "tmux", "show", "-gv", "focus-events" })
        if fe == "on" then
          health.ok("tmux focus-events: on")
        else
          health.info("tmux focus-events is '" .. fe .. "'; add 'set -g focus-events on' to ~/.tmux.conf to pause polling on blur")
        end

        local _, sc = run_cmd({ "tmux", "show", "-gv", "set-clipboard" })
        if sc == "on" or sc == "external" then
          health.ok("tmux set-clipboard: " .. sc)
        else
          health.warn("tmux set-clipboard is '" .. sc .. "'; set 'set -s set-clipboard on' for OSC 52 clipboard over SSH")
        end

        -- Gate allow-passthrough check strictly to tmux >= 3.3 (invalid option on tmux 3.2a)
        if maj > 3 or (maj == 3 and min >= 3) then
          local ap_code, ap = run_cmd({ "tmux", "show", "-gv", "allow-passthrough" })
          if ap_code == 0 and (ap == "on" or ap == "all") then
            health.ok("tmux allow-passthrough: " .. ap)
          else
            health.info("tmux allow-passthrough is '" .. ap .. "'; consider 'set -g allow-passthrough on' on tmux >= 3.3 for OSC 52")
          end
        end
      end
    end
  else
    health.info("Not inside tmux (direct terminal mode active)")
  end
end

return M
