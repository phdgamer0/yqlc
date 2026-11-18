# yqlc

Ahead-of-time compiler, written in Rust (edition 2024; deps: rusqlite, unicode-width, serde_json, insta for tests), from **YQL** (`.yql`) to SQL.
YQL is a typesafe, programming-language-style query language. Targets: PostgreSQL, SQLite, MySQL, T-SQL.

**Full syntax: `docs/SPEC.md` is the source of truth.** `docs/BOOK.md` is the user-facing guide (Rust-book style). Its ```` ```yql ```` examples are compiled by `tests/book.rs`, so update the book whenever behavior changes. Read it before touching the
tokenizer/parser/transpiler. If the syntax changes, update SPEC.md (and this file's rules) first.

## Commands
- `cargo build`, `cargo test` (tokenizer unit tests live in `src/tokenizer.rs`)
- `cargo run -- -c docs/where.yql` (prints SQL; `-o out/` writes one file per DB)
- `cargo run -- fmt FILE_OR_DIR` (formats .yql / .sql in place; `--check` prints a diff; settings in `yqlfmt.toml`). The repository's `examples/` and `docs/*.yql` are formatted (CI and `tests/fmt.rs` check it): run `cargo run -- fmt examples docs` after editing them
- Sample DB: `test_db/Chinook_Sqlite.sqlite` (`sqlite3 test_db/Chinook_Sqlite.sqlite '.schema Track'`)

## Layout
Pipeline: `tokenizer` → `parser` (AST in `ast`) → `check/` (types, safety rules; IR in `ir`) → `optimizer` → `transpiler` (SQLite SQL). `lib.rs` drives it (`compile()`, output headers, JSON manifest), and `main.rs` is the CLI.
- `src/check/mod.rs`: items, scopes, names, fns; `check/query.rs`: query methods, joins, grouping, firing; `check/scalar.rs`: literals, operators, functions, methods; `check/ddl.rs`: schema changes and the schema model they update; `check/triggers.rs`: `create trigger` / `drop trigger`; `check/constraints.rs`: `@check(...)`, enum values, constant writes that a CHECK rejects, duplicate inserted keys, and the integer ranges that prove arithmetic needs no overflow check; `check/lints.rs`: the query and style lints (index use, ordering, constant conditions, useless joins and `let` columns, `unused_parens`, `self_assignment`, repeated conditions, pedantic syntax lints; repeated statements (`redundant_query`) are found in `lib.rs`; lints that need a table's size are kept or dropped in `lib.rs`)
- `src/decimal.rs`: exact constant Decimal arithmetic
- `src/facts.rs`: reads CHECK constraints from a table's SQL into rules (unknown parts prove nothing), and derives column ranges and enum types from them
- `src/diag.rs`: diagnostics, the rustc-style renderer, did-you-mean, and the lint registry
- `src/schema.rs`: read-only SQLite introspection, and `validate_ddl_sqlite` (runs the file's schema changes on an in-memory copy of the schema); `src/types.rs`: YQL types and the DB type mapping
- `src/explain.rs`: `yqlc explain` texts. Every error code needs one (a test enforces this)
- `src/fmt/`: `yqlc fmt` (SPEC §30): `doc.rs` the pretty printer, `yql.rs` / `sql.rs` the token-based formatters (a result must have the same tokens and comments as the source, or it is not written; `tests/fmt.rs` checks every example stays stable, compiles to the same SQL and that formatted SQL returns the same rows)
- `src/cli.rs`: argument parsing; `src/fix.rs`: `yqlc fix`; `src/connect.rs`: `yqlc connect` (starter file with the schema as a comment); `src/lsp.rs`: `yqlc lsp`, the language server (hand-written JSON-RPC over stdio with serde_json; `tests/lsp.rs` drives it; row counts on open/save become inlay hints, the `!` of a statement hovers its result type); `src/ide.rs`: its completion and hover, token-based so they work on code that does not compile
- `editors/`: VS Code extension and Neovim plugin (syntax highlighting + LSP client)
- `examples/`: 52 example programs (`examples/lib/` holds a file they import); `tests/examples.rs` compiles and runs all of them
- `tests/exec.rs`, `tests/m2.rs` … `tests/m5.rs` run generated SQL on real databases (with bound parameters; writes run on fresh copies of Chinook) and check the results; `m5.rs` also checks that the schema model after DDL equals what SQLite built. `tests/m8.rs` covers the lints of `check/lints.rs` and the index prefilters of filters (`transpiler::cond`); `tests/triggers.rs` covers triggers and writes through views; `tests/m9.rs` the last SQLite features (local `let rec`, named arguments, value methods on queries, ordering by output columns); `tests/m10.rs` CHECK constraints, enums and proven arithmetic (the model after DDL must equal what introspection reads back). E0110 ("not supported yet") is only for the other dialects. `tests/regressions.rs` has one test per bug found in review. `tests/diagnostics.rs` holds the insta snapshots of error output (review them with `cargo insta review`, or `INSTA_UPDATE=always cargo test` and read the diff) and a no-panic fuzz test.
- `docs/*.yql`: example programs, kept in sync with the spec (DB paths are relative to the .yql file)

## Core rules (do not deviate without the user's agreement)
1. DB handles: `#Music = sqlite("path");` / `postgres(..)` / `mysql(..)` / `tsql(..)`. The name is free, and multiple DBs are allowed. Cross-DB queries are an error.
2. The schema is **introspected** from the DB at compile time. In-file DDL updates the schema model in order.
3. Statements end with `;`, blocks use `{}`. Comments: `--`, `/* */`, `---` (doc).
4. A postfix **`!` fires** a statement. It is allowed only at statement end, at the end of an fn body, and inside `tx {}`. `let x = q!;` is an error.
5. Safety markers: **`.all_rows()`** is required when there is no `where` (SELECT, UPDATE, DELETE, drop, truncate; `limit` does not count as a filter). **`.all_cols()`** is required for SELECT * (no `.select`). A missing marker is an error, and so is a redundant one.
6. `alias` is inline substitution with no SQL. `let` becomes a CTE, and `let rec` a recursive CTE. A `let` (or `let rec`) inside a fn body is a CTE of the statement the fn produces (`fn.name`); it is computed once per statement and cannot depend on the caller's row.
7. `fn f(x: i64) = expr;` or `fn f(x: i64) -> T { …; q! }`. A fired fn is an exported prepared statement. An unfired fn returns a `Query<T>` and is inlined. Calls take arguments by position, then by name (`f(1, hi: 2)`).
8. Types: `i32 i64 f64 bool String<N> String Decimal Date Time DateTime Bytes Uuid Json`, `T?`, `Query<T>`, table row types (`Track`), structural records `type X = { a: T, … };`, and enums `type S = enum("a", "b");` (text that is one of the values: `CHECK (c IN (…))`; literals are checked to be values, other strings convert with `S(x)`, which is NULL otherwise).
   `String<N>` is length-checked: a too-long literal is a compile error, lengths add under `++`, narrowing requires `.truncate(n)`, and `String<N>` fn params get a manifest entry, and every value the database does not enforce (fn params, columns without type CHECKs) is checked at run time by a SQL guard (SPEC §22).
9. **Always strict**: no implicit conversions at all, not even i64 to f64. Casts use constructors (`f64(x)`). `as` is used only for aliases.
10. Nulls: `T?`, handled only with `??`, `.is_null()`, and `.is_some()`. There is **no unwrap**. The only exception: `==` between bare columns inside a join's ON condition allows `T?`.
11. Literals: `18` i64, `18i32`, `1.5` f64, `0.99d` Decimal, `date"…"`, `datetime"…"`, `uuid"…"`, `b"…"`.
12. Columns: `.Col` for a single source. With joins, use lambdas `(t, a) => …` or `.Table.Col`.
13. Logic: `&& || !` and `and or not` both work. `/` needs both operands of the same type, `//` is integer division, `++` concatenates strings, and `??` compiles to COALESCE.
14. Identifiers match case-exactly, and output identifiers are always quoted per dialect.
15. Output is one `.sql` file per DB, with sqlc-style `-- name: f :one|:many|:exec|:execrows` headers and a JSON manifest.
16. Safety checks: a row-impact COUNT (default for sqlite, opt-in with `--impact` / `#impact on;` for servers), `#warn` / `#deny` thresholds, and static lints.
17. Migrations are out of scope for v1. `@check(cond)` on a column (its non-NULL values) or after the columns adds a CHECK constraint. Every table's CHECKs are read as facts (SPEC §29): constant writes they reject are errors, and integer arithmetic whose operand ranges prove it fits has no overflow check. Triggers are schema changes built like queries: `let trigger name = Db.T.after_insert().when(new => cond).run(new => { stmt!; … })!;` (timings `before_` / `after_` / `instead_of_` + `insert` / `update(.cols)` / `delete`; the lambdas name the rows: `new`, `old`, or `(old, new)` for updates) and `name.drop()!;`. `fail("msg")!;` stops the write. A view is writable only through an `instead of` trigger for that write (SPEC §28).
18. Injection safety (always on, never configurable): fn params are always bound placeholders. Identifiers are static (dynamic sorting goes through `match` → CASE). `raw<T>("literal", slots…)` requires a string literal, and values enter only via bound `{}` slots. LIKE params are auto-escaped. Literals are escaped per dialect.
19. Lints use Rust-style attributes: `#deny(lint);` (with `;`, file-wide) or `#allow(lint, "reason")` (no `;`, next item). Every `#allow` **must** have a reason, which is copied into the manifest. The catalogue and default levels are in SPEC §13.3. The default-deny lints are `plaintext_secret`, `cross_join`, and `shadowed_builtin`.
20. Diagnostics are rustc-style: an `Ennnn` code or lint name, a source snippet with `^^^` labels, `note:` (facts) and `help:` (suggested rewrite, with applicability). Every error code has an explanation for `yqlc explain`. The compiler recovers and reports all errors in one run, gives did-you-mean suggestions everywhere, supports `--format json`, and `yqlc fix` applies machine-applicable fixes. Code ranges are in SPEC §14.4.
21. Strictness: **warnings are errors by default** (`--allow-warnings` relaxes this). There is an opt-in `#pedantic;` / `--pedantic` group, and `#strict;` / `--strict` (`Lint::strict_level`: pedantic on, the lints about wrong results, slow queries and unsafe writes deny, so `--allow-warnings` does not relax them; attributes still decide). No output is written when there is any error.
22. Optimizer (SPEC §15): semantics-preserving only, runs after all diagnostics, keeps exported signatures, and is deterministic. Levels are `-O0`, `-O1` (default), and `-O2`. `--explain-opt` shows rewrites.

## Quick example
```
#Music = sqlite("./test_db/Chinook_Sqlite.sqlite");

alias long = .Milliseconds > 300000;

--- One track by id.
fn track_by_id(id: i64) = Music.Track.where(.TrackId == id).all_cols().first()!;

Music.Track.where(long).select(.Name, .Milliseconds // 1000 as secs)!;
Music.Track.join(Music.Album).select(.Track.Name, .Album.Title as album).all_rows()!; -- ERROR: .all_rows() must be on the source
Music.Track.all_rows().join(Music.Album).select(.Track.Name, .Album.Title as album)!;
```
