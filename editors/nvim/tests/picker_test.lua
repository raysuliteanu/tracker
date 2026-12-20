local cli = function()
  return require("tracker.cli")
end

--- Replaces vim.ui.select; returns what it was shown, and chooses item
--- `choose` (or nothing).
local function stub_select(choose)
  local shown = {}
  vim.ui.select = function(items, opts, on_choice)
    shown.prompt = opts.prompt
    shown.texts = vim.tbl_map(opts.format_item, items)
    on_choice(choose and items[choose] or nil)
  end
  return shown
end

local function wait_shown(h, shown)
  h.wait(function()
    return shown.texts ~= nil
  end, "the picker was not shown")
end

return {
  next_lists_tasks_in_rank_order = function(h)
    h.home()
    cli().run_sync({ "add", "later" }, {})
    cli().run_sync({ "add", "urgent", "--priority", "high" }, {})
    local shown = stub_select()
    require("tracker").next()
    wait_shown(h, shown)
    h.eq(shown.texts[1], "INBOX-2 urgent")
    h.eq(shown.texts[2], "INBOX-1 later")
  end,

  blocked_tasks_show_their_blockers = function(h)
    h.home()
    cli().run_sync({ "add", "Write the report" }, {})
    cli().run_sync({ "add", "Send it", "--deps", "INBOX-1" }, {})
    local shown = stub_select()
    require("tracker").next()
    wait_shown(h, shown)
    h.eq(shown.texts[2], "INBOX-2 Send it [blocked by: Write the report]")
  end,

  choosing_an_item_views_it = function(h)
    h.home()
    cli().run_sync({ "add", "chosen" }, {})
    local views = {}
    require("tracker.float").show = function(title, lines)
      table.insert(views, { title = title, text = table.concat(lines, "\n") })
    end
    stub_select(1)
    require("tracker").next()
    h.wait(function()
      return #views == 1
    end, "nothing was viewed")
    h.ok(views[1].text:find("Name: INBOX-1", 1, true), views[1].text)
    package.loaded["tracker.float"] = nil
  end,

  find_lists_matches = function(h)
    h.home()
    cli().run_sync({ "add", "Write the report" }, {})
    cli().run_sync({ "add", "Book flights" }, {})
    local shown = stub_select()
    require("tracker").find("report")
    wait_shown(h, shown)
    h.eq(#shown.texts, 1)
    h.eq(shown.texts[1], "INBOX-1 Write the report")
  end,

  an_empty_list_says_so = function(h)
    h.home()
    local shown = stub_select()
    require("tracker").next()
    h.wait(function()
      return h.last() ~= nil
    end, "no notification")
    h.eq(h.last().msg, "no tasks")
    h.eq(shown.texts, nil)
  end,
}
