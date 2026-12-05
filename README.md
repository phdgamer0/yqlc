# yqlc

**yqlc** compiles **YQL**, a typesafe query language that reads like a programming language, ahead of time to plain SQL.
It checks every query against the real schema of your database, so mistakes that SQL runs without complaint are caught at compile time:

- a `DELETE` with no `where`
- `SELECT *` by accident
- comparing with `NULL`
- mixing types
- string-built injections

```text
#Music = sqlite("./test_db/Chinook_Sqlite.sqlite");

alias long = .Milliseconds > 300000;

--- One track by id.
fn track_by_id(id: i64) = Music.Track.where(.TrackId == id).all_cols().first()!;

Music.Track.where(long).select(.Name, .Milliseconds // 1000 as secs)!;
Music.Track.all_rows().join(Music.Album).select(.Track.Name, .Album.Title as album)!;
```

```sql
-- name: track_by_id :one
-- params: ?1 id i64
SELECT "Track"."TrackId", "Track"."Name", … FROM "Track"
  WHERE "Track"."TrackId" = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract('{}', 'yqlc: parameter id is not a valid i64') END
  LIMIT 1;
```

Every value is what its type says or the statement fails: parameters, and columns whose type the database does not enforce, are checked when the statement runs ([Runtime checks](docs/BOOK.md#185-runtime-checks)). This listing is from a file that trusts Chinook's data (`#allow(unenforced_types, "…")`), so the columns are read unchecked.

## Documentation

- **[The YQL Programming Language](docs/BOOK.md)**: the book. Start here. It covers the language from the first program to schema changes, the compiler, diagnostics, a cookbook and the tools (formatter, editor, strict builds).
- [The book as a website](https://phdgamer0.github.io/yqlc/): the same book, one page per chapter, with search and YQL highlighting (built by `.github/workflows/book.yml`).
- [Language specification](docs/SPEC.md): the precise rules. It is the source of truth for the syntax.
- [Examples](examples/README.md): 52 small programs, from beginner to advanced, all compiled and run by the test suite.
- [Editor support](editors/README.md): VS Code extension and Neovim plugin (highlighting, plus a language server with diagnostics, quick fixes, completion, hovers with result types, row counts as inlay hints, and formatting).

## Install

```text
cargo install --path .          # puts yqlc in ~/.cargo/bin
yqlc -c program.yql             # print the SQL
yqlc -c program.yql -o out/     # one .sql file and one .json manifest per database
yqlc connect sqlite app.db -o app.yql   # start a program for an existing database
yqlc explain E0301              # explain an error code or lint
yqlc fmt .                      # format every .yql and .sql file (--check for CI)
yqlc fix program.yql            # apply the fixes that cannot change what the program does
yqlc -c program.yql --strict    # the strictest checking (also `#strict;` in the file)
```

## Status

**SQLite** is the only dialect implemented so far. Each dialect is finished completely before the next one starts. What works on SQLite:

- queries, joins, grouping
- functions and exported prepared statements
- inserts, updates, deletes and upserts
- transactions
- `if`/`match`, subqueries (also as values and in joins), set operations and recursive CTEs
- record types, `let` inside functions, modules (`use`) and a checked `raw<T>` escape hatch
- table changes: `create table`, `add_column`, `drop`, views, …
- CHECK constraints (`@check`) and enums, read as facts: constant writes they reject are errors, and arithmetic they bound needs no run-time check
- triggers (`let trigger … = Db.T.after_insert().run(…)!;`) and views made writable by `instead of` triggers
- tools: a formatter for YQL and SQL, `yqlc fix`, strict builds, and a language server

PostgreSQL (16 or newer) compiles queries: `yqlc schema pull` writes the schema snapshot, and `postgres("shop.schema.json")` reads it. Writes and schema changes on PostgreSQL, and the MySQL and T-SQL dialects, are designed in the spec but not built yet. The book's [Appendix E](docs/BOOK.md#appendix-e-what-is-not-implemented-yet) lists what is still missing.

## Development

```text
cargo build
cargo test        # includes the book's examples, the example programs and a fuzz test
```

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) describes the code layout, the tests and the core language rules.

Contributing, security reports and release steps: [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md), [RELEASING.md](RELEASING.md). Changes are listed in [CHANGELOG.md](CHANGELOG.md).

## License

Copyright (c) 2026 Yazdan Samari.

yqlc is source-available under the [Business Source License 1.1](LICENSE). You may read, change and redistribute it, and use it in production, including to compile queries for commercial applications. You may not offer yqlc, or a product built mainly on it, to others as a product or service without a commercial license from the author. The SQL and manifests that yqlc generates from your code are yours and are not covered by the license. Each version becomes available under the Apache License 2.0 four years after its release (version 0.1.0 on 2030-11-20).

Third-party components and their licenses are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
