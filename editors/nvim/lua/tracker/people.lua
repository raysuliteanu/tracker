--- The people of a project, from `tracker share members`, and how lists name
--- them. Task JSON gives an assignee only as a person ID.
local cli = require("tracker.cli")

local M = {}

--- The people of each project ID for this Neovim session, as share members
--- lists them, or false for a project that is not shared. share members syncs
--- first, so each project is asked for once until assign asks again.
M.cache = {}

--- The name of each project in `cache`, as share members gives it.
M.names = {}

--- The start of a share code, as the CLI shows a person with no name yet.
local function short_code(code)
  return cli.escape((code:match("^(tracker%-share%-1%-[^-]+%-[^-]+)") or code) .. "…")
end

--- A display name, escaped: another person chose it.
local function name_of(person)
  return type(person.name) == "string" and cli.escape(person.name) or nil
end

--- Calls `callback(people)` with the people of `project`, false when it is
--- not shared, or nil and the failed result. `fresh` asks again.
---@param project string a project ID, name or key
---@param callback fun(people: table[]|false|nil, failed: tracker.Result|nil)
---@param fresh boolean|nil
function M.of(project, callback, fresh)
  if not fresh and M.cache[project] ~= nil then
    return callback(M.cache[project])
  end
  cli.run({ "share", "members", project }, { json = true }, function(r)
    if r.ok then
      local people = r.data.result.data.people
      M.cache[project] = #people > 0 and people or false
      M.names[project] = r.data.result.data.project_name
    elseif r.code == 2 then
      -- Sync is not enabled, so nothing is shared.
      M.cache[project] = false
    else
      return callback(nil, r)
    end
    callback(M.cache[project])
  end)
end

--- The person with ID `id` as lists show them: me, a display name, the start
--- of a share code for someone who has not accepted, or an unknown person.
---@param people table[]|false|nil as `of` gives them
---@param id string
---@return string
function M.label(people, id)
  if people == false then
    -- In a project that is not shared, the only person is me.
    return "me"
  end
  for _, person in ipairs(people or {}) do
    if person.person == id then
      if person.me then
        return "me"
      end
      return name_of(person) or short_code(person.share_code)
    end
  end
  return "unknown person (" .. cli.escape(id:sub(1, 8)) .. ")"
end

--- `person` as a choice in the assign picker, with their role and state.
---@return string
function M.choice(person)
  local notes = {}
  local text
  if person.me then
    text = "me"
    if name_of(person) then
      table.insert(notes, name_of(person))
    end
  else
    text = name_of(person) or short_code(person.share_code)
  end
  if person.owner then
    table.insert(notes, "owner")
  elseif person.state == "invited" then
    table.insert(notes, "invited, not accepted")
  elseif person.state == "left" then
    table.insert(notes, "left")
  end
  return #notes > 0 and (text .. " (" .. table.concat(notes, ", ") .. ")") or text
end

--- How to name `person` to tracker assign: me, their display name when no
--- one else in `people` has it, else their share code.
---@return string
function M.argument(people, person)
  if person.me then
    return "me"
  end
  local name = type(person.name) == "string" and person.name:lower() or nil
  if name and name ~= "me" then
    local same = vim.tbl_filter(function(other)
      return type(other.name) == "string" and other.name:lower() == name
    end, people)
    if #same == 1 then
      return person.name
    end
  end
  return person.share_code
end

--- Adds `assigned_to` to each of `tasks` and their blockers that has an
--- assignee, asking for the people of each project once, one at a time, since
--- share members syncs; then calls `done(tasks)`.
function M.annotate(tasks, done)
  local projects, seen = {}, {}
  for _, task in ipairs(tasks) do
    local assigned = type(task.assignee) == "string"
    for _, blocker in ipairs(task.blocked_by or {}) do
      assigned = assigned or type(blocker.assignee) == "string"
    end
    if assigned and not seen[task.project] then
      seen[task.project] = true
      table.insert(projects, task.project)
    end
  end
  local found = {}
  local function label_all()
    for _, task in ipairs(tasks) do
      if type(task.assignee) == "string" then
        task.assigned_to = M.label(found[task.project], task.assignee)
      end
      for _, blocker in ipairs(task.blocked_by or {}) do
        if type(blocker.assignee) == "string" then
          blocker.assigned_to = M.label(found[task.project], blocker.assignee)
        end
      end
    end
    done(tasks)
  end
  local function next_project(i)
    if i > #projects then
      return label_all()
    end
    M.of(projects[i], function(people)
      found[projects[i]] = people
      next_project(i + 1)
    end)
  end
  next_project(1)
end

return M
