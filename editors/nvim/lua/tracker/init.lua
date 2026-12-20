--- Tracker in Neovim: commands and keymaps over the tracker CLI. See
--- :help tracker.
local cli = require("tracker.cli")

local M = {}

M.options = {
  keymaps = true,
  prefix = "<leader>T",
  picker_keys = { start = { "s", "<A-s>" }, done = { "d", "<A-x>" } },
}

local function notify_error(message)
  vim.notify(message, vim.log.levels.ERROR, { title = "Tracker" })
end

--- Runs tracker and notifies its first line and any warnings, or its error.
local function run_and_notify(args, then_)
  cli.run(args, {}, function(r)
    if r.ok then
      vim.notify(r.message or "", vim.log.levels.INFO, { title = "Tracker" })
      -- Such as "INBOX-1 is already active ...; someone else may be working on it".
      local warning = vim.trim(r.stderr)
      if warning ~= "" then
        vim.notify(warning, vim.log.levels.WARN, { title = "Tracker" })
      end
      if then_ then
        then_(r)
      end
    else
      notify_error(r.error)
    end
  end)
end

local function lines(text)
  return vim.split(text:gsub("\n+$", ""), "\n", { plain = true })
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

local pick_from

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
    run_and_notify({ "add", "--", title })
    return
  end
  vim.ui.input({ prompt = "Task: " }, function(input)
    if input and input ~= "" then
      run_and_notify({ "add", "--", input })
    end
  end)
end

---@param task string|nil
function M.view(task)
  with_task(task, "view", function(name)
    cli.run({ "view", name }, {}, function(r)
      if r.ok then
        require("tracker.float").show("Tracker: " .. name, lines(r.stdout))
      else
        notify_error(r.error)
      end
    end)
  end)
end

---@param task string|nil
---@param after fun()|nil called once tracker succeeds
function M.start(task, after)
  with_task(task, "start", function(name)
    run_and_notify({ "start", name }, after)
  end)
end

---@param task string|nil
---@param after fun()|nil called once tracker succeeds
function M.done(task, after)
  with_task(task, "finish", function(name)
    run_and_notify({ "done", name }, after)
  end)
end

--- Shows tracker config show and tracker config path together.
function M.config()
  cli.run({ "config", "show" }, {}, function(show)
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
  cli.run(args, { json = true }, function(r)
    if not r.ok then
      return notify_error(r.error)
    end
    if #r.data.result.data == 0 then
      return vim.notify("no tasks", vim.log.levels.INFO, { title = "Tracker" })
    end
    require("tracker.picker").pick(title, r.data.result.data, {
      view = confirm or function(item)
        M.view(item.name)
      end,
      start = function(item, after)
        M.start(item.name, after)
      end,
      done = function(item, after)
        M.done(item.name, after)
      end,
    }, function(done)
      cli.run(args, { json = true }, function(again)
        done(again.ok and again.data.result.data or {})
      end)
    end)
  end)
end

--- Open tasks in rank order, in a picker.
function M.next()
  pick_from({ "next" }, "Tracker: next")
end

---@param text string|nil asked for when nil
function M.find(text)
  if text and text ~= "" then
    return pick_from({ "find", text }, "Tracker: find " .. text)
  end
  vim.ui.input({ prompt = "Find: " }, function(input)
    if input and input ~= "" then
      pick_from({ "find", input }, "Tracker: find " .. input)
    end
  end)
end

M.subcommands = { "next", "add", "find", "view", "start", "done", "config" }

--- Runs `:Tracker {subcommand} [args]`; no subcommand means next.
---@param args string the text after :Tracker
function M.command(args)
  local sub, rest = args:match("^%s*(%S*)%s*(.-)%s*$")
  rest = rest ~= "" and rest or nil
  if sub == "" or sub == "next" then
    return M.next()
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
}

---@param opts { cmd?: string, env?: table, keymaps?: boolean, prefix?: string, picker_keys?: table }|nil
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
  local has_which_key, which_key = pcall(require, "which-key")
  if has_which_key and which_key.add then
    which_key.add({ { prefix, group = "tracker" } })
  end
end

return M
