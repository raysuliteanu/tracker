--- Runs the tracker CLI. Commands use `run`, which never blocks the editor;
--- only the health check and tests wait, with `run_sync`.
local M = {}

--- `cmd` is the tracker program; `env` adds environment variables, such as
--- TRACKER_HOME for another store.
M.config = { cmd = "tracker", env = nil }

local SCHEMA_VERSION = 1

---@class tracker.Result
---@field ok boolean
---@field code integer
---@field stdout string
---@field stderr string
---@field data table|nil decoded JSON, when asked for
---@field message string|nil the first line of output
---@field error string|nil why it failed, without the CLI's "error: " prefix

local function command(args, opts)
  local cmd = { M.config.cmd }
  if opts.json then
    table.insert(cmd, "--json")
  end
  vim.list_extend(cmd, args)
  return cmd
end

local function not_found()
  return {
    ok = false,
    code = -1,
    stdout = "",
    stderr = "",
    error = "tracker command not found: " .. M.config.cmd .. "; install tracker or set cmd in setup()",
  }
end

---@return tracker.Result
local function result(completed, opts)
  local r = {
    ok = completed.code == 0,
    code = completed.code,
    stdout = completed.stdout or "",
    stderr = completed.stderr or "",
  }
  local first = r.stdout:match("^([^\n]*)")
  r.message = first ~= "" and first or nil
  if not r.ok then
    -- Warnings, such as a sync warning, can come before the error line.
    local line = r.stderr:match("error: ([^\n]*)") or r.stderr:match("^([^\n]*)")
    r.error = (line and line ~= "") and line or ("tracker exited with code " .. r.code)
    return r
  end
  if opts.json then
    local decoded, data = pcall(vim.json.decode, r.stdout)
    if not decoded or type(data) ~= "table" then
      r.ok = false
      r.error = "tracker printed output that is not JSON"
    elseif data.schema_version ~= SCHEMA_VERSION then
      r.ok = false
      r.error = string.format(
        "tracker JSON schema_version %s is not supported; this plugin expects %d",
        tostring(data.schema_version),
        SCHEMA_VERSION
      )
    else
      r.data = data
    end
  end
  return r
end

--- Runs tracker with `args` and calls `callback` with the result on the main
--- loop. `opts.json` adds --json and decodes the output; `opts.cwd` runs it
--- in that directory, so its .tracker.toml applies.
---@param args string[]
---@param opts { json?: boolean, cwd?: string }|nil
---@param callback fun(result: tracker.Result)
function M.run(args, opts, callback)
  opts = opts or {}
  local started = pcall(vim.system, command(args, opts), { text = true, env = M.config.env, cwd = opts.cwd }, function(completed)
    vim.schedule(function()
      callback(result(completed, opts))
    end)
  end)
  if not started then
    vim.schedule(function()
      callback(not_found())
    end)
  end
end

--- Like `run`, but waits for tracker and returns the result.
---@param args string[]
---@param opts { json?: boolean }|nil
---@return tracker.Result
function M.run_sync(args, opts)
  opts = opts or {}
  local started, process = pcall(vim.system, command(args, opts), { text = true, env = M.config.env })
  if not started then
    return not_found()
  end
  return result(process:wait(), opts)
end

return M
