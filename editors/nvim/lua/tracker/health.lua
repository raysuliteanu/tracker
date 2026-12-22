--- :checkhealth tracker
local M = {}

--- The first release with assignment and people (sharing).
M.minimum_version = "0.3.0"

function M.check()
  local cli = require("tracker.cli")
  -- What tracker prints can hold a project name that someone else chose.
  local health = {
    start = vim.health.start,
    ok = function(message)
      vim.health.ok(cli.escape(message))
    end,
    warn = function(message)
      vim.health.warn(cli.escape(message))
    end,
    error = function(message)
      vim.health.error(cli.escape(message))
    end,
  }
  health.start("tracker")

  if vim.fn.has("nvim-0.10") == 1 then
    health.ok("Neovim " .. tostring(vim.version()))
  else
    health.error("Neovim 0.10 or later is required, for vim.system")
    return
  end

  local cmd = cli.config.cmd
  local path = vim.fn.exepath(cmd)
  if path == "" then
    health.error("tracker not found: " .. cmd .. "; install tracker or set cmd in setup()")
    return
  end
  health.ok("tracker found: " .. path)

  local version = cli.run_sync({ "version" }, {})
  if not version.ok then
    health.error("tracker version failed: " .. version.error)
    return
  end
  health.ok(version.message or "tracker version printed nothing")

  local number = (version.message or ""):match("^tracker (%d+%.%d+%.%d+)")
  local needs = "assign, unassign, next --for and --everyone, and people in lists need tracker "
    .. M.minimum_version
    .. " or later"
  if number and vim.version.cmp(number, M.minimum_version) >= 0 then
    health.ok(needs)
  elseif cli.run_sync({ "help", "assign" }, {}).ok then
    -- A development build, numbered before the release that carries them.
    health.ok(needs .. "; this build of tracker " .. number .. " has them")
  else
    health.warn("tracker " .. (number or "of an unknown version") .. " is too old: " .. needs .. "; upgrade tracker")
  end

  local paths = cli.run_sync({ "config", "path" }, { json = true })
  if not paths.ok then
    health.error(paths.error)
  else
    local data = paths.data.result.data
    health.ok("JSON schema_version 1; config " .. data.config .. ", database " .. data.database)
    if data.project_file then
      health.ok("project " .. data.project .. " from " .. data.project_file)
    end
  end

  local has_snacks, snacks = pcall(require, "snacks")
  if has_snacks and type(snacks) == "table" and snacks.picker then
    health.ok("snacks.nvim found: lists open in its picker")
  else
    health.warn("snacks.nvim not found: lists use vim.ui.select, without previews or start and done keys")
  end
end

return M
