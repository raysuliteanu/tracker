--- :checkhealth tracker
local M = {}

function M.check()
  local health = vim.health
  local cli = require("tracker.cli")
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
