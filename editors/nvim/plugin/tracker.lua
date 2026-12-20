-- :Tracker, available without setup(); setup() adds keymaps and options.
if vim.g.loaded_tracker then
  return
end
vim.g.loaded_tracker = true

vim.api.nvim_create_user_command("Tracker", function(command)
  require("tracker").command(command.args)
end, {
  nargs = "*",
  desc = "Tracker: next, add, find, view, start, done, project, config",
  complete = function(lead, line)
    if line:match("^%s*Tracker!?%s+%S*$") then
      return vim.tbl_filter(function(name)
        return name:find(lead, 1, true) == 1
      end, require("tracker").subcommands)
    end
    return {}
  end,
})
