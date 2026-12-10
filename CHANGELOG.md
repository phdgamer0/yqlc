# Changelog

All notable changes to yqlc are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- The book is published as a website with mdBook (`book/`): `docs/BOOK.md` stays the only source and is split into chapters at build time.
- `s.replace(from, to)` and `s.find(t)` (`i64?`, counting from 0) on strings.
- `d.format("%Y-%m")` (a checked format literal) and `d.weekday()` on dates.
- Window frames: `sum(x).over(order_by: k, preceding: 2)`, `following: n`, `unbounded`.
- PostgreSQL (16 or newer), reading: `yqlc schema pull URL -o FILE.json` writes a server's schema as a snapshot, and `#Db = postgres("FILE.json");` (or a URL, or `env:VAR`) compiles queries for it: every read feature, with `$1` placeholders and the same results as on SQLite (SPEC §33 lists the few differences). Writes and schema changes on PostgreSQL are not there yet (E0110).
- `DateTimeTz`, a moment in time (PostgreSQL `timestamptz`), with `DateTime(t)` and `DateTimeTz(d)` converting in UTC.

### Fixed

- A join whose condition is inferred from a foreign key, after a left join, failed at run time for rows without a match (the type check of the key refused NULL).
- A CHECK constraint whose text only looked like a type check (part of it inside a quoted identifier) made a column trusted, so its values were not checked at run time.
- A `.where` that integer ranges prove always true (`.id >= -9223372036854775808`, `s.len() >= 0`) no longer replaces `.all_rows()` (E0321).
- The language server no longer crashes on a huge `Content-Length`.
- `yqlc fmt` no longer refuses `- -x`, and refuses SQL nested deeper than 256 parentheses instead of using gigabytes of memory.
- Decimal constant folding can read back the lowest 128-bit value.
- A date-format CHECK written with other letter case (`%M` for `%m`) no longer makes a column trusted.
- A bare `null` as an output column explains that an insert leaves the column out instead.

## [0.1.2] - 2026-11-26

### Added

- The book starts from zero: chapter 0 teaches databases, SQL and YQL to readers who know neither, and Appendix F lists every function and method.
- `use "path" as ns;`: namespaced imports (`ns.name`, `ns.f(x)`, `Query<ns.T>`); exported fns of such a file are exported as `ns_f`. The language server completes and hovers the definitions of imported files.

### Changed

- Two declarations of the same database (same dialect and file) are one database under two names: they can be mixed in one query and have one output.

## [0.1.1] - 2026-11-21

### Added

- Release builds for Linux, macOS (Apple silicon and Intel) and Windows, and the VS Code extension, attached to each GitHub release.
- NULL narrowing: after `x.is_some() &&`, `x.is_null() ||`, in `if x.is_some()` branches and after `.where(x.is_some())`, `x` is `T`.
- `x.is(y)` / `x.is_not(y)`: comparisons where NULL equals NULL (`IS` / `IS NOT`).
- `count_distinct(x)`, `sum_distinct(x)`, `avg_distinct(x)`.
- `Db.values([{ … }, …])`: tables of constants.
- `.update(r => { … })`: update values whose subqueries read the row being updated.
- `i64(text)`, `f64(text)`, `Decimal(text)`: text to number, NULL for text that is not a number.
- `#allow(...)` before a statement inside a trigger body or `tx` block.
- `.on_conflict(...).update((old, new) => { … })`: upserts that read the row that was to be inserted.
- `.rename("New")` renames a table; `.add_index(..., name: "idx")` names an index.
- `a.diff_seconds(b)` for `DateTime` and `Time`.
- `if … { … } else { … }` and `skip()!;` in trigger bodies; the `.when(...)` condition narrows the body.
- `x.map(v => …)` on nullable values.
- `Db.sqlite_schema` and `Db.sqlite_temp_schema`: SQLite's catalog as read-only tables.
- `Db.table_info(name)`: the columns of a table (`pragma_table_info`).
- `@strict` tables (`CREATE TABLE … STRICT`), with every YQL type kept through the schema.

### Changed

- A division is not nullable when its divisor is known to be nonzero (a CHECK such as `x > 0`, `count()` of a group).
- Grouping by a table's primary key (or another unique key without NULLs) groups all its columns.
- A `.where(...)` may come before an inner, left or cross join.
- `count_nullable` no longer fires on `count(col)` that counts the matches of an outer join.
- `unindexed_filter` no longer fires on filters that only compare columns of two joined tables.
- Names used in a failed statement are not reported as unused, and a failed `let view` causes no follow-on errors.
- Faster compiles: schema introspection reuses its prepared queries, the manifest is indented in one pass, and large files compile in linear time (a typical file takes about a third of the work it did).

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

[Unreleased]: https://github.com/phdgamer0/yqlc/compare/v0.1.2...HEAD
[0.1.2]: https://github.com/phdgamer0/yqlc/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/phdgamer0/yqlc/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/phdgamer0/yqlc/releases/tag/v0.1.0
