-- Text from other people. In a shared project, titles, notes, labels,
-- display names and project names are written by others, and the CLI's JSON
-- gives them exactly; the plugin must show them escaped and evaluate none of
-- them. Shared output comes from h.fake, shaped as the CLI prints it.
local function cli()
  return require("tracker.cli")
end

local function tracker()
  return require("tracker")
end

local function json(kind, data)
  return vim.json.encode({ schema_version = 1, result = { kind = kind, data = data } })
end

local PROJECT = "aaaaaaaa-0000-4000-8000-000000000001"
local ME = "11111111-0000-4000-8000-000000000001"
local EVE = "55555555-0000-4000-8000-000000000005"
local EVE_CODE = "tracker-share-1-e5e5e-aaaaa-bbbbb-ccccc-ddddd-eeeee-fffff-ggggg-hhhhh-iiiii-jjjjj"

-- Control characters, a newline that would start an Ex command, a
-- text-direction override, a terminal escape, a modeline, statusline items,
-- command separators and expansions.
local HOSTILE = "a\n:lua vim.g.pwned=1\r\27[2J\226\128\174b\0 %{luaeval('1')}%= | let g:pwned=1 # % vim: set ts=3 :"
local SHOWN = "a\\u{a}:lua vim.g.pwned=1\\u{d}\\u{1b}[2J\\u{202e}b\\u{0} %{luaeval('1')}%= | let g:pwned=1 # % vim: set ts=3 :"

local function has_control(text)
  return text:find("[%z\1-\8\10-\31\127]") ~= nil or text:find("\226\128\174", 1, true) ~= nil
end

local function members(name)
  return json("members", {
    project = PROJECT,
    project_name = HOSTILE,
    people = {
      { person = ME, name = "Ray", share_code = "tracker-share-1-9d0c1-aaaaa", me = true, owner = true, state = "owner" },
      { person = EVE, name = name or HOSTILE, share_code = EVE_CODE, me = false, owner = false, state = "accepted" },
    },
  })
end

local function stub_select(choose)
  local shown = {}
  vim.ui.select = function(items, opts, on_choice)
    shown.prompt = opts.prompt
    shown.texts = vim.tbl_map(opts.format_item or tostring, items)
    on_choice(choose and items[choose(shown.texts)] or nil)
  end
  return shown
end

local function wait_shown(h, shown)
  h.wait(function()
    return shown.texts ~= nil
  end, "the picker was not shown: " .. vim.inspect(h.notifications))
end

local function find_call(calls, word)
  for _, call in ipairs(calls) do
    if vim.tbl_contains(call, word) then
      return call
    end
  end
end

local function no_hostile_notifications(h)
  for _, n in ipairs(h.notifications) do
    h.ok(not has_control(n.msg), "a notification with control characters: " .. vim.inspect(n.msg))
  end
end

--- Opens `file` and selects lines `first` to `last` linewise.
local function select_lines(file, first, last)
  vim.cmd("edit! " .. vim.fn.fnameescape(file))
  vim.cmd(string.format("normal! %dGV%dG\27", first, last))
end

local function template(h)
  h.wait(function()
    return vim.api.nvim_buf_get_name(0):find("^tracker://") ~= nil
  end, "the template float did not open")
  return vim.api.nvim_get_current_buf()
end

local function save_with_title(buf, title)
  vim.api.nvim_buf_set_lines(buf, 0, 1, false, { title })
  vim.cmd("stopinsert")
  vim.cmd("write")
end

local function a_file()
  local file = vim.fn.tempname() .. ".txt"
  vim.fn.writefile({ "alpha" }, file)
  return file
end

return {
  escape_shows_control_and_direction_characters_as_the_cli_does = function(h)
    h.eq(cli().escape(HOSTILE), SHOWN)
    h.eq(cli().escape("tab\tkept, C1 \194\133 and \226\129\166isolate"), "tab\tkept, C1 \\u{85} and \\u{2066}isolate")
    h.eq(cli().escape("plain – ünïcode ✓"), "plain – ünïcode ✓")
  end,

  picker_rows_escape_titles_blockers_and_names = function(h)
    h.fake({
      {
        args = "--json next",
        stdout = json("tasks", {
          { id = "1", name = "YT-1", project = PROJECT, title = HOSTILE, assignee = EVE, blocked_by = {
            { id = "2", name = "YT-2", title = HOSTILE, assignee = EVE },
          } },
        }),
      },
      { args = "share members", stdout = members() },
    })
    local shown = stub_select()
    tracker().next()
    wait_shown(h, shown)
    h.eq(shown.texts[1], "YT-1 " .. SHOWN .. " [assigned to " .. SHOWN .. "] [blocked by: " .. SHOWN .. " (" .. SHOWN .. ")]")
    h.eq(vim.g.pwned, nil)
  end,

  project_names_are_escaped_and_passed_as_one_argument = function(h)
    h.home()
    -- A newline would end the fake's log line, so this name has none.
    local name = "--all-projects | let g:pwned=1 % # \27"
    local calls = h.fake({
      {
        args = "--json project list",
        stdout = json("projects", {
          { id = PROJECT, key = "EV", name = name, default = false, open_tasks = 1, tasks = 1 },
        }),
      },
      { args = "--project=", stdout = json("tasks", {}) },
    })
    local shown = stub_select(function()
      return 2
    end)
    tracker().project()
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(shown.texts[2], "EV --all-projects | let g:pwned=1 % # \\u{1b} (1 open)")
    h.eq(tracker().session_project, name)
    h.eq(h.last().msg, "project --all-projects | let g:pwned=1 % # \\u{1b} for this Neovim session")

    tracker().next()
    h.wait(function()
      return find_call(calls(), "--project=" .. name) ~= nil
    end, vim.inspect(calls()))
    h.eq(vim.g.pwned, nil)
  end,

  assign_choices_are_escaped_and_the_name_is_one_argument = function(h)
    local calls = h.fake({
      { args = "--json view -- YT-3", stdout = json("task_details", { id = "3", name = "YT-3", project = PROJECT, title = "x" }) },
      { args = "share members", stdout = members("--everyone \27") },
      { args = "assign", stdout = "assigned YT-3 to --everyone \\u{1b}" },
    })
    local shown = stub_select(function()
      return 2
    end)
    tracker().assign("YT-3")
    h.wait(function()
      return h.last() ~= nil
    end, vim.inspect(calls()))
    h.eq(shown.texts[2], "--everyone \\u{1b}")
    h.eq(table.concat(find_call(calls(), "assign"), "|"), "assign|--|YT-3|--everyone \27")
  end,

  the_float_escapes_its_title_and_lines_and_ignores_modelines = function(h)
    vim.o.modeline = true
    require("tracker.float").show("Tracker: " .. HOSTILE, { HOSTILE, "vim: set ts=3 :" })
    local buf = vim.api.nvim_get_current_buf()
    local win = vim.api.nvim_get_current_win()
    h.eq(vim.api.nvim_buf_get_lines(buf, 0, -1, false)[1], SHOWN)
    h.eq(vim.bo[buf].modeline, false)
    h.eq(vim.bo[buf].tabstop, 8)
    local title = vim.api.nvim_win_get_config(win).title
    local text = type(title) == "table" and table.concat(vim.tbl_map(function(chunk)
      return chunk[1]
    end, title)) or title
    h.eq(text, " Tracker: " .. SHOWN .. " ")
    vim.api.nvim_win_close(win, true)
    h.eq(vim.g.pwned, nil)
  end,

  made_by_is_escaped = function(h)
    h.fake({
      { args = "--json activity -- YT-3", stdout = json("activity", {
        project = PROJECT,
        entries = { { actor = EVE, actor_name = HOSTILE, changes = { { change = "task_created" } } } },
      }) },
      { args = "share members", stdout = members() },
      { args = "view -- YT-3", stdout = "x\nAssigned to:        none\n" },
    })
    local shown
    require("tracker.float").show = function(_, lines)
      shown = lines
    end
    tracker().view("YT-3")
    h.wait(function()
      return shown ~= nil
    end)
    package.loaded["tracker.float"] = nil
    h.eq(shown[3], "Made by:            " .. SHOWN)
  end,

  the_capture_float_ignores_modelines = function(h)
    h.home()
    vim.o.modeline = true
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    local buf = template(h)
    h.eq(vim.bo[buf].modeline, false)
    vim.cmd("stopinsert")
    vim.cmd("normal q")
    vim.cmd("bwipeout!")
  end,

  cli_output_is_escaped_in_notifications = function(h)
    h.home()
    h.fake({ { args = "add", stdout = "added \27[2J YT-1\n", stderr = "warning: \226\128\174odd\n" } })
    tracker().add("x")
    h.wait(function()
      return #h.notifications == 2
    end, vim.inspect(h.notifications))
    h.eq(h.notifications[1].msg, "added \\u{1b}[2J YT-1")
    h.eq(h.notifications[2].msg, "warning: \\u{202e}odd")
    no_hostile_notifications(h)
  end,

  command_line_text_is_not_expanded_or_split = function(h)
    h.home()
    vim.cmd("Tracker add 100% done #1 <cword> | let g:pwned = 1")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(cli().run_sync({ "view", "INBOX-1" }, { json = true }).data.result.data.title, "100% done #1 <cword> | let g:pwned = 1")
    h.eq(vim.g.pwned, nil)
  end,

  health_escapes_what_the_cli_reports = function(h)
    h.home()
    h.fake({
      {
        args = "config path",
        stdout = json("config_paths", { config = "/c\n", database = "/d\27", project = HOSTILE, project_file = "/p/.tracker.toml" }),
      },
    })
    local recorded = {}
    local saved = {}
    for _, level in ipairs({ "start", "ok", "warn", "error", "info" }) do
      saved[level] = vim.health[level]
      vim.health[level] = function(msg)
        table.insert(recorded, msg)
      end
    end
    local ok, err = pcall(require("tracker.health").check)
    for level, fn in pairs(saved) do
      vim.health[level] = fn
    end
    assert(ok, err)
    for _, msg in ipairs(recorded) do
      h.ok(not has_control(msg), vim.inspect(msg))
    end
    h.ok(vim.tbl_contains(recorded, "project " .. SHOWN .. " from /p/.tracker.toml"), vim.inspect(recorded))
  end,

  -- Warnings: the CLI prints one warning line on stderr, before an error.

  every_warning_line_is_shown = function(h)
    h.home()
    h.fake({
      {
        args = "start",
        stdout = "active INBOX-1\n",
        stderr = "warning: INBOX-1 is already active\nwarning: an invitation to a shared project waits for an answer; run tracker share invites\n",
      },
    })
    tracker().start("INBOX-1")
    h.wait(function()
      return #h.notifications == 3
    end, vim.inspect(h.notifications))
    h.eq(h.notifications[2].msg, "warning: INBOX-1 is already active")
    h.eq(h.notifications[3].msg, "warning: an invitation to a shared project waits for an answer; run tracker share invites")
    h.eq(h.notifications[3].level, vim.log.levels.WARN)
  end,

  a_warning_before_an_error_is_shown_and_not_taken_for_it = function(h)
    h.home()
    h.fake({
      {
        args = "start",
        stderr = "warning: sync is failing: relay error: 503; run tracker sync status\nerror: task NOPE-1 was not found\n",
        code = 3,
      },
    })
    tracker().start("NOPE-1")
    h.wait(function()
      return #h.notifications == 2
    end, vim.inspect(h.notifications))
    h.eq(h.notifications[1].msg, "warning: sync is failing: relay error: 503; run tracker sync status")
    h.eq(h.notifications[1].level, vim.log.levels.WARN)
    h.eq(h.notifications[2].msg, "task NOPE-1 was not found")
    h.eq(h.notifications[2].level, vim.log.levels.ERROR)
  end,

  a_fault_after_a_warning_is_the_error = function(h)
    h.fake({
      { args = "view", stderr = "warning: sync is failing: offline; run tracker sync status\nrun tracker command: database is locked\n", code = 1 },
    })
    local r = cli().run_sync({ "view", "INBOX-1" }, {})
    h.eq(r.error, "run tracker command: database is locked")
    h.eq(table.concat(r.warnings, "|"), "warning: sync is failing: offline; run tracker sync status")
  end,

  -- tracker says some warnings once, such as that this device was removed:
  -- whichever run of an action gets one, it is shown.
  a_warning_said_once_to_a_lookup_is_shown = function(h)
    h.home()
    cli().run_sync({ "add", "plain" }, {})
    local once = "warning: this device was removed from your account on 2026-12-24; its tasks stay here and no longer sync"
    h.fake({ { args = "activity", stderr = once .. "\nerror: nothing\n", code = 3 } })
    local shown = {}
    require("tracker.float").show = function(title, lines)
      table.insert(shown, title)
    end
    tracker().view("INBOX-1")
    h.wait(function()
      return #shown == 1
    end)
    package.loaded["tracker.float"] = nil
    h.eq(#h.notifications, 1, vim.inspect(h.notifications))
    h.eq(h.notifications[1].msg, once)
    h.eq(h.notifications[1].level, vim.log.levels.WARN)
  end,

  a_warning_every_run_of_an_action_repeats_is_shown_once = function(h)
    h.home()
    cli().run_sync({ "add", "plain" }, {})
    local failing = "warning: sync is failing: offline; run tracker sync status"
    h.fake({
      { args = "activity", stderr = failing .. "\nerror: nothing\n", code = 3 },
      { args = "view", stdout = "INBOX-1 plain\n", stderr = failing .. "\n" },
    })
    local shown = {}
    require("tracker.float").show = function(title, lines)
      table.insert(shown, title)
    end
    tracker().view("INBOX-1")
    h.wait(function()
      return #shown == 1
    end)
    package.loaded["tracker.float"] = nil
    h.eq(#h.notifications, 1, vim.inspect(h.notifications))
    h.eq(h.notifications[1].msg, failing)
  end,

  warnings_of_json_commands_are_shown = function(h)
    h.home()
    cli().run_sync({ "add", "listed" }, {})
    h.fake({
      {
        args = "--json next",
        stdout = json("tasks", { { id = "1", name = "INBOX-1", project = PROJECT, title = "listed" } }),
        stderr = "warning: an invitation to a shared project waits for an answer; run tracker share invites\n",
      },
    })
    local shown = stub_select()
    tracker().next()
    wait_shown(h, shown)
    h.eq(shown.texts[1], "INBOX-1 listed")
    h.eq(h.notifications[1].msg, "warning: an invitation to a shared project waits for an answer; run tracker share invites")
    h.eq(h.notifications[1].level, vim.log.levels.WARN)
  end,

  -- Capture into a shared project.

  capture_into_a_shared_project_asks_first = function(h)
    h.home()
    local calls = h.fake({
      { args = "--json project", stdout = json("project", { id = PROJECT, key = "YT", name = "YouTube channel" }) },
      { args = "share members", stdout = json("members", {
        project = PROJECT,
        project_name = "YouTube channel",
        people = {
          { person = ME, name = "Ray", share_code = "c1", me = true, owner = true, state = "owner" },
          { person = EVE, name = "Eve", share_code = "c2", me = false, owner = false, state = "accepted" },
          { person = "x", name = vim.NIL, share_code = "c3", me = false, owner = false, state = "invited" },
        },
      }) },
    })
    local answer = "Cancel"
    local shown = stub_select(function(texts)
      return vim.fn.index(texts, answer) + 1
    end)
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    local buf = template(h)
    save_with_title(buf, "Look at alpha")
    wait_shown(h, shown)
    h.eq(shown.prompt, "YouTube channel is shared with 2 other people, who will read this task's notes: the file, its lines and any link. Add it there?")
    h.eq(find_call(calls(), "add"), nil, "cancel adds nothing")
    h.ok(vim.api.nvim_buf_is_valid(buf), "the float stays open after cancel")

    answer = "Add"
    shown.texts = nil
    vim.api.nvim_set_current_buf(buf)
    save_with_title(buf, "Look at alpha")
    h.wait(function()
      return h.last() ~= nil
    end, "add after confirming")
    h.ok(find_call(calls(), "add"), vim.inspect(calls()))
    vim.cmd("bwipeout!")
  end,

  the_question_can_be_turned_off = function(h)
    h.home()
    local calls = h.fake({
      { args = "--json project", stdout = json("project", { id = PROJECT, key = "YT", name = "YouTube channel" }) },
      { args = "share members", stdout = members() },
    })
    tracker().setup({ keymaps = false, confirm_shared_capture = false })
    local shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "No question")
    h.wait(function()
      return h.last() ~= nil
    end, "the task was not added")
    h.ok(find_call(calls(), "add"), vim.inspect(calls()))
    tracker().setup({ keymaps = false, confirm_shared_capture = true })
    h.eq(shown.texts, nil)
    h.eq(find_call(calls(), "members"), nil, "no need to ask who shares it")
    vim.cmd("bwipeout!")
  end,

  capture_into_a_project_that_is_not_shared_asks_nothing = function(h)
    h.home()
    local shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "Mine alone")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(h.last().msg, "added INBOX-1")
    h.eq(shown.texts, nil)
    vim.cmd("bwipeout!")
  end,

  capture_asks_about_the_session_project = function(h)
    h.home()
    local calls = h.fake({ { args = "share members", stdout = members() } })
    tracker().session_project = "YouTube channel"
    local shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "In the session project")
    wait_shown(h, shown)
    h.ok(shown.prompt:find("^" .. vim.pesc(SHOWN) .. " is shared with 1 other person,"), shown.prompt)
    h.eq(table.concat(find_call(calls(), "members"), "|"), "--json|share|members|--|YouTube channel")
    vim.cmd("bwipeout!")
  end,

  -- What the CLI says about sharing, and values that look like options.

  a_project_name_starting_with_a_dash_is_never_an_option = function(h)
    h.home()
    local calls = h.fake({ { args = "share members", stdout = members() } })
    tracker().session_project = "--help"
    local shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "In a project named like an option")
    wait_shown(h, shown)
    for _, call in ipairs(calls()) do
      for i, arg in ipairs(call) do
        if arg == "--help" then
          h.eq(call[i - 1], "--", "after -- in " .. table.concat(call, "|"))
        end
      end
    end
    h.ok(find_call(calls(), "members"), vim.inspect(calls()))
    vim.cmd("bwipeout!")
  end,

  task_names_are_passed_after_a_double_dash = function(h)
    h.home()
    local calls = h.fake({
      { args = "activity", stdout = json("activity", { project = PROJECT, entries = {} }) },
      { args = "start", stdout = "active YT-3\n" },
      { args = "done", stdout = "done YT-3\n" },
      { args = "view", stdout = "x\n" },
    })
    local viewed = false
    require("tracker.float").show = function()
      viewed = true
    end
    -- One at a time: the fake's log lines of concurrent calls can mix.
    tracker().view("YT-3")
    h.wait(function()
      return viewed
    end, vim.inspect(calls()))
    local function notified(message)
      return function()
        return vim.tbl_contains(vim.tbl_map(function(n)
          return n.msg
        end, h.notifications), message)
      end
    end
    tracker().start("YT-3")
    h.wait(notified("active YT-3"), vim.inspect(h.notifications))
    tracker().done("YT-3")
    h.wait(notified("done YT-3"), vim.inspect(h.notifications))
    package.loaded["tracker.float"] = nil
    for _, call in ipairs(calls()) do
      h.eq(call[#call - 1], "--", vim.inspect(calls()))
    end
  end,

  capture_decides_from_the_project_s_shared_field = function(h)
    h.home()
    local project = { id = PROJECT, key = "YT", name = HOSTILE, shared = true, role = "member", people = 3 }
    local calls = h.fake({ { args = "--json project", stdout = json("project", project) } })
    local shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "Shared")
    wait_shown(h, shown)
    h.ok(shown.prompt:find("^" .. vim.pesc(SHOWN) .. " is shared with 2 other people,"), shown.prompt)
    h.eq(find_call(calls(), "members"), nil, "no need for share members")
    vim.cmd("bwipeout!")

    project.shared, project.people, project.name = false, 1, "Mine"
    calls = h.fake({ { args = "--json project", stdout = json("project", project) }, { args = "add", stdout = "added YT-1" } })
    shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "Not shared")
    h.wait(function()
      return h.last() ~= nil and h.last().msg == "added YT-1"
    end, vim.inspect(h.notifications))
    h.eq(shown.texts, nil, "nothing to ask")
    h.eq(find_call(calls(), "members"), nil)
    vim.cmd("bwipeout!")
  end,

  the_session_project_s_sharing_comes_from_project_json = function(h)
    h.home()
    local calls = h.fake({
      {
        args = "project key",
        stdout = json("project", { id = PROJECT, key = "YT", name = "YouTube channel", shared = true, role = "owner", people = 2 }),
      },
    })
    tracker().session_project = "YT"
    local shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "Session")
    wait_shown(h, shown)
    h.ok(shown.prompt:find("^YouTube channel is shared with 1 other person,"), shown.prompt)
    h.eq(table.concat(find_call(calls(), "key"), "|"), "--json|project|key|--|YT")
    h.eq(find_call(calls(), "members"), nil)
    vim.cmd("bwipeout!")
  end,

  a_failure_other_than_sync_not_enabled_still_asks = function(h)
    h.home()
    h.fake({
      { args = "--json project", stdout = json("project", { id = PROJECT, key = "YT", name = "YouTube channel" }) },
      { args = "share members", stderr = "error: unexpected argument '--x' found\n", code = 2 },
    })
    local shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "Unknown")
    wait_shown(h, shown)
    h.ok(shown.prompt:find("^Could not tell whether the project is shared"), shown.prompt)
    vim.cmd("bwipeout!")

    -- An older CLI without sync: nothing is shared.
    local calls = h.fake({
      { args = "--json project", stdout = json("project", { id = PROJECT, key = "YT", name = "YouTube channel" }) },
      { args = "share members", stderr = "error: sync is not enabled; run tracker sync enable\n", code = 2 },
      { args = "add", stdout = "added YT-1" },
    })
    shown = stub_select()
    select_lines(a_file(), 1, 1)
    tracker().add_selection()
    save_with_title(template(h), "Not shared")
    h.wait(function()
      return find_call(calls(), "add") ~= nil
    end, vim.inspect(calls()))
    h.eq(shown.texts, nil)
    vim.cmd("bwipeout!")
  end,
}
