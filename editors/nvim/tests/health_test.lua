--- Replaces vim.health's reporters for one check; returns what they recorded.
local function run_check()
  local recorded = {}
  local saved = {}
  for _, level in ipairs({ "start", "ok", "warn", "error", "info" }) do
    saved[level] = vim.health[level]
    vim.health[level] = function(msg)
      table.insert(recorded, { level = level, msg = msg })
    end
  end
  local ok, err = pcall(require("tracker.health").check)
  for level, fn in pairs(saved) do
    vim.health[level] = fn
  end
  assert(ok, err)
  return recorded
end

local function find(recorded, level, text)
  for _, r in ipairs(recorded) do
    if r.level == level and r.msg:find(text, 1, true) then
      return r
    end
  end
end

local function count(recorded, level)
  return #vim.tbl_filter(function(r)
    return r.level == level
  end, recorded)
end

return {
  a_working_tracker_is_healthy = function(h)
    local home = h.home()
    local r = run_check()
    h.ok(find(r, "ok", vim.fn.exepath(h.bin)), vim.inspect(r))
    h.ok(find(r, "ok", "tracker 0."), vim.inspect(r))
    h.ok(find(r, "ok", home), "the store's paths: " .. vim.inspect(r))
    h.eq(count(r, "error"), 0, vim.inspect(r))
  end,

  a_missing_tracker_is_an_error = function(h)
    require("tracker.cli").config.cmd = "/nonexistent/tracker"
    local r = run_check()
    h.eq(count(r, "error"), 1, vim.inspect(r))
    local e = find(r, "error", "/nonexistent/tracker")
    h.ok(e and e.msg:find("cmd", 1, true), vim.inspect(r))
    h.eq(find(r, "ok", "tracker 0."), nil, "later checks are skipped")
  end,

  the_project_file_is_reported = function(h)
    h.home()
    require("tracker.cli").run_sync({ "project", "add", "contextus" }, {})
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir, "p")
    vim.fn.writefile({ 'project = "contextus"' }, dir .. "/.tracker.toml")
    require("tracker.cli").config.env.TRACKER_NO_PROJECT_FILE = nil
    local saved = vim.fn.getcwd()
    vim.cmd("cd " .. vim.fn.fnameescape(dir))
    local r = run_check()
    vim.cmd("cd " .. vim.fn.fnameescape(saved))
    h.ok(find(r, "ok", "project contextus from "), vim.inspect(r))
  end,

  snacks_missing_is_a_warning = function(h)
    h.home()
    local r = run_check()
    h.ok(find(r, "warn", "vim.ui.select"), vim.inspect(r))
  end,

  a_build_with_assign_meets_the_minimum_version = function(h)
    h.home()
    local r = run_check()
    h.ok(find(r, "ok", "0.3.0"), "names the minimum version: " .. vim.inspect(r))
    h.eq(count(r, "warn") - (find(r, "warn", "vim.ui.select") and 1 or 0), 0, vim.inspect(r))
  end,

  an_older_tracker_is_a_warning_naming_the_minimum = function(h)
    h.home()
    h.fake({
      { args = "version", stdout = "tracker 0.2.0 (54e75ad)" },
      { args = "help assign", stderr = "error: unrecognized subcommand 'assign'", code = 2 },
    })
    local r = run_check()
    local w = find(r, "warn", "0.3.0")
    h.ok(w and w.msg:find("tracker 0.2.0", 1, true) and w.msg:find("assign", 1, true), vim.inspect(r))
    h.eq(count(r, "error"), 0, vim.inspect(r))
  end,
}
