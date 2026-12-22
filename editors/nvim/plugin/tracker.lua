-- :Tracker, available without setup(); setup() adds keymaps and options.
if vim.g.loaded_tracker then
  return
end
vim.g.loaded_tracker = true

vim.api.nvim_create_user_command("Tracker", function(command)
  require("tracker").command(command.args)
end, {
  nargs = "*",
  desc = "Tracker: next, add, find, view, start, done, assign, unassign, project, config",
  complete = function(lead, line)
    local function starting(names)
      return vim.tbl_filter(function(name)
        return name:find(lead, 1, true) == 1
      end, names)
    end
    if line:match("^%s*Tracker!?%s+%S*$") then
      return starting(require("tracker").subcommands)
    elseif line:match("^%s*Tracker!?%s+next%s+%S*$") then
      return starting({ "--everyone", "--for" })
    end
    return {}
  end,
})
