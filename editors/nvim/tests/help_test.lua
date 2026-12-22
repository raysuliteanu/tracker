return {
  help_tracker_opens = function(h)
    -- Generate tags into a temporary copy, so the checkout stays clean.
    local doc = vim.fn.tempname() .. "/doc"
    vim.fn.mkdir(doc, "p")
    vim.fn.writefile(vim.fn.readfile(h.root .. "/doc/tracker.txt"), doc .. "/tracker.txt")
    vim.cmd("helptags " .. vim.fn.fnameescape(doc))
    vim.opt.rtp:prepend(vim.fn.fnamemodify(doc, ":h"))
    for _, tag in ipairs({ "tracker", ":Tracker", "tracker-keymaps", "tracker-picker", "tracker-setup", "tracker-health", "tracker-project", ":Tracker-project", "tracker-selection", ":Tracker-assign", "tracker-people", "tracker-untrusted-text", "tracker-selection-shared" }) do
      vim.cmd("help " .. tag)
      h.ok(vim.api.nvim_buf_get_name(0):find("doc/tracker.txt$"), tag .. " opened " .. vim.api.nvim_buf_get_name(0))
      vim.cmd("helpclose")
    end
  end,
}
