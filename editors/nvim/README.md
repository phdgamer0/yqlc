# YQL for Neovim

Filetype detection, syntax highlighting, filetype settings and language-server setup for
[YQL](../../docs/BOOK.md) (`*.yql`).

| File | Purpose |
|---|---|
| `ftdetect/yql.lua` | `*.yql` → filetype `yql` |
| `syntax/yql.vim` | classic Vim syntax: keywords, types, methods, the `.all_rows()` / `.all_cols()` markers, `.Column` access, the postfix fire `!`, directives and `#allow(lint, "reason")` attributes, typed literals, `---` doc comments and nested `/* */` comments |
| `ftplugin/yql.lua` | `commentstring=-- %s`, `comments` (so `---` doc comments continue), 4-space indentation (as `yqlc fmt`) |
| `lua/yql/init.lua` | `require("yql").setup()` registers the `yqlc lsp` language server |

The language server is the `lsp` subcommand of the `yqlc` compiler. It publishes diagnostics,
offers quick fixes (`vim.lsp.buf.code_action()`), completion of tables, columns and methods, and
`setup()` also adds `yql` to `g:markdown_fenced_languages`, so Vim's Markdown syntax highlights
```` ```yql ```` code blocks (`markdown = false` turns that off; tree-sitter Markdown highlighting
needs a YQL tree-sitter parser, which does not exist yet). The server offers
hover text (`K`) for columns, tables, fns, `let`s, statements (the rows they return), error codes and lint names, row counts as inlay hints (`vim.lsp.inlay_hint.enable()`) and formatting (`vim.lsp.buf.format()`). Build it with `cargo build --release` and put `target/release/yqlc` on `PATH`, or pass its
path as `cmd`.

## Install with lazy.nvim

The plugin lives in a subdirectory of the yqlc repository, so point lazy.nvim at a local checkout:

```lua
{
  dir = "~/src/yqlc/editors/nvim",
  name = "yql",
  ft = "yql",
  opts = {
    -- cmd = { "/path/to/yqlc", "lsp" },
  },
  -- lazy.nvim calls require("yql").setup(opts)
}
```

## Manual install

Add the directory to `runtimepath` and call `setup()` in `init.lua`:

```lua
vim.opt.runtimepath:append(vim.fn.expand("~/src/yqlc/editors/nvim"))
require("yql").setup({
  cmd = { "yqlc", "lsp" },
})
```

Or copy (or symlink) `ftdetect/`, `ftplugin/`, `syntax/` and `lua/` into `~/.config/nvim/`.

Syntax highlighting needs `syntax on` (the default in Neovim); it does not need `setup()`.

## Options

```lua
require("yql").setup({
  cmd = { "yqlc", "lsp" },          -- a string is also accepted: "/path/to/yqlc"
  filetypes = { "yql" },
  root_markers = { ".git", "Cargo.toml" }, -- the file's directory is used when none is found
  on_attach = nil,                 -- function(client, bufnr)
  capabilities = nil,
  warn_missing = true,             -- notify once if the binary is not executable
})
```

On Neovim 0.11+ `setup()` uses `vim.lsp.config("yqlc", …)` and `vim.lsp.enable("yqlc")`, so the
config can also be adjusted later with `vim.lsp.config("yqlc", { … })`. On older versions it starts
the client from a `FileType` autocmd with `vim.lsp.start()`. Only buffers backed by a file are
attached, because the server resolves database paths relative to the `.yql` file.
