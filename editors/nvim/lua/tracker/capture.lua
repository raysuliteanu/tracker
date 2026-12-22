--- Turns the last Visual selection into a task: its text, where it came from
--- and, for committed code on GitHub, a permalink, edited in a float before
--- it is added.
local M = {}

-- Well under the CLI's 32 KiB limit on notes, leaving room for your own words.
M.max_lines = 100
M.max_bytes = 16 * 1024

--- The GitHub URL of lines `first` to `last` of `path` at `sha`, or nil when
--- `remote` is not on GitHub.
---@return string|nil
function M.permalink(remote, sha, path, first, last)
  local repo = remote:match("^git@github%.com:(.+)$")
    or remote:match("^https://github%.com/(.+)$")
    or remote:match("^ssh://git@github%.com/(.+)$")
  if not repo then
    return nil
  end
  repo = repo:gsub("/$", ""):gsub("%.git$", "")
  local encoded = path:gsub("[^%w%-%._~/]", function(c)
    return string.format("%%%02X", c:byte())
  end)
  local anchor = first == last and ("#L" .. first) or string.format("#L%d-L%d", first, last)
  return string.format("https://github.com/%s/blob/%s/%s%s", repo, sha, encoded, anchor)
end

--- The lines of the last Visual selection, as it was selected (charwise,
--- linewise or blockwise), and its first and last line numbers.
---@return { lines: string[], first: integer, last: integer }
function M.selection()
  local start, finish = vim.fn.getpos("'<"), vim.fn.getpos("'>")
  return {
    lines = vim.fn.getregion(start, finish, { type = vim.fn.visualmode() }),
    first = math.min(start[2], finish[2]),
    last = math.max(start[2], finish[2]),
  }
end

local function git(dir, args, callback)
  local cmd = vim.list_extend({ "git", "-C", dir }, args)
  local started = pcall(vim.system, cmd, { text = true }, function(r)
    vim.schedule(function()
      callback(r.code == 0 and r.stdout or nil)
    end)
  end)
  if not started then
    vim.schedule(function()
      callback(nil)
    end)
  end
end

--- Calls `callback` with the selection `sel` of buffer `buf` and where it came
--- from: the file's directory, its path (from the git root when in git,
--- else from ~), the commit, whether the file differs from it, and the
--- permalink. git runs in the background.
function M.context(buf, sel, callback)
  local ctx = vim.tbl_extend("force", sel, { filetype = vim.bo[buf].filetype })
  local file = vim.api.nvim_buf_get_name(buf)
  if file == "" then
    return callback(ctx)
  end
  ctx.dir = vim.fn.fnamemodify(file, ":h")
  ctx.path = vim.fn.fnamemodify(file, ":~")
  if vim.fn.isdirectory(ctx.dir) == 0 then
    ctx.dir = nil
    return callback(ctx)
  end
  local name = vim.fn.fnamemodify(file, ":t")
  git(ctx.dir, { "rev-parse", "--show-prefix", "HEAD" }, function(out)
    if not out then
      return callback(ctx)
    end
    local prefix, sha = unpack(vim.split(out, "\n", { plain = true }))
    ctx.path, ctx.sha = prefix .. name, sha
    git(ctx.dir, { "status", "--porcelain", "--", name }, function(status)
      ctx.changed = vim.bo[buf].modified or status == nil or vim.trim(status) ~= ""
      if ctx.changed then
        return callback(ctx)
      end
      git(ctx.dir, { "remote", "get-url", "origin" }, function(remote)
        if remote then
          ctx.url = M.permalink(vim.trim(remote), ctx.sha, ctx.path, ctx.first, ctx.last)
        end
        callback(ctx)
      end)
    end)
  end)
end

--- Notes for `ctx`: the place, the permalink, and the text in a fenced code
--- block, cut to max_lines and max_bytes.
---@return string
function M.notes(ctx)
  local out = {}
  if ctx.path then
    local place = ctx.path .. ":" .. (ctx.first == ctx.last and ctx.first or (ctx.first .. "-" .. ctx.last))
    if ctx.changed then
      place = place .. " (uncommitted changes)"
    elseif ctx.sha then
      place = place .. " @ " .. ctx.sha:sub(1, 7)
    end
    table.insert(out, place)
    if ctx.url then
      table.insert(out, ctx.url)
    end
    table.insert(out, "")
  end
  local kept, bytes = {}, 0
  for _, line in ipairs(ctx.lines) do
    bytes = bytes + #line + 1
    if #kept >= M.max_lines or bytes > M.max_bytes then
      break
    end
    table.insert(kept, line)
  end
  -- A fence longer than any run of backticks in the text.
  local longest = 0
  for run in table.concat(kept, "\n"):gmatch("`+") do
    longest = math.max(longest, #run)
  end
  local fence = string.rep("`", math.max(3, longest + 1))
  table.insert(out, fence .. (ctx.filetype or ""))
  vim.list_extend(out, kept)
  table.insert(out, fence)
  if #kept < #ctx.lines then
    table.insert(out, string.format("(%d more lines)", #ctx.lines - #kept))
  end
  return table.concat(out, "\n")
end

--- Opens a float to write the task: the first line is the title, the rest the
--- notes, starting with `notes`. :w or <C-s> calls `on_save(title, notes,
--- close)`; q cancels.
---@param notes string
---@param on_save fun(title: string, notes: string, close: fun())
function M.edit(notes, on_save)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].modeline = false
  local lines = vim.list_extend({ "", "" }, vim.split(notes, "\n", { plain = true }))
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.api.nvim_buf_set_name(buf, "tracker://new-task/" .. buf)
  vim.bo[buf].buftype = "acwrite"
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].filetype = "markdown"
  vim.bo[buf].modified = false

  local footer = " first line: title · :w or <C-s> adds · q cancels "
  local width = #footer + 4
  for _, line in ipairs(lines) do
    width = math.max(width, vim.fn.strdisplaywidth(line) + 2)
  end
  width = math.min(width, vim.o.columns - 4)
  local height = math.max(5, math.min(#lines + 1, vim.o.lines - 6))
  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = math.floor((vim.o.lines - height) / 2) - 1,
    col = math.floor((vim.o.columns - width) / 2),
    style = "minimal",
    border = "rounded",
    title = " Tracker: new task ",
    title_pos = "center",
    footer = footer,
    footer_pos = "center",
  })

  local function close()
    if vim.api.nvim_win_is_valid(win) then
      vim.api.nvim_win_close(win, true)
    end
  end

  vim.api.nvim_create_autocmd("BufWriteCmd", {
    buffer = buf,
    callback = function()
      local text = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
      local title = vim.trim(text[1] or "")
      if title == "" then
        vim.notify("the first line is the title, and it is empty", vim.log.levels.ERROR, { title = "Tracker" })
        return
      end
      vim.bo[buf].modified = false
      on_save(title, vim.trim(table.concat(text, "\n", 2)), close)
    end,
  })
  vim.keymap.set("n", "q", close, { buffer = buf, nowait = true })
  vim.keymap.set({ "n", "i" }, "<C-s>", "<Cmd>write<CR>", { buffer = buf })
  vim.cmd("startinsert")
end

return M
