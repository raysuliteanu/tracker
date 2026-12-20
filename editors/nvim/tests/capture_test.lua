local function cli()
  return require("tracker.cli")
end

local function capture()
  return require("tracker.capture")
end

local function git(dir, args)
  local cmd = { "git", "-C", dir, "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false" }
  local done = vim.system(vim.list_extend(cmd, args), { text = true }):wait()
  assert(done.code == 0, table.concat(args, " ") .. ": " .. (done.stderr or ""))
  return vim.trim(done.stdout)
end

--- A git repository holding src/main.rs, committed, with `remote` as origin.
local function repo(remote)
  local dir = vim.fn.resolve(vim.fn.tempname())
  vim.fn.mkdir(dir .. "/src", "p")
  vim.fn.writefile({ "fn main() {", "    let x = 1;", "    println!(\"{x}\");", "}" }, dir .. "/src/main.rs")
  git(dir, { "init", "-q" })
  git(dir, { "add", "." })
  git(dir, { "commit", "-q", "-m", "init" })
  if remote then
    git(dir, { "remote", "add", "origin", remote })
  end
  return dir, git(dir, { "rev-parse", "HEAD" })
end

--- Opens `file` and selects lines `first` to `last` linewise, leaving the
--- '< and '> marks as Visual mode does.
local function select_lines(file, first, last)
  vim.cmd("edit! " .. vim.fn.fnameescape(file))
  vim.cmd(string.format("normal! %dGV%dG\27", first, last))
end

--- Waits for the template float and returns its buffer.
local function template(h)
  h.wait(function()
    return vim.api.nvim_buf_get_name(0):find("^tracker://") ~= nil
  end, "the template float did not open")
  return vim.api.nvim_get_current_buf()
end

local function save_with_title(h, buf, title)
  vim.api.nvim_buf_set_lines(buf, 0, 1, false, { title })
  vim.cmd("stopinsert")
  vim.cmd("write")
  h.wait(function()
    return h.last() ~= nil
  end, "no notification")
end

local function notes_of(name)
  local view = cli().run_sync({ "view", name }, { json = true })
  return view.data.result.data.notes
end

return {
  permalink_understands_github_remotes = function(h)
    local sha = "abc123"
    for _, remote in ipairs({
      "git@github.com:me/repo.git",
      "https://github.com/me/repo.git",
      "https://github.com/me/repo",
      "ssh://git@github.com/me/repo.git",
    }) do
      h.eq(capture().permalink(remote, sha, "src/a b.rs", 3, 5), "https://github.com/me/repo/blob/abc123/src/a%20b.rs#L3-L5", remote)
    end
    h.eq(capture().permalink("git@github.com:me/repo.git", sha, "x.rs", 7, 7), "https://github.com/me/repo/blob/abc123/x.rs#L7")
    h.eq(capture().permalink("git@gitlab.com:me/repo.git", sha, "x.rs", 1, 1), nil)
  end,

  notes_hold_the_place_and_a_fenced_snippet = function(h)
    local notes = capture().notes({
      path = "src/main.rs",
      first = 2,
      last = 3,
      sha = "0123456789abcdef",
      url = "https://github.com/me/repo/blob/0123456789abcdef/src/main.rs#L2-L3",
      filetype = "rust",
      lines = { "    let x = 1;", "    println!(\"{x}\");" },
    })
    h.eq(
      notes,
      table.concat({
        "src/main.rs:2-3 @ 0123456",
        "https://github.com/me/repo/blob/0123456789abcdef/src/main.rs#L2-L3",
        "",
        "```rust",
        "    let x = 1;",
        "    println!(\"{x}\");",
        "```",
      }, "\n")
    )
  end,

  notes_cut_a_long_snippet = function(h)
    local lines = {}
    for i = 1, 500 do
      lines[i] = "line " .. i
    end
    local notes = capture().notes({ path = "a.txt", first = 1, last = 500, filetype = "", lines = lines })
    h.ok(notes:find("line 100\n", 1, true), "keeps the first lines")
    h.ok(not notes:find("line 101\n", 1, true), "cuts the rest")
    h.ok(notes:find("(400 more lines)", 1, true), notes:sub(-80))
  end,

  a_selection_becomes_a_task_with_a_permalink = function(h)
    h.home()
    local dir, sha = repo("git@github.com:me/repo.git")
    select_lines(dir .. "/src/main.rs", 2, 3)
    -- -u NONE turns filetype detection off.
    vim.bo.filetype = "rust"
    require("tracker").add_selection()
    local buf = template(h)
    save_with_title(h, buf, "Rename x")
    h.eq(h.last().msg, "added INBOX-1")
    h.ok(not vim.api.nvim_buf_is_valid(buf), "the template closes after saving")
    local notes = notes_of("INBOX-1")
    h.ok(notes:find("src/main.rs:2-3 @ " .. sha:sub(1, 7), 1, true), notes)
    h.ok(notes:find("https://github.com/me/repo/blob/" .. sha .. "/src/main.rs#L2-L3", 1, true), notes)
    h.ok(notes:find("```rust\n    let x = 1;\n    println!(\"{x}\");\n```", 1, true), notes)
    vim.cmd("bwipeout!")
  end,

  a_changed_file_gets_no_permalink = function(h)
    h.home()
    local dir = repo("git@github.com:me/repo.git")
    vim.fn.writefile({ "// new first line", "fn main() {", "}" }, dir .. "/src/main.rs")
    select_lines(dir .. "/src/main.rs", 2, 2)
    require("tracker").add_selection()
    save_with_title(h, template(h), "Look at main")
    h.eq(h.last().msg, "added INBOX-1")
    local notes = notes_of("INBOX-1")
    h.ok(not notes:find("github.com", 1, true), notes)
    h.ok(notes:find("src/main.rs:2 (uncommitted changes)", 1, true), notes)
    vim.cmd("bwipeout!")
  end,

  a_file_outside_git_keeps_its_path = function(h)
    h.home()
    local file = vim.fn.tempname() .. ".txt"
    vim.fn.writefile({ "alpha", "beta" }, file)
    select_lines(file, 2, 2)
    require("tracker").add_selection()
    save_with_title(h, template(h), "Plain file")
    local notes = notes_of("INBOX-1")
    h.ok(notes:find(vim.fn.fnamemodify(file, ":~") .. ":2\n", 1, true), notes)
    h.ok(notes:find("```\nbeta\n```", 1, true), notes)
    vim.cmd("bwipeout!")
  end,

  an_empty_title_keeps_the_template_open = function(h)
    h.home()
    local file = vim.fn.tempname() .. ".txt"
    vim.fn.writefile({ "alpha" }, file)
    select_lines(file, 1, 1)
    require("tracker").add_selection()
    local buf = template(h)
    save_with_title(h, buf, "  ")
    h.eq(h.last().level, vim.log.levels.ERROR)
    h.ok(vim.api.nvim_buf_is_valid(buf), "still open")
    vim.cmd("normal q")
    h.ok(not vim.api.nvim_buf_is_valid(buf), "q cancels")
    h.ok(not cli().run_sync({ "view", "INBOX-1" }, {}).ok, "nothing was added")
    vim.cmd("bwipeout!")
  end,

  the_file_s_project_file_chooses_the_project = function(h)
    h.home()
    h.ok(cli().run_sync({ "project", "add", "contextus" }, {}).ok)
    local dir = repo()
    vim.fn.writefile({ 'project = "contextus"' }, dir .. "/.tracker.toml")
    cli().config.env.TRACKER_NO_PROJECT_FILE = nil
    select_lines(dir .. "/src/main.rs", 1, 1)
    require("tracker").add_selection()
    save_with_title(h, template(h), "In contextus")
    h.eq(h.last().msg, "added CON-1")
    vim.cmd("bwipeout!")
  end,

  setup_maps_visual_add = function(h)
    require("tracker").setup({ prefix = "<leader>T", cmd = h.bin })
    h.ok(vim.fn.maparg("<leader>Ta", "x") ~= "", "add is mapped in Visual mode")
  end,
}
