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
---@field warnings string[] the lines on stderr of a command that succeeded, or
---  the "warning: " lines of one that failed

-- Control characters other than tab: C0, DEL and C1.
local CONTROL = "[%z\1-\8\10-\31\127]"
local C1 = "\194[\128-\159]"
-- Characters that change the direction of the text after them: U+061C,
-- U+200E, U+200F, U+202A to U+202E and U+2066 to U+2069.
local DIRECTION = { "\216\156", "\226\128[\142\143\170-\174]", "\226\129[\166-\169]" }

-- One character of one to three bytes of UTF-8, as an escape. Decoded here,
-- since vim.fn turns a string with NUL into a Blob.
local function escaped(character)
  local b1, b2, b3 = character:byte(1, 3)
  local code = b1
  if b3 then
    code = (b1 - 0xE0) * 0x1000 + (b2 - 0x80) * 0x40 + (b3 - 0x80)
  elseif b2 then
    code = (b1 - 0xC0) * 0x40 + (b2 - 0x80)
  end
  return string.format("\\u{%x}", code)
end

--- `text` with control characters (except tab) and text-direction characters
--- shown as escapes such as \u{1b}, as the CLI's text output shows them. JSON
--- has text exactly as people wrote it, and in a shared project other people
--- write titles, notes, labels and names: escape it before showing it.
---@param text string
---@return string
function M.escape(text)
  text = text:gsub(C1, escaped):gsub(CONTROL, escaped)
  for _, pattern in ipairs(DIRECTION) do
    text = text:gsub(pattern, escaped)
  end
  return text
end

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
    warnings = {},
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
  r.warnings = {}
  local stderr = vim.split(r.stderr, "\n", { plain = true, trimempty = true })
  if r.ok then
    r.warnings = stderr
  else
    -- One warning line, such as a sync warning, can come before the error;
    -- and a fault in tracker has no "error: " prefix.
    for _, line in ipairs(stderr) do
      if line:find("^warning: ") then
        table.insert(r.warnings, line)
      elseif not r.error then
        r.error = line:match("^error: (.*)$") or line
      end
    end
    r.error = r.error or ("tracker exited with code " .. r.code)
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

--- Called with the warnings of a run whose caller does not show them, such as
--- a lookup that an action makes: tracker says some warnings once, and the
--- run that gets one may be any of them.
---@type fun(warnings: string[])|nil
M.on_warnings = nil

--- Runs tracker with `args` and calls `callback` with the result on the main
--- loop. `opts.json` adds --json and decodes the output; `opts.cwd` runs it
--- in that directory, so its .tracker.toml applies; `opts.shows_warnings`
--- says that the callback shows the warnings, so `on_warnings` does not.
---@param args string[]
---@param opts { json?: boolean, cwd?: string, shows_warnings?: boolean }|nil
---@param callback fun(result: tracker.Result)
function M.run(args, opts, callback)
  opts = opts or {}
  local started = pcall(vim.system, command(args, opts), { text = true, env = M.config.env, cwd = opts.cwd }, function(completed)
    vim.schedule(function()
      local r = result(completed, opts)
      if not opts.shows_warnings and M.on_warnings then
        M.on_warnings(r.warnings)
      end
      callback(r)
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
