# Third-party notices

yqlc is licensed under the Business Source License 1.1 (see `LICENSE`).
It includes or uses the third-party software and data below, each under its own license.
The full license texts of the Rust crates and npm packages ship with their sources
(`~/.cargo/registry`, `editors/vscode/node_modules`).

## Compiled into the `yqlc` binary

| Component | Version | License |
|---|---|---|
| SQLite (bundled by `libsqlite3-sys`) | | Public domain |
| rusqlite | 0.41 | MIT |
| libsqlite3-sys | 0.39 | MIT |
| serde_json, serde_core | 1 | MIT OR Apache-2.0 |
| unicode-width | 0.2 | MIT OR Apache-2.0 |
| hashlink, hashbrown, indexmap, equivalent | | MIT OR Apache-2.0 |
| bitflags, smallvec, itoa | | MIT OR Apache-2.0 |
| fallible-iterator, fallible-streaming-iterator | | MIT OR Apache-2.0 |
| foldhash | 0.2 | Zlib |
| memchr | 2 | Unlicense OR MIT |
| zmij | 1 | MIT |

`cargo tree -e normal -f '{p} {l}'` prints the current list.
Development-only crates (`insta` and its dependencies) are not part of the binary.

## Bundled with the VS Code extension

| Package | License |
|---|---|
| vscode-languageclient, vscode-languageserver-protocol, vscode-languageserver-types, vscode-jsonrpc | MIT |
| minimatch, semver | ISC |
| brace-expansion, balanced-match | MIT |

## Test data: Chinook database

`test_db/Chinook_Sqlite.sqlite` is the Chinook sample database
(https://github.com/lerocha/chinook-database), used by the tests and examples.

```text
Copyright (c) 2008-2024 Luis Rocha

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and
to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.
THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```
