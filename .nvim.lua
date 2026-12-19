-- Project-local Neovim configuration for Milo (loaded via `exrc = true`).
-- Plugs in `editors/tree-sitter-milo` (including ```milo blocks in Markdown)
-- and pre-wires `milo-lsp` once built.

local root = vim.fs.dirname(debug.getinfo(1, "S").source:sub(2))
local ts_dir = root .. "/editors/tree-sitter-milo"

-- 1. Filetype detection for `.milo`
vim.filetype.add({
  extension = {
    milo = "milo",
  },
})

-- 2. Register with `nvim-treesitter` if installed (for `:TSInstall` / `:TSUpdate`)
local ok_parsers, ts_parsers = pcall(require, "nvim-treesitter.parsers")
if ok_parsers and ts_parsers.get_parser_configs then
  ts_parsers.get_parser_configs().milo = {
    install_info = {
      url = ts_dir,
      files = { "src/parser.c", "src/scanner.c" },
      generate_requires_npm = false,
      requires_generate_from_grammar = false,
    },
    filetype = "milo",
  }
end

-- 3. Auto-build local `parser/milo.so` if missing or stale, and register natively
local function mtime(path)
  local st = vim.uv.fs_stat(path)
  return st and st.mtime.sec or 0
end

local parser_c = ts_dir .. "/src/parser.c"
local scanner_c = ts_dir .. "/src/scanner.c"
local parser_dir = ts_dir .. "/parser"
local ext = vim.fn.has("macunix") == 1 and "dylib" or "so"
local so_path = parser_dir .. "/milo." .. ext

local function ensure_milo_parser()
  if vim.fn.filereadable(parser_c) == 0 then
    return false
  end
  local so_mtime = mtime(so_path)
  local needs_build = so_mtime == 0
    or so_mtime < mtime(parser_c)
    or (vim.fn.filereadable(scanner_c) == 1 and so_mtime < mtime(scanner_c))

  if needs_build then
    vim.fn.mkdir(parser_dir, "p")
    local cmd = {
      "cc",
      "-shared",
      "-fPIC",
      "-O2",
      "-I" .. ts_dir .. "/src",
      parser_c,
      scanner_c,
      "-o",
      so_path,
    }
    local res = vim.system(cmd, { text = true }):wait()
    if res.code ~= 0 then
      vim.notify(
        "milo: failed to compile tree-sitter-milo parser:\n" .. (res.stderr or ""),
        vim.log.levels.WARN
      )
      return false
    end
  end

  local ok_add, err = pcall(vim.treesitter.language.add, "milo", { path = so_path })
  if not ok_add then
    vim.notify("milo: failed to load tree-sitter parser: " .. tostring(err), vim.log.levels.WARN)
    return false
  end
  vim.treesitter.language.register("milo", "milo")
  return true
end

-- 4. Load Tree-sitter queries (`highlights`, `locals`, `indents`) from the repo
local function load_milo_queries()
  for _, name in ipairs({ "highlights", "locals", "indents" }) do
    local path = ts_dir .. "/queries/" .. name .. ".scm"
    if vim.fn.filereadable(path) == 1 then
      local content = table.concat(vim.fn.readfile(path), "\n")
      local ok, err = pcall(vim.treesitter.query.set, "milo", name, content)
      if not ok then
        vim.notify(
          "milo: error loading query " .. name .. ".scm: " .. tostring(err),
          vim.log.levels.WARN
        )
      end
    end
  end
end

local ts_ready = ensure_milo_parser()
if ts_ready then
  load_milo_queries()
end

-- 4b. Constructors get their own colour.
-- Some colour schemes (Catppuccin included) paint `@constructor` exactly like `@type`.
-- In Milo the two must differ (`Shape` is a type, `Circle` builds one), so when they
-- collide, `@constructor.milo` borrows the first theme colour that is free. It follows
-- theme switches because it links to a theme group instead of fixing a colour.
local function fg_of(group)
  return vim.api.nvim_get_hl(0, { name = group, link = false }).fg
end

local function apply_milo_highlights()
  local type_fg = fg_of("@type")
  if fg_of("@constructor") ~= type_fg then
    vim.api.nvim_set_hl(0, "@constructor.milo", {})
    return
  end
  local taken = {
    [type_fg or -1] = true,
    [fg_of("@function") or -1] = true,
    [fg_of("@variable") or -1] = true,
    [fg_of("@string") or -1] = true,
    [fg_of("@keyword") or -1] = true,
    [fg_of("@number") or -1] = true,
  }
  for _, candidate in ipairs({ "@character", "Special", "@string.special", "@constant" }) do
    local fg = fg_of(candidate)
    if fg and not taken[fg] then
      vim.api.nvim_set_hl(0, "@constructor.milo", { link = candidate })
      return
    end
  end
end

apply_milo_highlights()
vim.api.nvim_create_autocmd("ColorScheme", {
  group = vim.api.nvim_create_augroup("MiloHighlights", { clear = true }),
  callback = apply_milo_highlights,
})
vim.api.nvim_create_autocmd("User", {
  group = "MiloHighlights",
  pattern = "ThemeChanged",
  callback = apply_milo_highlights,
})

-- 5. Start Tree-sitter and set buffer options for `.milo` buffers
local function setup_milo_buf(buf)
  vim.bo[buf].commentstring = "// %s"
  vim.bo[buf].expandtab = true
  vim.bo[buf].shiftwidth = 4
  vim.bo[buf].tabstop = 4
  if ts_ready then
    pcall(vim.treesitter.start, buf, "milo")
  end
end

vim.api.nvim_create_autocmd("FileType", {
  group = vim.api.nvim_create_augroup("MiloProject", { clear = true }),
  pattern = "milo",
  callback = function(ev)
    setup_milo_buf(ev.buf)
  end,
})

-- Also apply to any `.milo` buffer already open when `.nvim.lua` is sourced
for _, buf in ipairs(vim.api.nvim_list_bufs()) do
  if vim.api.nvim_buf_is_loaded(buf) then
    local name = vim.api.nvim_buf_get_name(buf)
    if name:match("%.milo$") then
      if vim.bo[buf].filetype ~= "milo" then
        vim.bo[buf].filetype = "milo"
      else
        setup_milo_buf(buf)
      end
    end
  end
end

-- 6. Pre-wire `milo-lsp` (activates automatically once built or installed on PATH)
local function find_milo_lsp()
  for _, candidate in ipairs({
    root .. "/target/debug/milo-lsp",
    root .. "/target/release/milo-lsp",
    vim.fn.exepath("milo-lsp"),
  }) do
    if candidate ~= "" and vim.fn.executable(candidate) == 1 then
      return candidate
    end
  end
  return nil
end

local lsp_bin = find_milo_lsp()
if lsp_bin and vim.lsp and vim.lsp.config then
  vim.lsp.config("milo_lsp", {
    cmd = { lsp_bin },
    filetypes = { "milo" },
    root_markers = { "Cargo.toml", ".git" },
  })
  vim.lsp.enable("milo_lsp")
end
