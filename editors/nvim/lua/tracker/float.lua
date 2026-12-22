--- A floating window for text from the CLI, such as tracker view.
local escape = require("tracker.cli").escape

local M = {}

--- Shows `lines` in a centred floating window titled `title`, both escaped,
--- since in a shared project others write titles and notes; q or <Esc>
--- closes it.
---@param title string
---@param lines string[]
function M.show(title, lines)
  title = escape(title)
  lines = vim.tbl_map(escape, lines)
  local buf = vim.api.nvim_create_buf(false, true)
  -- Notes can hold a line such as "vim: set ...": never a modeline here.
  vim.bo[buf].modeline = false
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  vim.bo[buf].bufhidden = "wipe"
  local width = #title + 4
  for _, line in ipairs(lines) do
    width = math.max(width, vim.fn.strdisplaywidth(line) + 2)
  end
  width = math.min(width, vim.o.columns - 4)
  local height = math.max(1, math.min(#lines, vim.o.lines - 6))
  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = math.floor((vim.o.lines - height) / 2) - 1,
    col = math.floor((vim.o.columns - width) / 2),
    style = "minimal",
    border = "rounded",
    title = " " .. title .. " ",
    title_pos = "center",
  })
  for _, key in ipairs({ "q", "<Esc>" }) do
    vim.keymap.set("n", key, function()
      if vim.api.nvim_win_is_valid(win) then
        vim.api.nvim_win_close(win, true)
      end
    end, { buffer = buf, nowait = true })
  end
end

return M
