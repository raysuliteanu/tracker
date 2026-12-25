--- Tracker in Neovim: commands and keymaps over the tracker CLI. See
--- :help tracker.
local cli = require("tracker.cli")

local M = {}

M.options = {
  keymaps = true,
  prefix = "<leader>T",
  picker_keys = {
    start = { "s", "<A-s>" },
    done = { "d", "<A-x>" },
    assign = { "a", "<A-a>" },
    unassign = { "u", "<A-u>" },
  },
  confirm_shared_capture = true,
}

local escape = cli.escape

--- Notifies `message`, escaped: it can hold names and titles from others.
local function notify(message, level)
  vim.notify(escape(message), level or vim.log.levels.INFO, { title = "Tracker" })
end

local function notify_error(message)
  notify(message, vim.log.levels.ERROR)
end

--- When each warning line was last notified, by its text.
local notified_at = {}

--- How long a warning line that a lookup repeats stays unsaid: tracker prints
--- the line about sync or sharing after every command, and an action runs it
--- more than once.
local REPEAT_MS = 2000

--- Notifies the CLI's warnings, such as "INBOX-1 is already active ..." or
--- the line that says sync or sharing needs attention.
local function notify_warnings(r)
  for _, warning in ipairs(r.warnings) do
    notify(warning, vim.log.levels.WARN)
    notified_at[warning] = vim.uv.now()
  end
end

--- The warnings of lookups, which no caller shows: a line that tracker says
--- once, such as that this device was removed, is notified; one that a run
--- of the same action notified just now is not.
cli.on_warnings = function(warnings)
  local now = vim.uv.now()
  for _, warning in ipairs(warnings) do
    local last = notified_at[warning]
    if not last or now - last > REPEAT_MS then
      notify(warning, vim.log.levels.WARN)
    end
    notified_at[warning] = now
  end
end

--- `opts` for cli.run with a callback that shows the warnings itself.
local function showing_warnings(opts)
  return vim.tbl_extend("force", opts or {}, { shows_warnings = true })
end

--- cli.run, notifying the warnings first.
local function run(args, opts, callback)
  cli.run(args, showing_warnings(opts), function(r)
    notify_warnings(r)
    callback(r)
  end)
end

--- Runs tracker and notifies its first line and any warnings, or its error.
--- `opts` goes to cli.run.
local function run_and_notify(args, then_, opts)
  cli.run(args, showing_warnings(opts), function(r)
    if r.ok then
      notify(r.message or "")
      notify_warnings(r)
      if then_ then
        then_(r)
      end
    else
      notify_warnings(r)
      notify_error(r.error)
    end
  end)
end

--- `args` with `--project=<session project>` after the subcommand, when a
--- session project is set. One argument, so that a project name starting
--- with "-" is not taken for an option.
local function with_project(args)
  local out = vim.deepcopy(args)
  if M.session_project then
    table.insert(out, 2, "--project=" .. M.session_project)
  end
  return out
end

local function lines(text)
  return vim.split(text:gsub("\n+$", ""), "\n", { plain = true })
end

--- Whether `text` is a task name, such as TRK-12, trk-12.5c, or YC2-3 for a
--- shared project with a local alias.
local function is_task_name(text)
  return text:match("^[A-Za-z][A-Za-z0-9]*%-%d+$") ~= nil or text:match("^[A-Za-z][A-Za-z0-9]*%-%d+%.%x+$") ~= nil
end

--- The task name under the cursor, such as TRK-12 or trk-12.5c, or nil.
---@return string|nil
function M.task_under_cursor()
  local line = vim.api.nvim_get_current_line()
  local col = vim.api.nvim_win_get_cursor(0)[2] + 1
  local init = 1
  while true do
    local first, last = line:find("[A-Za-z][A-Za-z0-9]*%-%d+", init)
    if not first then
      return nil
    end
    local suffix = line:match("^%.%x+", last + 1)
    if suffix then
      last = last + #suffix
    end
    if col >= first and col <= last then
      return line:sub(first, last)
    end
    init = last + 1
  end
end

local pick_from, show_picker

--- Calls `action(task)` with `task`, the name under the cursor, or a task
--- chosen in the next picker, where choosing it runs `action` (`verb` names
--- it in the title).
local function with_task(task, verb, action)
  task = task or M.task_under_cursor()
  if task then
    action(task)
  else
    pick_from({ "next" }, "Tracker: " .. verb .. " which task?", function(item)
      action(item.name)
    end)
  end
end

---@param title string|nil asked for when nil
function M.add(title)
  if title and title ~= "" then
    run_and_notify(with_project({ "add", "--", title }))
    return
  end
  vim.ui.input({ prompt = "Task: " }, function(input)
    if input and input ~= "" then
      run_and_notify(with_project({ "add", "--", input }))
    end
  end)
end

--- Calls `proceed` when a task added in `dir` goes to a project that is not
--- shared, or when the user says to add it there anyway: a captured task's
--- notes hold a file path, lines and a permalink, which everyone the project
--- is shared with reads.
local function confirm_shared(dir, proceed)
  if not M.options.confirm_shared_capture then
    return proceed()
  end
  local people = require("tracker.people")
  local function ask(prompt)
    vim.ui.select({ "Add", "Cancel" }, { prompt = escape(prompt) }, function(choice)
      if choice == "Add" then
        proceed()
      end
    end)
  end
  local function decide(sharing, failed)
    if sharing == nil then
      return ask("Could not tell whether the project is shared (" .. failed.error .. "). Add the task there?")
    elseif not sharing.shared then
      return proceed()
    end
    ask(string.format(
      "%s is shared with %d other %s, who will read this task's notes: the file, its lines and any link. Add it there?",
      sharing.name or "The project",
      sharing.others,
      sharing.others == 1 and "person" or "people"
    ))
  end
  if M.session_project then
    return people.sharing(M.session_project, decide)
  end
  run({ "project" }, { json = true, cwd = dir }, function(r)
    if not r.ok then
      return decide(nil, r)
    end
    local project = r.data.result.data
    local said = people.from_project(project)
    if said then
      return decide(said)
    end
    people.sharing(project.id, decide)
  end)
end

--- Adds a task from the last Visual selection: a float opens with its text,
--- file, lines and permalink as notes, to write the title and add.
function M.add_selection()
  local capture = require("tracker.capture")
  local buf = vim.api.nvim_get_current_buf()
  capture.context(buf, capture.selection(), function(ctx)
    capture.edit(capture.notes(ctx), function(title, notes, close)
      local args = { "add" }
      if notes ~= "" then
        vim.list_extend(args, { "--notes", notes })
      end
      vim.list_extend(args, { "--", title })
      confirm_shared(ctx.dir, function()
        -- From the file's directory, so its .tracker.toml chooses the project.
        run_and_notify(with_project(args), close, { cwd = ctx.dir })
      end)
    end)
  end)
end

--- Calls `callback` with who made task `name` when its project is shared,
--- from the activity log, since task JSON does not say; else with nil.
local function made_by(name, callback)
  cli.run({ "activity", "--", name }, { json = true }, function(r)
    if not r.ok then
      return callback(nil)
    end
    local log = r.data.result.data
    require("tracker.people").sharing(log.project, function(sharing)
      if not (sharing and sharing.shared) then
        return callback(nil)
      end
      for _, entry in ipairs(log.entries) do
        for _, change in ipairs(entry.changes or {}) do
          if change.change == "task_created" then
            return callback(entry.actor_name)
          end
        end
      end
      callback(nil)
    end)
  end)
end

---@param task string|nil
function M.view(task)
  with_task(task, "view", function(name)
    run({ "view", "--", name }, {}, function(r)
      if not r.ok then
        return notify_error(r.error)
      end
      local text = lines(r.stdout)
      made_by(name, function(who)
        if who then
          local at = #text + 1
          for i, line in ipairs(text) do
            if line:find("^Assigned to:") then
              at = i + 1
            end
          end
          table.insert(text, at, string.format("%-20s%s", "Made by:", escape(who)))
        end
        require("tracker.float").show("Tracker: " .. name, text)
      end)
    end)
  end)
end

---@param task string|nil
---@param after fun()|nil called once tracker succeeds
function M.start(task, after)
  with_task(task, "start", function(name)
    run_and_notify({ "start", "--", name }, after)
  end)
end

---@param task string|nil
---@param after fun()|nil called once tracker succeeds
function M.done(task, after)
  with_task(task, "finish", function(name)
    run_and_notify({ "done", "--", name }, after)
  end)
end

--- Offers the people of task `name`'s project in a picker and calls
--- `callback` with how to name the one chosen to tracker assign.
local function choose_person(name, callback)
  local people = require("tracker.people")
  run({ "view", "--", name }, { json = true }, function(r)
    if not r.ok then
      return notify_error(r.error)
    end
    people.of(r.data.result.data.project, function(found, failed)
      if found == nil then
        return notify_error(failed.error)
      end
      -- tracker assign refuses a person the owner removed.
      local choices = found and vim.tbl_filter(function(person)
        return person.state ~= "removed"
      end, found) or { { me = true } }
      vim.ui.select(choices, {
        prompt = "Tracker: assign " .. escape(name) .. " to",
        format_item = people.choice,
      }, function(person)
        if person then
          callback(people.argument(choices, person))
        end
      end)
    end, true)
  end)
end

--- Assigns the task to `person`: me, a display name or a share code prefix.
--- Without one, picks from the people of the task's project.
---@param task string|nil
---@param person string|nil
---@param after fun()|nil called once tracker succeeds
function M.assign(task, person, after)
  with_task(task, "assign", function(name)
    if person and person ~= "" then
      return run_and_notify({ "assign", "--", name, person }, after)
    end
    choose_person(name, function(chosen)
      run_and_notify({ "assign", "--", name, chosen }, after)
    end)
  end)
end

---@param task string|nil
---@param after fun()|nil called once tracker succeeds
function M.unassign(task, after)
  with_task(task, "unassign", function(name)
    run_and_notify({ "unassign", "--", name }, after)
  end)
end

--- Shows tracker config show and tracker config path together.
function M.config()
  run({ "config", "show" }, {}, function(show)
    if not show.ok then
      return notify_error(show.error)
    end
    cli.run({ "config", "path" }, {}, function(path)
      if not path.ok then
        return notify_error(path.error)
      end
      local text = vim.list_extend(lines(show.stdout), { "" })
      require("tracker.float").show("Tracker: config", vim.list_extend(text, lines(path.stdout)))
    end)
  end)
end

--- Lists tasks from `tracker --json <args>` in a picker. Choosing one views it,
--- or runs `confirm` when given.
function pick_from(args, title, confirm)
  args = with_project(args)
  if M.session_project then
    title = title .. " (" .. M.session_project .. ")"
  end
  title = escape(title)
  local people = require("tracker.people")
  run(args, { json = true }, function(r)
    if not r.ok then
      return notify_error(r.error)
    end
    if #r.data.result.data == 0 then
      return notify("no tasks")
    end
    people.annotate(r.data.result.data, function(tasks)
      show_picker(title, tasks, args, confirm)
    end)
  end)
end

--- Shows `tasks`, fetched with `args`, in the picker.
function show_picker(title, tasks, args, confirm)
  local people = require("tracker.people")
  require("tracker.picker").pick(title, tasks, {
    view = confirm or function(item)
      M.view(item.name)
    end,
    start = function(item, after)
      M.start(item.name, after)
    end,
    done = function(item, after)
      M.done(item.name, after)
    end,
    assign = function(item, after)
      M.assign(item.name, nil, after)
    end,
    unassign = function(item, after)
      M.unassign(item.name, after)
    end,
  }, function(done)
    cli.run(args, { json = true }, function(again)
      people.annotate(again.ok and again.data.result.data or {}, done)
    end)
  end)
end

--- Open tasks in rank order, in a picker: mine and unassigned ones, as
--- tracker next shows them, or with `which` "--everyone" or "--for {person}".
---@param which string|nil
function M.next(which)
  which = vim.trim(which or "")
  if which == "" then
    return pick_from({ "next" }, "Tracker: next")
  elseif which == "--everyone" then
    return pick_from({ "next", "--everyone" }, "Tracker: next (everyone)")
  end
  local person = which:match("^%-%-for[=%s]%s*(.-)$")
  if person and person ~= "" then
    return pick_from({ "next", "--for=" .. person }, "Tracker: next for " .. person)
  end
  notify_error("next takes --everyone or --for {person}, not " .. which)
end

---@param text string|nil asked for when nil
function M.find(text)
  if text and text ~= "" then
    return pick_from({ "find", "--", text }, "Tracker: find " .. text)
  end
  vim.ui.input({ prompt = "Find: " }, function(input)
    if input and input ~= "" then
      pick_from({ "find", "--", input }, "Tracker: find " .. input)
    end
  end)
end

--- The project for add, next and find in this Neovim session, or nil for the
--- one tracker chooses (a .tracker.toml, else default_project).
M.session_project = nil

local function notify_session_project(name)
  notify("project " .. name .. " for this Neovim session")
end

--- Says which project applies without a session project, and why.
local function notify_cleared(default)
  cli.run({ "config", "path" }, { json = true }, function(paths)
    local file = paths.ok and paths.data.result.data.project_file
    if file then
      return notify("no session project: using " .. default .. " from " .. file)
    end
    cli.run({ "config", "show" }, { json = true }, function(show)
      local configured = show.ok and show.data.result.data.values.default_project
      local where = configured and "from default_project in the config" or "(no default project)"
      notify("no session project: using " .. default .. " " .. where)
    end)
  end)
end

--- Sets the session project to `name`, or, without one, offers the projects
--- in a picker whose first entry clears it.
---@param name string|nil
function M.project(name)
  if name and name ~= "" then
    M.session_project = name
    return notify_session_project(name)
  end
  run({ "project", "list" }, { json = true }, function(r)
    if not r.ok then
      return notify_error(r.error)
    end
    local default = "the Inbox"
    local items = { { clear = true } }
    for _, entry in ipairs(r.data.result.data) do
      if entry.default then
        default = entry.name
      end
      table.insert(items, entry)
    end
    vim.ui.select(items, {
      prompt = "Tracker: project for this session",
      format_item = function(item)
        if item.clear then
          return "No session project"
        end
        local text = string.format("%s %s (%d open)", escape(item.key), escape(item.name), item.open_tasks)
        if item.default then
          text = text .. " (default)"
        end
        if M.session_project and (item.name == M.session_project or item.key == M.session_project) then
          text = text .. " (session)"
        end
        return text
      end,
    }, function(item)
      if not item then
        return
      end
      if item.clear then
        M.session_project = nil
        return notify_cleared(default)
      end
      M.session_project = item.name
      notify_session_project(item.name)
    end)
  end)
end

M.subcommands = { "next", "add", "find", "view", "start", "done", "assign", "unassign", "project", "config" }

--- Runs `:Tracker {subcommand} [args]`; no subcommand means next.
---@param args string the text after :Tracker
function M.command(args)
  local sub, rest = args:match("^%s*(%S*)%s*(.-)%s*$")
  rest = rest ~= "" and rest or nil
  if sub == "" or sub == "next" then
    return M.next(rest)
  elseif sub == "assign" then
    -- The task first, when there is one, then the person, who may have
    -- spaces in their name.
    local first, person = (rest or ""):match("^(%S+)%s*(.-)$")
    if first and is_task_name(first) then
      return M.assign(first, person)
    end
    return M.assign(nil, rest)
  elseif sub == "config" then
    return M.config()
  elseif vim.tbl_contains(M.subcommands, sub) then
    return M[sub](rest)
  end
  notify_error("unknown subcommand " .. sub .. "; use " .. table.concat(M.subcommands, ", "))
end

local keymap_names = {
  n = { "next", "next" },
  a = { "add", "add a task" },
  f = { "find", "find tasks" },
  v = { "view", "view task" },
  s = { "start", "start task" },
  d = { "done", "finish task" },
  c = { "config", "configuration" },
  p = { "project", "project for this session" },
}

---@param opts { cmd?: string, env?: table, keymaps?: boolean, prefix?: string, picker_keys?: table, confirm_shared_capture?: boolean }|nil
function M.setup(opts)
  opts = opts or {}
  M.options = vim.tbl_deep_extend("force", M.options, opts)
  if opts.cmd then
    cli.config.cmd = opts.cmd
  end
  if opts.env then
    cli.config.env = opts.env
  end
  if not M.options.keymaps then
    return
  end
  local prefix = M.options.prefix
  for key, entry in pairs(keymap_names) do
    vim.keymap.set("n", prefix .. key, function()
      M[entry[1]]()
    end, { desc = "Tracker: " .. entry[2] })
  end
  -- <Esc> first, so the '< and '> marks hold the selection.
  vim.keymap.set("x", prefix .. "a", "<Esc><Cmd>lua require('tracker').add_selection()<CR>", {
    desc = "Tracker: add a task from the selection",
  })
  local has_which_key, which_key = pcall(require, "which-key")
  if has_which_key and which_key.add then
    which_key.add({ { prefix, group = "tracker" } })
  end
end

return M
