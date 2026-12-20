local function cli()
  return require("tracker.cli")
end

local function stub_select(choose)
  local shown = {}
  vim.ui.select = function(items, opts, on_choice)
    shown.prompt = opts.prompt
    shown.texts = vim.tbl_map(opts.format_item, items)
    on_choice(choose and items[choose(shown.texts)] or nil)
  end
  return shown
end

local function last_msg(h)
  h.wait(function()
    return h.last() ~= nil
  end, "no notification")
  return h.last().msg
end

local function with_contextus(h)
  h.home()
  h.ok(cli().run_sync({ "project", "add", "contextus" }, {}).ok)
end

return {
  commands_run_in_the_window_s_directory = function(h)
    with_contextus(h)
    local dir = vim.fn.tempname()
    vim.fn.mkdir(dir, "p")
    vim.fn.writefile({ 'project = "contextus"' }, dir .. "/.tracker.toml")
    cli().config.env.TRACKER_NO_PROJECT_FILE = nil
    vim.cmd("enew!")
    vim.cmd("lcd " .. vim.fn.fnameescape(dir))
    require("tracker").add("From that directory")
    local msg = last_msg(h)
    vim.cmd("lcd " .. vim.fn.fnameescape(h.root))
    h.eq(msg, "added CON-1")
  end,

  a_session_project_applies_to_add_next_and_find = function(h)
    with_contextus(h)
    local tracker = require("tracker")
    tracker.project("contextus")
    h.eq(last_msg(h), "project contextus for this Neovim session")
    tracker.add("Into contextus")
    h.wait(function()
      return #h.notifications == 2
    end)
    h.eq(h.last().msg, "added CON-1")
    cli().run_sync({ "add", "Into the Inbox", "--project", "Inbox" }, {})

    local shown = stub_select()
    tracker.next()
    h.wait(function()
      return shown.texts ~= nil
    end)
    h.eq(table.concat(shown.texts, "|"), "CON-1 Into contextus")
    h.eq(shown.prompt, "Tracker: next (contextus)")

    shown = stub_select()
    tracker.find("Into")
    h.wait(function()
      return shown.texts ~= nil
    end)
    h.eq(table.concat(shown.texts, "|"), "CON-1 Into contextus")
  end,

  the_project_picker_sets_and_clears_the_session_project = function(h)
    with_contextus(h)
    local tracker = require("tracker")
    local shown = stub_select(function(texts)
      for i, text in ipairs(texts) do
        if text:find("contextus", 1, true) then
          return i
        end
      end
    end)
    tracker.project()
    h.eq(last_msg(h), "project contextus for this Neovim session")
    h.eq(shown.texts[1], "No session project")
    h.ok(shown.texts[2]:find("INBOX", 1, true) or shown.texts[3]:find("INBOX", 1, true), vim.inspect(shown.texts))
    h.eq(tracker.session_project, "contextus")

    stub_select(function()
      return 1
    end)
    tracker.project()
    h.wait(function()
      return #h.notifications == 2
    end)
    h.eq(tracker.session_project, nil)
    h.ok(h.last().msg:find("^no session project: using Inbox"), h.last().msg)
  end,

  project_is_a_subcommand_keymap_and_help_tag = function(h)
    require("tracker").setup({ cmd = h.bin })
    h.ok(vim.fn.maparg("<leader>Tp", "n") ~= "", "<leader>Tp")
    h.ok(vim.tbl_contains(vim.fn.getcompletion("Tracker ", "cmdline"), "project"), "completion")
    local tags = vim.fn.readfile(h.root .. "/doc/tracker.txt")
    h.ok(table.concat(tags, "\n"):find("*tracker-project*", 1, true), "help tag tracker-project")
  end,
}
