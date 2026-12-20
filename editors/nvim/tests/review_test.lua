-- Regression tests for the final review's findings.
local function cli()
  return require("tracker.cli")
end

local function stub_select(choose)
  local shown = {}
  vim.ui.select = function(items, opts, on_choice)
    shown.texts = vim.tbl_map(opts.format_item, items)
    on_choice(choose and items[choose] or nil)
  end
  return shown
end

return {
  start_from_the_picker_starts_the_chosen_task = function(h)
    h.home()
    cli().run_sync({ "add", "choose me" }, {})
    vim.cmd("enew!")
    stub_select(1)
    require("tracker").start()
    h.wait(function()
      return cli().run_sync({ "view", "INBOX-1" }, { json = true }).data.result.data.status == "active"
    end, "the chosen task was not started")
  end,

  done_from_the_picker_finishes_the_chosen_task = function(h)
    h.home()
    cli().run_sync({ "add", "finish me" }, {})
    vim.cmd("enew!")
    stub_select(1)
    require("tracker").done()
    h.wait(function()
      return cli().run_sync({ "view", "INBOX-1" }, { json = true }).data.result.data.status == "done"
    end, "the chosen task was not finished")
  end,

  cli_warnings_are_shown = function(h)
    h.home()
    cli().run_sync({ "add", "busy" }, {})
    cli().run_sync({ "start", "INBOX-1" }, {})
    require("tracker").start("INBOX-1")
    h.wait(function()
      for _, n in ipairs(h.notifications) do
        if n.level == vim.log.levels.WARN and n.msg:find("already active", 1, true) then
          return true
        end
      end
    end, "no warning: " .. vim.inspect(h.notifications))
  end,

  every_test_starts_on_a_temporary_store = function(h)
    local env = cli().config.env
    h.ok(env and env.TRACKER_HOME and env.TRACKER_HOME ~= "", "no temporary TRACKER_HOME: " .. vim.inspect(env))
    h.eq(env.TRACKER_DAEMON, "off")
  end,
}
