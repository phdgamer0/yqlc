# Editor support for YQL

| Directory | Editor | Contents |
|---|---|---|
| [`vscode/`](vscode/README.md) | VS Code | TextMate grammar, language configuration, LSP client extension |
| [`nvim/`](nvim/README.md) | Neovim | ftdetect, Vim syntax file, ftplugin, `require("yql").setup()` for the LSP |

## Language server

There is no separate server package: the language server is the **`yqlc lsp`** subcommand of the
compiler binary. It speaks LSP over stdio and needs no initialization options. It provides

- full-document sync, with diagnostics published on open, change and save (the same rustc-style
  errors and lints as `yqlc`, with their codes);
- quick-fix code actions for machine-applicable suggestions (the fixes `yqlc fix` applies);
- completion of table names (after `Music.`), the columns of the statement's tables (after `.`),
  methods, functions, keywords and the file's own aliases and fns, following in-file schema changes;
- hover text for columns (their type), tables (their columns), fns (signature and doc comment),
  `let`s and views (definition and typed columns), statements (the rows they return, with types),
  diagnostics, error codes (`E0304`) and lint names (`leading_wildcard`), as from `yqlc explain`;
- inlay hints with the rows each statement of the script affects or returns, counted read-only on
  SQLite when the file is opened or saved (`workspace/inlayHint/refresh` when the client supports it);
- document formatting (`yqlc fmt`, with the nearest `yqlfmt.toml`, or the editor's tab size).

The server needs the real path of each document, because database paths in
`#Music = sqlite("./chinook.sqlite");` are relative to the `.yql` file, so both clients only attach
to files on disk. Any other LSP client works the same way: run `yqlc lsp` for files of type `yql`.

Build the binary with `cargo build --release` in the repository root and put `target/release/yqlc`
on `PATH`, or configure its path in the editor (`yql.serverPath` in VS Code, `cmd` in Neovim).

## Highlighting

Both grammars follow the lexer in `src/tokenizer.rs`. ```` ```yql ```` code blocks in Markdown are
highlighted too: in VS Code by an injection grammar and, in the Markdown preview, by a markdown-it
plugin; in Neovim through `g:markdown_fenced_languages`. GitHub highlights only languages its
Linguist library knows, and YQL is not one, so on GitHub the blocks stay plain. Known limits of regex-based highlighting:

- The postfix fire `!` is recognized by what follows it (`;`, `}`, a comment or the end of the
  line). A logical `!` at the very end of a line, with its operand on the next line, is shown as a fire.
- `Name.` with a capitalized name is shown as a database handle (`Music.Track`). Lambda parameters are
  usually lowercase, so `t.Name` is not affected, but a capitalized `let`/lambda name would be.
- Table row types (`Track`) are only recognized as types in type positions (fn parameters, `->`,
  `type X = {…}`, `Query<…>`); elsewhere they are plain names.
- The lexer joins two-character operators across spaces (`a = = b` is `==`); the grammars do not.
