# yqlc architecture

This document is a map of the yqlc source tree for people who want to change the compiler.
For the language itself, read [the book](BOOK.md); for the exact rules, read [the specification](SPEC.md), which is the source of truth for the syntax.

yqlc is written in Rust (edition 2024). Its dependencies are kept small: `rusqlite` (with a bundled SQLite), `serde_json` and `unicode-width`, plus `insta` for snapshot tests.

## Commands

```sh
cargo build
cargo test                                  # all tests, including the book and the examples
cargo run -- -c docs/where.yql              # print the SQL for a file
cargo run -- -c docs/where.yql -o out/      # write one .sql file per database
cargo run -- fmt examples docs              # format .yql and .sql files in place
cargo run -- fmt --check examples docs      # print a diff instead (CI runs this)
```

The tests and examples use the Chinook sample database in `test_db/Chinook_Sqlite.sqlite`.
To see a table's schema: `sqlite3 test_db/Chinook_Sqlite.sqlite '.schema Track'`.

## The pipeline

A `.yql` file goes through five stages:

1. **Tokenizer** (`src/tokenizer.rs`): source text to tokens. Its unit tests live in the same file.
2. **Parser** (`src/parser.rs`): tokens to the syntax tree defined in `src/ast.rs`.
3. **Checker** (`src/check/`): names, types and safety rules. It produces the typed IR defined in `src/ir.rs`.
4. **Optimizer** (`src/optimizer.rs`): rewrites that never change results (SPEC §15).
5. **Transpiler** (`src/transpiler.rs`): IR to SQL. The generator is `transpiler::Gen`, which holds a `Dialect` (`types::Dialect`). The forms in `transpiler.rs` are SQLite's; `src/transpiler/pg.rs` has the ones PostgreSQL needs instead (SPEC §33): `Gen::expr` asks it first.

`src/lib.rs` drives the pipeline (`compile()`) and writes the output headers and the JSON manifest. It also expands `use` before checking; `src/namespace.rs` renames the definitions of a file imported as `use "x" as ns;` to `ns.name` and turns `ns.name` chains into those names. `src/main.rs` is the command-line program.

## Source layout

### The checker (`src/check/`)

| File | Contents |
|---|---|
| `mod.rs` | items, scopes, names and functions |
| `query.rs` | query methods, joins, grouping and firing (`!`) |
| `scalar.rs` | literals, operators, functions and value methods |
| `ddl.rs` | schema changes, and the schema model they update |
| `triggers.rs` | `let trigger` and `name.drop()` |
| `constraints.rs` | `@check(...)`, enum values, constant writes that a CHECK rejects, duplicate inserted keys, and the integer ranges that prove arithmetic cannot overflow |
| `lints.rs` | query and style lints: index use, ordering, constant conditions, useless joins and `let` columns, `unused_parens`, `self_assignment`, repeated conditions, and the pedantic syntax lints |

Two lint passes live in `src/lib.rs` instead: repeated statements (`redundant_query`), and keeping or dropping the lints that depend on a table's size.

### Other modules

| File | Contents |
|---|---|
| `src/types.rs` | YQL types and how they map to database types |
| `src/schema.rs` | read-only SQLite introspection, and `validate_ddl_sqlite`, which runs a file's schema changes on an in-memory copy of the schema |
| `src/pg.rs` | PostgreSQL schemas (SPEC §32): the catalog queries behind `yqlc schema pull` (cargo feature `postgres`), the JSON snapshot, and the schema model built from it; `tests/pg.rs` checks it against `tests/fixtures/` and, when `YQLC_PG_URL` is set, a live server. `tests/pg_queries.rs` compiles queries for PostgreSQL and runs them on that server; `tests/pg_diff.rs` runs the examples and `tests/pg_diff/*.yql` on SQLite and PostgreSQL and compares the rows |
| `src/facts.rs` | reads a table's CHECK constraints into rules, and derives column ranges and enum types from them; parts it does not understand prove nothing |
| `src/decimal.rs` | exact `Decimal` arithmetic for constants |
| `src/diag.rs` | diagnostics, the rustc-style renderer, did-you-mean suggestions and the lint registry |
| `src/explain.rs` | the texts of `yqlc explain`; every error code needs one, and a test enforces this |
| `src/cli.rs` | argument parsing |
| `src/fix.rs` | `yqlc fix` |
| `src/connect.rs` | `yqlc connect`, which writes a starter file with the schema as a comment |
| `src/fmt/` | `yqlc fmt` (SPEC §30): `doc.rs` is the pretty printer; `yql.rs` and `sql.rs` are the formatters |
| `src/lsp.rs` | `yqlc lsp`, the language server: JSON-RPC over stdio with `serde_json` |
| `src/ide.rs` | completion and hover for the language server; they work from tokens, so they also work on code that does not compile |

The formatters work from tokens and keep every comment. A result must have the same tokens and comments as the source, or it is not written.

The language server counts each statement's rows when a file is opened or saved, and shows the counts as inlay hints. Hovering the `!` of a statement shows its result type.

## The book site

`book/` builds `docs/BOOK.md` into a website with mdBook: `split.py` writes one chapter per `##` heading into the ignored `book/src/`, `yql-highlight.js` teaches highlight.js the YQL syntax, and `.github/workflows/book.yml` deploys it to GitHub Pages.

## Tests

| Test | What it covers |
|---|---|
| `tests/book.rs` | compiles every `yql` block in `docs/BOOK.md`; `error=CODE` or `error=lint_name` marks a block that must fail with that diagnostic |
| `tests/examples.rs` | compiles and runs every program in `examples/` (`examples/lib/` holds a file they import) |
| `tests/exec.rs`, `tests/m2.rs` to `tests/m5.rs` | run generated SQL on real databases, with bound parameters, and check the results; writes run on fresh copies of Chinook; `m5.rs` also checks that the schema model after DDL equals what SQLite built |
| `tests/m8.rs` | the lints of `check/lints.rs`, and the index prefilters of filters (`Gen::cond`) |
| `tests/m9.rs` | local `let rec`, named arguments, value methods on queries, ordering by output columns |
| `tests/m10.rs` | CHECK constraints, enums and proven arithmetic; the schema model after DDL must equal what introspection reads back |
| `tests/m11.rs` | what the SQL drills showed missing: NULL narrowing, `.is` / `.is_not`, nonzero divisors, `count_distinct`, grouping by a key, text to number, updates that read their row, `Db.values`, `.where` before a join, lint attributes in bodies |
| `tests/triggers.rs` | triggers, and writes through views |
| `tests/fmt.rs` | every example stays stable under the formatter and compiles to the same SQL, formatted SQL returns the same rows, and the repository is formatted |
| `tests/lsp.rs` | drives the language server |
| `tests/diagnostics.rs` | `insta` snapshots of error output, and a fuzz test that the compiler never panics |
| `tests/regressions.rs` | one test per bug found in review |

Review snapshot changes with `cargo insta review`, or run `INSTA_UPDATE=always cargo test` and read the diff.

The code `E0110` ("not supported yet") is for the dialects that are not built yet, and for what PostgreSQL does not compile yet (writes, schema changes, `raw<T>`).

## Editors

`editors/` holds the VS Code extension and the Neovim plugin: syntax highlighting (also for `yql` code blocks in Markdown) and a client for `yqlc lsp`. See [editors/README.md](../editors/README.md).

## Core language rules

These rules shape the whole design. Changing one is a language change: discuss it first, and update the specification before the code.

1. **Databases.** A handle is declared with `#Music = sqlite("path");` (or `postgres(..)`, `mysql(..)`, `tsql(..)`). The name is free, a file may use several databases, and a query that mixes databases is an error.
2. **Schema.** The schema is introspected from the database at compile time. Schema changes in the file update the model in order.
3. **Syntax.** Statements end with `;` and blocks use `{}`. Comments are `--`, `/* */` and `---` (doc comments).
4. **Firing.** A postfix `!` runs a statement. It is allowed only at the end of a statement, at the end of a function body and inside `tx {}`. `let x = q!;` is an error.
5. **Safety markers.** `.all_rows()` is required when there is no `where` (select, update, delete, drop, truncate; `limit` is not a filter). `.all_cols()` is required for `SELECT *` (no `.select`). A missing marker is an error, and so is a redundant one. A table of constants (`Db.values([...])`, written in the query) needs no `.all_rows()`.
6. **Names for queries.** `alias` is inline substitution and produces no SQL. `let` becomes a CTE and `let rec` a recursive CTE. A `let` inside a function body is a CTE of the statement the function produces: it is computed once per statement and cannot depend on the caller's row.
7. **Functions.** `fn f(x: i64) = expr;` or `fn f(x: i64) -> T { …; q! }`. A fired function is an exported prepared statement. An unfired function returns a `Query<T>` and is inlined. Arguments are passed by position, then by name (`f(1, hi: 2)`).
8. **Types.** `i32 i64 f64 bool String<N> String Decimal Date Time DateTime Bytes Uuid Json`, `T?`, `Query<T>`, table row types (`Track`), records (`type X = { a: T, … };`) and enums (`type S = enum("a", "b");`). Enum literals are checked to be values, and other strings convert with `S(x)`, which is NULL when the string is not a value. `String<N>` is length-checked: a literal that is too long is an error, lengths add under `++`, and narrowing requires `.truncate(n)`. Every value the database does not enforce (function parameters, columns without type CHECKs) is checked at run time by a SQL guard (SPEC §22).
9. **No implicit conversions**, not even `i64` to `f64`. Conversions use constructors (`f64(x)`). `as` only names output columns.
10. **Nulls.** `T?` is handled only with `??`, `.is_null()`, `.is_some()` and `.is(y)` / `.is_not(y)` (SQL `IS` / `IS NOT`). There is no unwrap, but a bare column or parameter that has been tested is narrowed to `T` where the test guarantees it: on the right of `x.is_some() && …` or `x.is_null() || …`, in the branch of `if x.is_some()`, and after `.where(x.is_some())`. A division is `T?` unless its divisor is known to be nonzero, and text converts to a number only as `T?` (`i64("12a")` would be NULL). The one exception: `==` between bare columns in a join's ON condition accepts `T?`.
11. **Literals.** `18` is i64, `18i32` i32, `1.5` f64, `0.99d` Decimal; also `date"…"`, `datetime"…"`, `uuid"…"` and `b"…"`.
12. **Columns.** `.Col` for a single source. With joins, use lambdas `(t, a) => …` or `.Table.Col`.
13. **Operators.** `&& || !` and `and or not` both work. `/` needs operands of the same type, `//` is integer division, `++` concatenates strings and `??` compiles to COALESCE.
14. **Identifiers** match case-exactly, and output identifiers are always quoted for the dialect.
15. **Output.** One `.sql` file per database, with sqlc-style `-- name: f :one|:many|:exec|:execrows` headers, and a JSON manifest.
16. **Write safety.** A row-impact COUNT (on by default for SQLite, opt-in with `--impact` or `#impact on;` for servers), `#warn` / `#deny` thresholds, and static lints.
17. **Constraints and triggers.** `@check(cond)` on a column or after the columns adds a CHECK constraint. Every table's CHECKs are read as facts (SPEC §29): constant writes they reject are errors, and integer arithmetic whose operand ranges prove it fits needs no overflow check. Triggers are built like queries: `let trigger name = Db.T.after_insert().when(new => cond).run(new => { stmt!; … })!;`, removed with `name.drop()!;`, `fail("msg")!;` stops the write, `skip()!;` (in `before_` and `instead_of_` triggers) skips the row, and `if c { … } else { … }` runs statements conditionally. A view is writable only through an `instead of` trigger for that write (SPEC §28). Migrations are out of scope for version 1.
18. **Injection safety** is always on and cannot be configured. Function parameters are always bound placeholders. Identifiers are static (dynamic sorting goes through `match`, which becomes CASE). `raw<T>("literal", slots…)` requires a string literal, and values enter it only through bound `{}` slots. LIKE parameters are escaped automatically, and literals are escaped for the dialect.
19. **Lint attributes** follow Rust: `#deny(lint);` (with `;`, for the whole file) or `#allow(lint, "reason")` (no `;`, for the next item). Every `#allow` needs a reason, which is copied into the manifest. The catalogue and default levels are in SPEC §13.3; `plaintext_secret`, `cross_join` and `shadowed_builtin` deny by default.
20. **Diagnostics** look like rustc's: a code or lint name, a source snippet with `^^^` labels, `note:` for facts and `help:` for a suggested rewrite. Every error code has an explanation for `yqlc explain`. The compiler recovers and reports all errors in one run, suggests names everywhere, supports `--format json`, and `yqlc fix` applies machine-applicable fixes. Code ranges are listed in SPEC §14.4.
21. **Strictness.** Warnings are errors by default (`--allow-warnings` relaxes this). `#pedantic;` / `--pedantic` turns on extra lints. `#strict;` / `--strict` turns on the pedantic lints and makes the lints about wrong results, slow queries and unsafe writes deny, so `--allow-warnings` does not relax them; attributes still decide. Nothing is written when there is an error.
22. **Optimizer** (SPEC §15). It only preserves semantics, runs after all diagnostics, keeps exported signatures and is deterministic. Levels are `-O0`, `-O1` (default) and `-O2`; `--explain-opt` shows the rewrites.
