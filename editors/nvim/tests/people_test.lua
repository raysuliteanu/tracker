-- Assignment and people. A shared project needs a relay and a second
-- account, so its output comes from h.fake, shaped as the CLI prints it.
local function cli()
  return require("tracker.cli")
end

local function tracker()
  return require("tracker")
end

local PROJECT = "aaaaaaaa-0000-4000-8000-000000000001"
local ME = "11111111-0000-4000-8000-000000000001"
local DANA = "22222222-0000-4000-8000-000000000002"
local PAT = "33333333-0000-4000-8000-000000000003"
local STALE = "44444444-0000-4000-8000-000000000004"
local DANA_CODE = "tracker-share-1-4k2m9-a7c3d-aaaaa-bbbbb-ccccc-ddddd-eeeee-fffff-ggggg-hhhhh-iiiii"
local PAT_CODE = "tracker-share-1-p5r7t-k3m8n-aaaaa-bbbbb-ccccc-ddddd-eeeee-fffff-ggggg-hhhhh-iiiii"

--- `data` as tracker --json prints a result of `kind`.
local function json(kind, data)
  return vim.json.encode({ schema_version = 1, result = { kind = kind, data = data } })
end

local function person(id, name, code, state, me)
  return { person = id, name = name, share_code = code, me = me or false, owner = state == "owner", state = state }
end

--- `share members` of PROJECT: me (the owner), Dana, and Pat, invited.
local function members(people)
  return json("members", {
    project = PROJECT,
    project_name = "YouTube channel",
    people = people or {
      person(ME, "Ray", "tracker-share-1-9d0c1-aaaaa", "owner", true),
      person(DANA, "Dana", DANA_CODE, "accepted"),
      person(PAT, vim.NIL, PAT_CODE, "invited"),
    },
  })
end

local function task(name, title, assignee, extra)
  return vim.tbl_extend("force", {
    id = name .. "-id",
    name = name,
    project = PROJECT,
    title = title,
    status = "pending",
    labels = {},
    assignee = assignee or vim.NIL,
  }, extra or {})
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

local function wait_shown(h, shown)
  h.wait(function()
    return shown.texts ~= nil
  end, "the picker was not shown: " .. vim.inspect(h.notifications))
end

local function cursor_on(line, col)
  vim.cmd("enew!")
  vim.api.nvim_buf_set_lines(0, 0, -1, false, { line })
  vim.api.nvim_win_set_cursor(0, { 1, col - 1 })
end

local function find_call(calls, first)
  for _, call in ipairs(calls) do
    if vim.tbl_contains(call, first) then
      return call
    end
  end
end

return {
  rows_say_who_a_task_is_for_in_a_shared_project = function(h)
    h.fake({
      {
        args = "--json next",
        stdout = json("tasks", {
          task("YT-1", "nobody's"),
          task("YT-2", "mine", ME),
          task("YT-3", "Dana's", DANA),
          task("YT-4", "Pat's", PAT),
          task("YT-5", "stale", STALE),
          task("YT-6", "waits", vim.NIL, { blocked_by = { { id = "x", name = "YT-3", title = "Dana's", assignee = DANA } } }),
        }),
      },
      { args = "share members -- " .. PROJECT, stdout = members() },
    })
    local shown = stub_select()
    tracker().next()
    wait_shown(h, shown)
    h.eq(shown.texts[1], "YT-1 nobody's")
    h.eq(shown.texts[2], "YT-2 mine [assigned to me]")
    h.eq(shown.texts[3], "YT-3 Dana's [assigned to Dana]")
    h.eq(shown.texts[4], "YT-4 Pat's [assigned to tracker-share-1-p5r7t-k3m8n…]")
    h.eq(shown.texts[5], "YT-5 stale [assigned to unknown person (44444444)]")
    h.eq(shown.texts[6], "YT-6 waits [blocked by: Dana's (Dana)]")
  end,

  people_are_asked_for_once_a_session = function(h)
    local calls = h.fake({
      { args = "--json next", stdout = json("tasks", { task("YT-3", "Dana's", DANA) }) },
      { args = "share members -- " .. PROJECT, stdout = members() },
    })
    for _ = 1, 2 do
      local shown = stub_select()
      tracker().next()
      wait_shown(h, shown)
      h.eq(shown.texts[1], "YT-3 Dana's [assigned to Dana]")
    end
    local asked = vim.tbl_filter(function(call)
      return vim.tbl_contains(call, "members")
    end, calls())
    h.eq(#asked, 1, vim.inspect(calls()))
  end,

  unassigned_lists_ask_for_no_people = function(h)
    h.home()
    local calls = h.fake({})
    cli().run_sync({ "add", "alone" }, {})
    local shown = stub_select()
    tracker().next()
    wait_shown(h, shown)
    h.eq(shown.texts[1], "INBOX-1 alone")
    h.eq(find_call(calls(), "members"), nil, "no share members for unassigned tasks")
  end,

  in_a_project_that_is_not_shared_the_assignee_is_me = function(h)
    h.home()
    cli().run_sync({ "add", "mine", "--for", "me" }, {})
    local shown = stub_select()
    tracker().next()
    wait_shown(h, shown)
    h.eq(shown.texts[1], "INBOX-1 mine [assigned to me]")
  end,

  next_asks_for_everyone_or_one_person = function(h)
    h.home()
    local calls = h.fake({})
    cli().run_sync({ "add", "mine", "--for", "me" }, {})
    cli().run_sync({ "add", "nobody's" }, {})

    local shown = stub_select()
    vim.cmd("Tracker next --for me")
    wait_shown(h, shown)
    h.eq(shown.prompt, "Tracker: next for me")
    h.eq(#shown.texts, 1, vim.inspect(shown.texts))
    h.ok(find_call(calls(), "--for=me"), vim.inspect(calls()))

    shown = stub_select()
    vim.cmd("Tracker next --everyone")
    wait_shown(h, shown)
    h.eq(shown.prompt, "Tracker: next (everyone)")
    h.eq(#shown.texts, 2)
    h.ok(find_call(calls(), "--everyone"), vim.inspect(calls()))
  end,

  next_refuses_other_arguments = function(h)
    h.home()
    vim.cmd("Tracker next --bogus")
    h.eq(h.last().level, vim.log.levels.ERROR)
    h.ok(h.last().msg:find("--everyone", 1, true), h.last().msg)
  end,

  assign_and_unassign_a_named_task = function(h)
    h.home()
    cli().run_sync({ "add", "take it" }, {})
    vim.cmd("Tracker assign INBOX-1 me")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(h.last().msg, "assigned INBOX-1 to me")
    h.ok(cli().run_sync({ "view", "INBOX-1" }, { json = true }).data.result.data.assignee ~= vim.NIL)
    vim.cmd("Tracker unassign INBOX-1")
    h.wait(function()
      return #h.notifications == 2
    end)
    h.eq(h.last().msg, "unassigned INBOX-1")
    h.eq(cli().run_sync({ "view", "INBOX-1" }, { json = true }).data.result.data.assignee, vim.NIL)
  end,

  assign_takes_the_task_under_the_cursor = function(h)
    h.home()
    cli().run_sync({ "add", "take it" }, {})
    cursor_on("see INBOX-1", 6)
    vim.cmd("Tracker assign me")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(h.last().msg, "assigned INBOX-1 to me")
  end,

  without_a_person_assign_offers_me_in_a_project_that_is_not_shared = function(h)
    h.home()
    cli().run_sync({ "add", "take it" }, {})
    local shown = stub_select(function()
      return 1
    end)
    tracker().assign("INBOX-1")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(table.concat(shown.texts, "|"), "me")
    h.eq(shown.prompt, "Tracker: assign INBOX-1 to")
    h.eq(h.last().msg, "assigned INBOX-1 to me")
  end,

  without_a_person_assign_offers_the_project_s_people = function(h)
    local calls = h.fake({
      { args = "--json view -- YT-3", stdout = json("task_details", task("YT-3", "Dana's")) },
      { args = "share members -- " .. PROJECT, stdout = members() },
      { args = "assign", stdout = "assigned YT-3 to Dana" },
    })
    local shown = stub_select(function(texts)
      for i, text in ipairs(texts) do
        if text:find("^Dana") then
          return i
        end
      end
    end)
    tracker().assign("YT-3")
    h.wait(function()
      return h.last() ~= nil
    end, "no notification")
    h.eq(table.concat(shown.texts, "|"), "me (Ray, owner)|Dana|tracker-share-1-p5r7t-k3m8n… (invited, not accepted)")
    h.eq(h.last().msg, "assigned YT-3 to Dana")
    h.eq(table.concat(find_call(calls(), "assign"), " "), "assign -- YT-3 Dana")
  end,

  a_removed_person_is_not_offered_but_still_named_in_lists = function(h)
    local removed = members({
      person(ME, "Ray", "tracker-share-1-9d0c1-aaaaa", "owner", true),
      person(DANA, "Dana", DANA_CODE, "removed"),
      person(PAT, vim.NIL, PAT_CODE, "removed"),
    })
    h.fake({
      { args = "--json view -- YT-3", stdout = json("task_details", task("YT-3", "x")) },
      { args = "share members -- " .. PROJECT, stdout = removed },
      { args = "--json next", stdout = json("tasks", { task("YT-4", "Dana's", DANA) }) },
    })
    local shown = stub_select()
    tracker().assign("YT-3")
    wait_shown(h, shown)
    h.eq(table.concat(shown.texts, "|"), "me (Ray, owner)")

    require("tracker.people").cache = {}
    shown = stub_select()
    tracker().next()
    wait_shown(h, shown)
    h.eq(shown.texts[1], "YT-4 Dana's [assigned to Dana]")
  end,

  a_name_two_people_share_is_passed_as_a_share_code = function(h)
    local calls = h.fake({
      { args = "--json view -- YT-3", stdout = json("task_details", task("YT-3", "x")) },
      {
        args = "share members -- " .. PROJECT,
        stdout = members({
          person(ME, "Ray", "tracker-share-1-9d0c1-aaaaa", "owner", true),
          person(DANA, "Dana", DANA_CODE, "accepted"),
          person(PAT, "dana", PAT_CODE, "accepted"),
        }),
      },
      { args = "assign", stdout = "assigned YT-3 to dana" },
    })
    stub_select(function()
      return 3
    end)
    tracker().assign("YT-3")
    h.wait(function()
      return h.last() ~= nil
    end)
    h.eq(table.concat(find_call(calls(), "assign"), " "), "assign -- YT-3 " .. PAT_CODE)
  end,

  aliased_task_names_resolve_under_the_cursor = function(h)
    -- A local alias is a key like any other, with digits after the first
    -- letter, such as YT2 or TUBE.
    for _, case in ipairs({ { "see YC2-14 now", 6, "YC2-14" }, { "(TUBE-3.a1)", 3, "TUBE-3.a1" }, { "yc-7", 1, "yc-7" } }) do
      cursor_on(case[1], case[2])
      h.eq(tracker().task_under_cursor(), case[3], case[1])
    end
  end,

  the_view_says_who_made_a_task_in_a_shared_project = function(h)
    h.fake({
      { args = "--json activity -- YT-3", stdout = json("activity", {
        project = PROJECT,
        task = "YT-3-id",
        entries = {
          { actor = DANA, actor_name = "Dana", op_kind = "task.create", changes = { { change = "task_created", task = "YT-3-id" } } },
          { actor = ME, actor_name = "me", op_kind = "task.set", changes = { { change = "task_field", task = "YT-3-id" } } },
        },
      }) },
      { args = "share members -- " .. PROJECT, stdout = members() },
      { args = "view -- YT-3", stdout = "Dana's\nName:               YT-3\nAssigned to:        me\nNotes:              none\n" },
    })
    local shown = {}
    require("tracker.float").show = function(title, lines)
      table.insert(shown, lines)
    end
    tracker().view("YT-3")
    h.wait(function()
      return #shown == 1
    end)
    package.loaded["tracker.float"] = nil
    h.eq(table.concat(shown[1], "\n"), "Dana's\nName:               YT-3\nAssigned to:        me\nMade by:            Dana\nNotes:              none")
  end,

  the_view_of_a_task_in_a_project_that_is_not_shared_is_the_cli_s = function(h)
    h.home()
    cli().run_sync({ "add", "plain" }, {})
    local shown = {}
    require("tracker.float").show = function(title, lines)
      table.insert(shown, table.concat(lines, "\n"))
    end
    tracker().view("INBOX-1")
    h.wait(function()
      return #shown == 1
    end)
    package.loaded["tracker.float"] = nil
    h.eq(shown[1], (cli().run_sync({ "view", "INBOX-1" }, {}).stdout:gsub("\n$", "")))
  end,

  assign_is_a_subcommand_with_help = function(h)
    local names = vim.fn.getcompletion("Tracker ", "cmdline")
    h.ok(vim.tbl_contains(names, "assign") and vim.tbl_contains(names, "unassign"), vim.inspect(names))
    h.eq(table.concat(vim.fn.getcompletion("Tracker next --", "cmdline"), " "), "--everyone --for")
    local help = table.concat(vim.fn.readfile(h.root .. "/doc/tracker.txt"), "\n")
    h.ok(help:find("*:Tracker-assign*", 1, true), "help tag :Tracker-assign")
  end,

  rows_use_the_names_the_cli_gives_without_asking_for_people = function(h)
    local calls = h.fake({
      {
        args = "--json next",
        stdout = json("tasks", {
          task("YT-2", "mine", ME, { assignee_name = "me", assigned_to_me = true }),
          task("YT-3", "Dana's", DANA, { assignee_name = "Dana", assigned_to_me = false }),
          task("YT-6", "waits", vim.NIL, {
            assignee_name = vim.NIL,
            assigned_to_me = false,
            blocked_by = { { id = "x", name = "YT-3", title = "Dana's", assignee = DANA, assignee_name = "Dana", assigned_to_me = false } },
          }),
        }),
      },
      { args = "share members", stdout = members() },
    })
    local shown = stub_select()
    tracker().next()
    wait_shown(h, shown)
    h.eq(shown.texts[1], "YT-2 mine [assigned to me]")
    h.eq(shown.texts[2], "YT-3 Dana's [assigned to Dana]")
    h.eq(shown.texts[3], "YT-6 waits [blocked by: Dana's (Dana)]")
    h.eq(find_call(calls(), "members"), nil, vim.inspect(calls()))
  end,

  made_by_asks_the_project_whether_it_is_shared = function(h)
    local calls = h.fake({
      { args = "--json activity", stdout = json("activity", {
        project = PROJECT,
        task = "YT-3-id",
        entries = { { actor = DANA, actor_name = "Dana", changes = { { change = "task_created" } } } },
      }) },
      { args = "project key", stdout = json("project", { id = PROJECT, key = "YT", name = "YouTube channel", shared = true, role = "owner", people = 2 }) },
      { args = "view", stdout = "Dana's\nAssigned to:        me\n" },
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
    h.eq(shown[3], "Made by:            Dana")
    h.eq(find_call(calls(), "members"), nil, vim.inspect(calls()))
  end,
}
