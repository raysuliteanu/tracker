local function tracker()
  return require("tracker")
end

--- Puts `line` in a scratch buffer with the cursor on byte `col` (1-based).
local function cursor_on(line, col)
  vim.cmd("enew!")
  vim.api.nvim_buf_set_lines(0, 0, -1, false, { line })
  vim.api.nvim_win_set_cursor(0, { 1, col - 1 })
end

local function stub_float()
  local shown = {}
  require("tracker.float").show = function(title, lines)
    table.insert(shown, { title = title, text = table.concat(lines, "\n") })
  end
  return shown
end

return {
  add_notifies_the_cli_line = function(h)
    h.home()
    tracker().add("Write the report")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(h.last().msg, "added INBOX-1")
  end,

  add_passes_odd_titles_as_one_argument = function(h)
    h.home()
    local title = [[it's "quoted" -and spaced]]
    tracker().add(title)
    h.wait(function()
      return h.last() ~= nil
    end)
    local view = require("tracker.cli").run_sync({ "view", "INBOX-1" }, { json = true })
    h.eq(view.data.result.data.title, title)
  end,

  start_and_done_use_the_name_under_the_cursor = function(h)
    h.home()
    require("tracker.cli").run_sync({ "add", "soon" }, {})
    cursor_on("see (inbox-1): soon", 11)
    tracker().start()
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(h.last().msg, "active INBOX-1")
    tracker().done()
    h.wait(function()
      return #h.notifications == 2
    end)
    h.ok(h.last().msg:find("^done INBOX%-1"), h.last().msg)
  end,

  name_under_cursor_ignores_punctuation = function(h)
    for _, case in ipairs({ { "(TRK-12)", 3, "TRK-12" }, { "TRK-12: x", 5, "TRK-12" }, { "see trk-12.5c now", 7, "trk-12.5c" } }) do
      cursor_on(case[1], case[2])
      h.eq(tracker().task_under_cursor(), case[3], case[1])
    end
    cursor_on("no task here", 4)
    h.eq(tracker().task_under_cursor(), nil)
  end,

  without_a_name_view_opens_the_picker = function(h)
    h.home()
    require("tracker.cli").run_sync({ "add", "pick me" }, {})
    local picked
    package.loaded["tracker.picker"] = {
      pick = function(title, items)
        picked = { title = title, items = items }
      end,
    }
    cursor_on("nothing to see", 2)
    tracker().view()
    h.wait(function()
      return picked ~= nil
    end)
    h.eq(picked.items[1].name, "INBOX-1")
    package.loaded["tracker.picker"] = nil
  end,

  view_and_config_show_cli_text = function(h)
    h.home()
    require("tracker.cli").run_sync({ "add", "shown" }, {})
    local shown = stub_float()
    tracker().view("INBOX-1")
    h.wait(function()
      return #shown == 1
    end)
    h.ok(shown[1].text:find("Name: INBOX-1", 1, true), shown[1].text)
    tracker().config()
    h.wait(function()
      return #shown == 2
    end)
    for _, expected in ipairs({ "config:", "database:", "date_format" }) do
      h.ok(shown[2].text:find(expected, 1, true), expected .. " in " .. shown[2].text)
    end
    package.loaded["tracker.float"] = nil
  end,

  setup_maps_the_prefix = function(h)
    tracker().setup({ prefix = "<leader>T", cmd = h.bin })
    h.ok(vim.fn.maparg("<leader>Ta", "n") ~= "", "add is mapped")
    h.ok(vim.fn.maparg("<leader>Tc", "n") ~= "", "config is mapped")
    tracker().setup({ prefix = "<leader>X", keymaps = false, cmd = h.bin })
    h.eq(vim.fn.maparg("<leader>Xa", "n"), "")
  end,

  errors_notify_at_error_level = function(h)
    h.home()
    stub_float()
    tracker().view("NOPE-1")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(h.last().msg, "task NOPE-1 was not found")
    h.eq(h.last().level, vim.log.levels.ERROR)
    package.loaded["tracker.float"] = nil
  end,

  the_command_dispatches_subcommands = function(h)
    h.home()
    vim.cmd("Tracker add from the command line")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(h.last().msg, "added INBOX-1")
    local names = vim.fn.getcompletion("Tracker ", "cmdline")
    h.ok(vim.tbl_contains(names, "config") and vim.tbl_contains(names, "next"), vim.inspect(names))
  end,
}
