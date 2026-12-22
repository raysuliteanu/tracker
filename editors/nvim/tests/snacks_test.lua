-- The snacks.nvim picker, with the user's installed snacks when it is there
-- (skipped otherwise, as in CI). Unloads snacks afterwards, so other tests
-- see the vim.ui.select fallback.
local path = vim.fn.expand("~/.local/share/nvim/lazy/snacks.nvim")

local function with_snacks(h, body)
  if vim.fn.isdirectory(path) == 0 then
    print("  (snacks.nvim not installed; skipped)")
    return
  end
  vim.opt.rtp:prepend(path)
  require("snacks").setup({ picker = { enabled = true } })
  local ok, err = pcall(body)
  for _, p in ipairs(Snacks.picker.get()) do
    pcall(p.close, p)
  end
  vim.opt.rtp:remove(path)
  for name in pairs(package.loaded) do
    if name == "snacks" or name:find("^snacks%.") then
      package.loaded[name] = nil
    end
  end
  _G.Snacks = nil
  if not ok then
    error(err, 0)
  end
end

local function open(h)
  require("tracker").next()
  h.wait(function()
    return #Snacks.picker.get() > 0
  end, "the picker did not open")
  return Snacks.picker.get()[1]
end

return {
  plain_keys_work_after_one_escape = function(h)
    with_snacks(h, function()
      h.home()
      require("tracker.cli").run_sync({ "add", "one" }, {})
      local picker = open(h)
      -- One <Esc> leaves focus in the input window, in Normal mode.
      vim.api.nvim_buf_call(picker.input.win.buf, function()
        h.ok(vim.fn.maparg("s", "n") ~= "", "s is not mapped in the input window's Normal mode")
        h.ok(vim.fn.maparg("d", "n") ~= "", "d is not mapped in the input window's Normal mode")
        h.eq(vim.fn.maparg("s", "i"), "", "s must still type in Insert mode")
        h.ok(vim.fn.maparg("a", "n") ~= "", "a (assign) is not mapped in the input window's Normal mode")
        h.ok(vim.fn.maparg("u", "n") ~= "", "u (unassign) is not mapped in the input window's Normal mode")
        h.ok(vim.fn.maparg("<A-a>", "i") ~= "", "<A-a> is not mapped while typing")
      end)
    end)
  end,

  a_late_preview_after_close_raises_no_error = function(h)
    with_snacks(h, function()
      h.home()
      require("tracker.cli").run_sync({ "add", "one" }, {})
      require("tracker.cli").run_sync({ "add", "two" }, {})
      vim.v.errmsg = ""
      local picker = open(h)
      picker:close()
      vim.wait(1500, function()
        return false
      end, 20)
      h.eq(vim.v.errmsg, "", "an error after close")
    end)
  end,
}
