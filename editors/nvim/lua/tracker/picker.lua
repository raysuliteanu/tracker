--- Task lists in a picker: snacks.nvim's when it is installed, with a preview
--- and keys to start and finish tasks; otherwise vim.ui.select.
local escape = require("tracker.cli").escape

local M = {}

--- A task as `tracker next` shows it: name, title, who it is assigned to,
--- and open blockers with theirs, escaped, since in a shared project others
--- write them. `assigned_to` comes from people.annotate, escaped.
local function text(task)
  local line = escape(task.name) .. " " .. escape(task.title)
  if task.assigned_to then
    line = line .. " [assigned to " .. task.assigned_to .. "]"
  end
  if task.blocked_by and #task.blocked_by > 0 then
    local titles = vim.tbl_map(function(blocker)
      return escape(blocker.title) .. (blocker.assigned_to and (" (" .. blocker.assigned_to .. ")") or "")
    end, task.blocked_by)
    line = line .. " [blocked by: " .. table.concat(titles, ", ") .. "]"
  end
  return line
end

local function split(output)
  return vim.tbl_map(escape, vim.split(output:gsub("\n+$", ""), "\n", { plain = true }))
end

local function snacks_pick(snacks, title, tasks, actions, refresh)
  local keys = require("tracker").options.picker_keys
  local function to_items(list)
    return vim.tbl_map(function(task)
      return { text = text(task), task = task }
    end, list)
  end
  local current = to_items(tasks)
  local previews = {}

  -- Plain letters act in the list's normal mode; <A-…> keys also while typing.
  local list_keys, input_keys = {}, {}
  local named = { "start", "done", "assign", "unassign" }
  for _, action in ipairs(named) do
    for _, key in ipairs(keys[action] or {}) do
      list_keys[key] = action
      if key:match("^<") then
        input_keys[key] = { action, mode = { "n", "i" } }
      else
        -- One <Esc> leaves focus in the input window, in Normal mode.
        input_keys[key] = { action, mode = { "n" } }
      end
    end
  end

  local function act(action)
    return function(picker, item)
      if not item then
        return
      end
      actions[action](item.task, function()
        previews = {}
        refresh(function(again)
          current = to_items(again)
          picker:find()
        end)
      end)
    end
  end

  local hints = { title .. " " }
  for _, action in ipairs(named) do
    if keys[action] and #keys[action] > 0 then
      table.insert(hints, table.concat(keys[action], "/") .. " " .. action)
    end
  end

  snacks.picker.pick({
    title = table.concat(hints, "  "),
    finder = function()
      return current
    end,
    format = function(item)
      return { { item.text } }
    end,
    preview = function(ctx)
      local name = ctx.item.task.name
      if previews[name] then
        ctx.preview:set_lines(previews[name])
        return
      end
      ctx.preview:set_lines({ "…" })
      require("tracker.cli").run({ "view", "--", name }, {}, function(r)
        previews[name] = r.ok and split(r.stdout) or { escape(r.error) }
        -- Only if the picker still shows this task.
        local ok, shown = pcall(function()
          return ctx.picker:current()
        end)
        -- Nothing to update once the picker has closed.
        if ctx.picker.closed or not ctx.preview.win:buf_valid() then
          return
        end
        if ok and shown and shown.task and shown.task.name == name then
          pcall(ctx.preview.set_lines, ctx.preview, previews[name])
        end
      end)
    end,
    confirm = function(picker, item)
      picker:close()
      if item then
        actions.view(item.task)
      end
    end,
    actions = { start = act("start"), done = act("done"), assign = act("assign"), unassign = act("unassign") },
    win = { input = { keys = input_keys }, list = { keys = list_keys } },
  })
end

--- Shows `tasks` in a picker titled `title`. `actions.view(task)`, and
--- `start`, `done`, `assign` and `unassign`, called as `(task, after)`, act
--- on a task; `refresh(done)` fetches the list again and passes it to `done`.
---@param title string
---@param tasks table[]
---@param actions table<string, fun(task: table, after: fun()|nil)>
---@param refresh fun(done: fun(tasks: table[]))
function M.pick(title, tasks, actions, refresh)
  local has_snacks, snacks = pcall(require, "snacks")
  if has_snacks and type(snacks) == "table" and snacks.picker and snacks.picker.pick then
    return snacks_pick(snacks, title, tasks, actions, refresh)
  end
  vim.ui.select(tasks, { prompt = title, format_item = text }, function(task)
    if task then
      actions.view(task)
    end
  end)
end

return M
