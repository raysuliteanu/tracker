return {
  run_sync_decodes_json = function(h)
    h.home()
    h.ok(require("tracker.cli").run_sync({ "add", "first" }, {}).ok)
    local r = require("tracker.cli").run_sync({ "next" }, { json = true })
    h.ok(r.ok)
    h.eq(r.data.result.kind, "tasks")
    h.eq(r.data.result.data[1].name, "INBOX-1")
  end,
  errors_lose_their_prefix = function(h)
    h.home()
    local r = require("tracker.cli").run_sync({ "view", "NOPE-1" }, {})
    h.eq(r.ok, false)
    h.eq(r.code, 3)
    h.eq(r.error, "task NOPE-1 was not found")
  end,
  a_missing_command_is_one_clear_error = function(h)
    local cli = require("tracker.cli")
    local saved = cli.config.cmd
    cli.config.cmd = "/nonexistent/tracker"
    local r = cli.run_sync({ "next" }, { json = true })
    cli.config.cmd = saved
    h.eq(r.ok, false)
    h.ok(r.error:find("/nonexistent/tracker", 1, true), r.error)
  end,
  run_is_asynchronous = function(h)
    h.home()
    local got
    require("tracker.cli").run({ "add", "async" }, {}, function(r)
      got = r
    end)
    h.wait(function()
      return got ~= nil
    end)
    h.eq(got.message, "added INBOX-1")
  end,
}
