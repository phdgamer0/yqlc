# Changelog

All notable changes to yqlc are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.0]

The first release. The SQLite dialect is complete; PostgreSQL, MySQL and T-SQL are designed in `docs/SPEC.md` but not built yet.

### Language and compiler

- YQL compiled ahead of time to SQLite SQL, checked against the schema introspected from the database.
- Strict types with no implicit conversions; `T?` nulls handled only with `??`, `.is_null()` and `.is_some()`.
- Safety markers `.all_rows()` and `.all_cols()`; injection safety (bound parameters, static identifiers, checked `raw<T>`).
- Run-time guards: parameters and unenforced columns are checked, and integer overflow fails the statement.
- Queries, joins, grouping, window functions, set operations, subqueries, `let` / `let rec` CTEs, `let view` / `let temp`.
- Functions exported as prepared statements (sqlc-style headers and a JSON manifest), named arguments, modules (`use`).
- Inserts, updates, deletes, upserts and transactions; row-impact counts with `#warn` / `#deny` thresholds.
- Schema changes (`create table`, `add_column`, `drop`, views) validated on an in-memory copy of the schema.
- CHECK constraints (`@check`) and enums read as facts: constant writes they reject are errors, and arithmetic they bound needs no overflow check.
- Triggers as chains (`let trigger t = Db.T.after_insert().when(…).run(…)!;`) and views made writable by `instead of` triggers.
- An optimizer with levels `-O0`, `-O1` and `-O2` (semantics-preserving; `--explain-opt`).

### Diagnostics and lints

- rustc-style diagnostics with error codes, notes, did-you-mean help, `--format json` and `yqlc explain`.
- A lint catalogue with `#deny` / `#allow` attributes (every `#allow` needs a reason), `#pedantic;` and `#strict;`.
- `yqlc fix` applies machine-applicable fixes.

### Tools

- `yqlc fmt` formats YQL and SQL (`yqlfmt.toml`, `--check`).
- `yqlc connect` writes a starter file with the schema.
- `yqlc lsp`: diagnostics, quick fixes, completion, hovers with result types, row counts as inlay hints and formatting.
- A VS Code extension and a Neovim plugin, with highlighting of `yql` code blocks in Markdown.

[Unreleased]: https://github.com/phdgamer0/yqlc/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/phdgamer0/yqlc/releases/tag/v0.1.0
