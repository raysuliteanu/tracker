-- Runs every tests/*_test.lua in headless Neovim:
--   TRACKER_BIN=target/debug/tracker nvim --headless -u NONE -l editors/nvim/tests/run.lua
-- Each test file returns { name = function(h) ... end }. Tests run tracker from
-- TRACKER_BIN against a temporary TRACKER_HOME, never the user's store.

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h")
vim.opt.rtp:prepend(root)
vim.cmd("runtime plugin/tracker.lua")
local bin = os.getenv("TRACKER_BIN")
if not bin or bin == "" then
  io.stderr:write("set TRACKER_BIN to a tracker binary\n")
  os.exit(2)
end

local h = { root = root, bin = bin, notifications = {} }

function h.eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format("%sexpected %s, got %s", msg and (msg .. ": ") or "", vim.inspect(expected), vim.inspect(actual)), 2)
  end
end

function h.ok(value, msg)
  if not value then
    error(msg or "expected a true value", 2)
  end
  return value
end

--- A fresh, empty store for this test.
function h.home()
  local dir = vim.fn.tempname()
  vim.fn.mkdir(dir, "p")
  -- A .tracker.toml in the checkout must not choose a project (TRK-149).
  require("tracker.cli").config.env = { TRACKER_HOME = dir, TRACKER_DAEMON = "off", TRACKER_NO_PROJECT_FILE = "1" }
  return dir
end

function h.wait(predicate, msg)
  h.ok(vim.wait(5000, predicate, 10), msg or "timed out waiting")
end

--- The last notification, or nil.
function h.last()
  return h.notifications[#h.notifications]
end

local files = vim.fn.globpath(root .. "/tests", "*_test.lua", false, true)
table.sort(files)
local passed, failed = 0, 0
for _, file in ipairs(files) do
  local tests = dofile(file)
  local names = vim.tbl_keys(tests)
  table.sort(names)
  for _, name in ipairs(names) do
    h.notifications = {}
    vim.notify = function(msg, level)
      table.insert(h.notifications, { msg = msg, level = level or vim.log.levels.INFO })
    end
    local loaded, cli = pcall(require, "tracker.cli")
    if loaded then
      cli.config.cmd = bin
      -- Never the user's store, even in a test that forgets h.home().
      h.home()
      if package.loaded["tracker"] then
        package.loaded["tracker"].session_project = nil
      end
    end
    local ok, err = pcall(tests[name], h)
    local label = vim.fn.fnamemodify(file, ":t:r") .. "." .. name
    if ok then
      passed = passed + 1
      print("PASS " .. label)
    else
      failed = failed + 1
      print("FAIL " .. label .. ": " .. tostring(err))
    end
  end
end
print(string.format("%d passed, %d failed", passed, failed))
os.exit(failed > 0 and 1 or 0)
