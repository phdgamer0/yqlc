# YQL for VS Code

Syntax highlighting and language-server support for YQL, the typesafe query
language that `yqlc` compiles to SQL. The language guide is `docs/BOOK.md` in the yqlc repository.

## Features

- Language id `yql` for `*.yql` files.
- A TextMate grammar (`syntaxes/yql.tmLanguage.json`) that gives distinct scopes to keywords, types
  (`String<N>`, `Query<T>`, the `?` suffix), query methods, the safety markers `.all_rows()` /
  `.all_cols()`, `.Column` member access, the postfix fire `!`, `#directives` and
  `#allow(lint, "reason")` attributes, typed literals (`18i32`, `0.99d`, `date"…"`, `uuid"…"`, `b"…"`),
  `---` doc comments, nested `/* */` comments and operators (`?? ++ // => ->` …).
- ```` ```yql ```` code blocks in Markdown files are highlighted with the YQL grammar (also with
  attributes, as in ```` ```yql error=E0304 ````), in the editor and in the Markdown preview. The
  preview renders code with highlight.js, so the extension contributes a markdown-it plugin with a
  YQL highlighter that uses highlight.js classes (and so the preview theme's colors). The language
  server starts only when a YQL file is open, not for the preview.
- Comment toggling (`--`, `/* */`), bracket matching, auto-closing of quotes including the prefixed
  literals (`date"` → `date""`), and `---` doc-comment continuation on Enter.
- A language client that starts `yqlc lsp` (LSP over stdio): diagnostics on open/change/save,
  quick fixes for machine-applicable suggestions, completion of tables, columns, methods and
  functions, hover text for columns, tables, fns, `let`s, statements (the rows they return), error
  codes and lint names, row counts as inlay hints (on open and save), and Format Document (`yqlc fmt`).
  Only `file:` documents are sent to the server, because database paths such as
  `#Music = sqlite("./chinook.sqlite");` are resolved relative to the `.yql` file.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `yql.serverPath` | `yqlc` | Path to the `yqlc` binary (`~` is expanded). The extension runs `<serverPath> lsp`; when `yqlc` is not on `PATH` it also tries `~/.cargo/bin/yqlc`. Changing it restarts the server. |
| `yql.trace.server` | `off` | `messages` or `verbose` logs the LSP traffic to the "YQL Language Server" output channel. |

The command **YQL: Restart Language Server** restarts the server, for example after rebuilding `yqlc`.

## Build and install

Requires Node.js 18+ and a `yqlc` binary (`cargo build --release` in the repository root, then put
`target/release/yqlc` on `PATH` or point `yql.serverPath` at it).

```sh
cd editors/vscode
npm install
npm run compile
npx vsce package          # writes yql-0.1.0.vsix
code --install-extension yql-0.1.0.vsix
```

`vsce` asks for confirmation because the package has no LICENSE file; answer `y`.

For development, open `editors/vscode` in VS Code and press F5 to start an Extension Development Host.

## Tests

```sh
npm test
```

- `test/*.test.yql` are [vscode-tmgrammar-test](https://github.com/PanAeon/vscode-tmgrammar-test)
  scope assertions (`npm run test:grammar`).
- `test/tokenize-examples.js` tokenizes every `examples/*.yql` and `docs/*.yql` file with the real
  VS Code TextMate engine (`vscode-textmate` + `vscode-oniguruma`) and fails on regex errors,
  `invalid.*` tokens, unscoped punctuation or a file that ends inside an open comment/string
  (`npm run test:examples`; `node test/tokenize-examples.js --dump file.yql` prints every token's scopes).

## Making the markers stand out

The markers use `keyword.control.marker.yql` and the fire `!` uses `keyword.control.fire.yql`. Most
themes color them like control keywords. To make them bolder:

```jsonc
// settings.json
"editor.tokenColorCustomizations": {
  "textMateRules": [
    { "scope": "keyword.control.marker.yql", "settings": { "fontStyle": "bold underline" } },
    { "scope": "keyword.control.fire.yql", "settings": { "fontStyle": "bold", "foreground": "#e06c75" } }
  ]
}
```
