# YQL Language Specification (v1 draft)

YQL is a typesafe, programming-language-style query language. `yqlc` compiles `.yql` files
ahead of time into SQL for **PostgreSQL**, **SQLite**, **MySQL** and **T-SQL**.

This document is the source of truth for the syntax. When the syntax changes, update it here first.

Examples use the Chinook sample DB in `test_db/Chinook_Sqlite.sqlite`
(`Track(TrackId, Name, AlbumId?, MediaTypeId, GenreId?, Composer?, Milliseconds, Bytes?, UnitPrice)`,
`Album(AlbumId, Title, ArtistId)`, `Genre(GenreId, Name?)`, `Employee(EmployeeId, …, ReportsTo?)`,
`Customer(CustomerId, FirstName, LastName, …, Email, SupportRepId?)`).
`Users` / `Account` are hypothetical tables used only for illustration.

---

## 1. Files, statements, comments

- Statements end with `;`. Blocks use `{ }`.
- A file is a **script** (top-level fired statements are emitted in order) **plus** named
  `fn` definitions (exported as named prepared statements).
- Comments:
  ```
  -- line comment
  /* block
     comment */
  --- doc comment, attached to the next fn and copied into the JSON manifest
  ```
- Modules: `use "./common.yql";` imports **all** top-level items of that file (aliases, fns,
  DB directives). There is no `pub`.

## 2. Database directives

```
#Music = sqlite("./test_db/Chinook_Sqlite.sqlite");
#Hr    = postgres("postgres://me@localhost/hr");
-- also: mysql("..."), tsql("...")
```

- `#Name = dialect("connection");` binds a database handle. The name is free; multiple DBs are
  allowed per file. Tables are accessed as `Music.Track`.
- The dialect constructor decides the output SQL dialect for everything touching that DB.
- A single query that mixes two DBs is a compile error.
- **Schema comes from introspection**: at compile time yqlc connects and reads tables, columns,
  types, nullability, PKs, FKs and indexes. DDL statements in the file are then applied to the
  compiler's schema model **in order** — later statements see created/altered tables, earlier ones don't.
- Identifiers match the DB **case-exactly**. `.trackid` → error `unknown column 'trackid' on Track, did you mean 'TrackId'?`.
  Emitted identifiers are always quoted: `"TrackId"` (PG/SQLite), `` `TrackId` `` (MySQL), `[TrackId]` (T-SQL).

Other directives:

```
#warn rows > 1000;     -- warn if a DML statement affects more than 1000 rows
#warn ratio > 0.5;     -- warn if it affects more than 50% of a table
#deny rows > 10000;    -- same, but a compile error
#impact on;            -- enable row-impact counting for server DBs (see §11)
```

## 3. Firing: the `!` suffix

A query is just a value until it is **fired** with a postfix `!`, the way `()` calls a function.

```
Music.Track.where(.TrackId > 18).all_cols()!;
```

- `!` may appear **only** at:
  - the end of a top-level statement,
  - the last expression of an `fn` body,
  - the end of a statement inside a `tx { }` block.
- `let x = q!;` is an error: yqlc never executes queries, so there is no result to bind.
- Prefix `!x` (logical NOT) and `!=` keep their usual meaning.

## 4. Safety markers: `.all_rows()` and `.all_cols()`

"Greedy" operations must be explicitly acknowledged, so an accidental `DELETE FROM Users;`
cannot compile.

| Marker | Required when | Applies to |
|---|---|---|
| `.all_rows()` | the statement has **no `where`** | SELECT, UPDATE, DELETE, `drop()`, `truncate()` |
| `.all_cols()` | a SELECT has **no `.select(...)`** (i.e. `SELECT *`) | SELECT |

- `.limit(n)` / `.first()` do **not** count as a filter: an unfiltered SELECT still needs `.all_rows()`.
- A **missing** marker is an error. A **redundant** marker is also an error
  (`.all_rows()` together with `.where`, `.all_cols()` together with `.select`).
- `.all_rows()` is called on the table source; `.all_cols()` is called after filtering/joining.
  Modifiers (`order_by`, `limit`, `offset`, `distinct`, `first`) may follow either.

```
Music.Track.all_rows().select(.Name)!;            -- SELECT "Name" FROM "Track";
Music.Track.where(.TrackId > 18).all_cols()!;     -- SELECT * FROM "Track" WHERE "TrackId" > 18;
Music.Track.all_rows().all_cols()!;               -- SELECT * FROM "Track";
Music.Track.all_rows().order_by(.Name).limit(10).select(.Name)!;

DB.Users.all_rows().delete()!;                    -- DELETE FROM "Users";
DB.Users.delete()!;                               -- ERROR: delete without where needs .all_rows()
Music.Track.where(.TrackId > 18)!;                -- ERROR: no projection, add .select(...) or .all_cols()
Music.Track.all_rows().select(.Name).all_cols()!; -- ERROR: redundant .all_cols()
Music.Track.all_rows().where(.TrackId > 1).select(.Name)!; -- ERROR: redundant .all_rows()
```

## 5. Bindings: `alias`, `let`, `let rec`

- `alias name = expr;` — compile-time, hygienic, inline substitution. Emits no SQL by itself.
  Works for predicates, expressions, and query fragments.
- `let name = query;` — becomes a CTE (`WITH name AS (...)`) in every statement that uses it.
- `let rec name = base.union_all(<query that references name>);` — recursive CTE.
- All bindings are immutable.

```
alias long = .Milliseconds > 300000;
let long_tracks = Music.Track.where(long);
long_tracks.all_rows().select(.Name)!;
-- WITH "long_tracks" AS (SELECT * FROM "Track" WHERE "Milliseconds" > 300000)
-- SELECT "Name" FROM "long_tracks";

-- Employee management chain
let rec chain = Music.Employee.where(.ReportsTo.is_null()).select(.EmployeeId, 0 as depth)
  .union_all(
    Music.Employee.join(chain, (e, c) => e.ReportsTo == c.EmployeeId)
      .select((e, c) => (e.EmployeeId, c.depth + 1 as depth))
  );
chain.all_rows().all_cols()!;
```

## 6. Functions

- `let` and `alias` may appear at the top level or inside fn bodies, and are block-scoped.
- `tx { }` is allowed only at the top level of a script, not inside fns.
- fns can call other fns. Recursion is an error (inlining must terminate).

Two forms:

```
--- Look up one track by id.
fn track_by_id(id: i64) = Music.Track.where(.TrackId == id).all_cols().first()!;

fn long_tracks(min: i64) {
  let t = Music.Track.where(.Milliseconds > min);
  t.select(.Name)!
}
```

- Parameters are typed. The return type is inferred, and an annotation is optional.
- A **fired** fn (its body ends with `!`) is **exported** as a named prepared statement.
  Parameters become placeholders: `$1, $2` (PG), `?` (SQLite, MySQL), `@p1, @p2` (T-SQL).
- An **unfired** fn returns a `Query<T>`. It is inlined at compile time, composable, and not exported:

```
fn gmail(q: Query<Customer>) = q.where(.Email.ends_with("@gmail.com"));
gmail(Music.Customer).select(.Email)!;
-- gmail() adds a where, so passing Music.Customer.all_rows() here would be a redundant-marker error
```

> Note: a bare table (`Music.Customer`) is a `Query<Customer>` with no filter yet. The
> `.all_rows()` / `.all_cols()` check runs on the **final fired statement**, after inlining.

## 7. Types

| YQL | Meaning |
|---|---|
| `i32`, `i64` | integers |
| `f64` | float |
| `Decimal` | exact numeric (e.g. Chinook `NUMERIC(10,2)`) |
| `bool` | boolean |
| `String<N>` | text, at most N characters (`NVARCHAR(200)` → `String<200>`) |
| `String` | unbounded text (`TEXT`) |
| `Date`, `Time`, `DateTime` | temporal |
| `Bytes` | binary |
| `Uuid`, `Json` | |
| `T?` | nullable `T` |
| `Query<T>` | an unfired query producing rows of `T` |
| `Track`, `Album`, … | the row type of a table (all its columns) |
| `type X = { … }` | a named record type (see below) |

### Record types (`type`)
Named row types for joined or projected queries:
```
type TrackAlbum = { Name: String<200>, album: String<160> };

fn long_named(q: Query<TrackAlbum>) = q.where(.Name.len() > 20);

long_named(Music.Track.join(Music.Album).select(.Track.Name, .Album.Title as album))!;
```
- Records are **structural**: a query matches a type when it has exactly the same column names
  and types (order does not matter, and extra or missing columns are errors). Length rules apply
  per field (`String<100>` fits a `String<200>` field).
- Table row types (`Track`) are predeclared records.
- Types are used in fn params (`Query<T>`), in fn return annotations (`-> T`, `-> T?`), and in the
  JSON manifest, where named types appear by name.
- Type declarations are top-level and imported by `use`, like aliases and fns.

### Strictness
- **No implicit conversions at all**: `i64 + f64`, `i32 + i64`, `Decimal * f64` and `.Name > 18`
  are all errors.
- Casting a value to its own type is a compile error (there is no `redundant_cast` lint).
- Casts use **constructor functions** only: `f64(.Milliseconds)`, `i32(x)`, `i64(x)`, `String(x)`,
  `Decimal(x)`, `Date(x)` … (`as` is reserved for column aliases).

### Introspected type mapping
| DB type | YQL |
|---|---|
| `INTEGER`, `INT`, `BIGINT` | `i64` (`INT4`/`INT`/`SMALLINT` → `i32` on PG, MySQL and T-SQL) |
| `REAL`, `DOUBLE`, `FLOAT` | `f64` |
| `NUMERIC`, `DECIMAL` | `Decimal` |
| `VARCHAR(N)`, `NVARCHAR(N)`, `CHAR(N)` | `String<N>` |
| `TEXT`, `CLOB` | `String` |
| `DATE` / `TIME` / `DATETIME`, `TIMESTAMP` | `Date` / `Time` / `DateTime` |
| `BLOB`, `BYTEA`, `VARBINARY` | `Bytes` |
| `BOOLEAN`, `BIT` | `bool` |
| `UUID`, `UNIQUEIDENTIFIER` | `Uuid` |
| `JSON`, `JSONB` | `Json` |
| `NOT NULL` absent | `T?` |

An unmappable type is a compile error that names the column.

### String length limits
- `String<N>` fits into `String<M>` only when `N <= M`. Anything fits into an unbounded `String`.
  An unbounded `String` does **not** fit into `String<M>`.
- A literal `"abc"` has type `String<3>`. A literal that is too long for its column is a compile error:
  ```
  Music.Genre.insert({ GenreId: 40, Name: "x".repeat(500) })!;
  -- error: String<500> does not fit Genre.Name: String<120>
  ```
- Lengths add with `++`: `String<200> ++ String<7>` is `String<207>`. Concatenating with an unbounded `String` gives an unbounded `String`.
- `.truncate(n)` explicitly narrows to `String<n>` (→ `SUBSTR`/`SUBSTRING`/`LEFT`):
  ```
  Music.Track.where(.TrackId == 5).update({ Name: (.Name ++ " (live)").truncate(200) })!;
  ```
- Other string-producing methods: `.lower()`, `.upper()`, `.trim()` keep N; `.substr(s, len)` with a
  literal `len` gives `String<len>`; `.repeat(k)` with literal `k` gives `String<N*k>`.
- **fn params** typed `String<N>` are checked at runtime:
  1. The max length is recorded in the JSON manifest so generated bindings validate it.
  2. yqlc emits a guard in the SQL where the dialect allows it. PG uses a `CASE` that raises an error via a cast, T-SQL uses `IF LEN(@p1) > N THROW …`, and MySQL uses `SIGNAL`. SQLite has no RAISE outside triggers, so the guard is skipped there and yqlc warns that only the manifest enforces the limit.
  A `String` (unbounded) param has no guard, and inserting it into a bounded column requires `.truncate(n)`.

### Nulls
- Nullable columns have type `T?`. Using `T?` where `T` is expected is an error
  (`.Composer == "AC/DC"` is an error because `Composer` is `String?`).
- Handle nulls with `.is_null()`, `.is_some()` and `x ?? default`. **There is no unwrap.**
- `null` is only valid where a `T?` is expected.
- `left_join` makes the right-hand row's columns `T?`; `right_join` does the same for the left side, and `full_join` for both.
- **Join conditions exception**: inside a join's `ON` condition only, `T? == T` and `T? == T?` are
  allowed for **equality** (`==` only, not `!=`, `<` …), because SQL drops rows whose key is NULL,
  which is exactly the join semantics. Safety rules for this exception:
  - It applies only to a bare column reference on each side (`t.AlbumId == a.AlbumId`), not to
    arbitrary expressions, so null cannot leak through arithmetic or functions.
  - The inner side of an inner join keeps its declared types. Rows whose key is NULL can never
    match, so no `T?` is narrowed or widened implicitly.
  - In `left_join` / `right_join` / `full_join`, the outer side still becomes `T?` as usual.
  - FK-inferred joins (`.join(Music.Album)`) use the same rule.
  ```
  Music.Track.join(Music.Album, (t, a) => t.AlbumId == a.AlbumId)   -- ok: i64? == i64 in ON
  Music.Track.where(.AlbumId == 1)                                  -- error: i64? == i64 outside ON
  Music.Track.where((.AlbumId ?? 0) == 1)                           -- ok
  ```

```
Music.Track.where(.Composer.is_some()).select(.Name)!;
Music.Track.where((.Composer ?? "") == "AC/DC").select(.Name)!;
```

### Literals

| Literal | Type |
|---|---|
| `18` | `i64` |
| `18i32` | `i32` |
| `1.5` | `f64` |
| `0.99d` | `Decimal` |
| `"s"`, `'s'` | `String` (escapes `\n \r \t \0 \\ \" \'`) |
| `date"2009-01-01"`, `time"12:00:00"`, `datetime"2009-01-01T12:00:00"` | temporal |
| `uuid"…"` | `Uuid` |
| `b"…"` | `Bytes` |
| `true`, `false` | `bool` |
| `null` | any `T?` |

## 8. Expressions

### Column references
- `.Col` refers to a column of the single source in scope.
- With multiple sources (joins), use lambdas `(t, a) => t.Name` or the qualified form `.Album.Title`.

### Operators

| Kind | Operators |
|---|---|
| comparison | `== != < <= > >=` |
| logic | `&& \|\| !` **or** `and or not` (both spellings are accepted) |
| arithmetic | `+ - *`, `/` (both operands must have the same type; the result keeps that type), `//` (integer/floor division, integers only), `%` (modulo) |
| string concat | `++` (→ `\|\|` in PG/SQLite, `CONCAT()` in MySQL, `+` in T-SQL); `+` is numeric only |
| null default | `??` (→ `COALESCE`) |

### Built-in methods
- Strings: `.contains(s)`, `.starts_with(s)`, `.ends_with(s)`, `.like(pattern)`, `.lower()`,
  `.upper()`, `.len()` (→ `i64`), `.trim()`, `.substr(start, len)`, `.truncate(n)`, `.repeat(k)`
  (see §7 for the resulting `String<N>` lengths).
- Membership and ranges: `.in([1, 2, 3])`, `.in(subquery)`, `.between(a, b)`.
- Nulls: `.is_null()`, `.is_some()`.
- Ordering: `.asc()`, `.desc()` (only inside `order_by`).
- Subqueries: `q.exists()`, `.in(q)`. Correlated subqueries reference outer rows via lambdas.

```
Music.Track.where(.AlbumId.in(Music.Album.where(.ArtistId == 1).select(.AlbumId))).select(.Name)!;
Music.Album.where(a => Music.Track.where(t => t.AlbumId == a.AlbumId && t.Milliseconds > 600000).exists())
  .select(.Title)!;
```

### Precedence (highest first)
| Level | Operators | Assoc |
|---|---|---|
| 1 | method call `.m()`, column `.Col`, call `f()` | left |
| 2 | unary `!` `not` `-` | right |
| 3 | `*` `/` `//` `%` | left |
| 4 | `+` `-` `++` | left |
| 5 | `==` `!=` `<` `<=` `>` `>=` | none (`a < b < c` is an error) |
| 6 | `&&` `and` | left |
| 7 | `\|\|` `or` | left |
| 8 | `??` | right |
| 9 | `as` (alias, only in `select`) | n/a |

- Postfix `!` (fire) is not an operator. It may only end a statement (§3).
- `<…>` is parsed as generic arguments only in type positions (after `:`, `->`, `type X =`, inside
  `Query<…>`) and directly after `raw`. Everywhere else `<` is less-than.
- `-5` is unary minus applied to `5`. The optimizer folds it into a literal.
- Mixing `&&` and `||` without parentheses gives the pedantic lint `mixed_logic`.

### Date/time functions
- `now()` → `DateTime`, `today()` → `Date`.
- `.year()`, `.month()`, `.day()`, `.hour()`, `.minute()`, `.second()` → `i32`.
- `.date()` on a `DateTime` → `Date`.
- Intervals: `days(n)`, `hours(n)`, `minutes(n)`, `seconds(n)`, `months(n)`, `years(n)`.
  `DateTime ± interval` → `DateTime`, and `Date ± days/months/years` → `Date`.
- `a.diff_days(b)` → `i64`.
- Each of these compiles to the dialect's native form (`strftime`/`julianday` on SQLite, `EXTRACT`/`INTERVAL` on PG, `DATE_ADD` on MySQL, `DATEADD`/`DATEDIFF` on T-SQL).

### Math functions
- `abs(x)`, `ceil(x)`, `floor(x)` keep the type of `x`.
- `round(x, n)` with a literal `n` keeps the type (`f64` or `Decimal`).
- `min`/`max` are aggregates (§9). Use `greatest(a, b)` / `least(a, b)` for two values.
- JSON operators are out of scope for v1.

### Conditionals (→ `CASE`)

```
Music.Track.all_rows().select(.Name, if .Milliseconds > 300000 { "long" } else { "short" } as len)!;
Music.Track.all_rows().select(.Name, match .MediaTypeId { 1 => "MPEG", 2 => "AAC", _ => "Other" } as kind)!;
```

- All arms must have the same type.
- `match` requires a `_` arm unless it is exhaustive (only possible for `bool`).
- `else if` chains are allowed.

### Raw SQL escape hatch

```
Music.Track.all_rows().select(.Name, raw<f64>("random()") as r)!;
raw<bool>("{} @@ to_tsquery({})", .Body, q)        -- slots: values are always bound
raw<bool>("Name = '" ++ name ++ "'")              -- ERROR: raw needs a string literal
```
- The first argument **must be a string literal**. Concatenation, params, aliases and `let`
  bindings are compile errors.
- Values enter only through `{}` slots. Each slot takes a typed YQL expression: a column becomes a
  quoted identifier, and a param or literal becomes a bound placeholder. A slot is never interpolated as text.
- The number of slots must equal the number of arguments.
- The result is typed by the annotation, is otherwise unchecked, and always triggers the `raw_sql` lint (warn).
- See §13 for the full injection model.

## 9. Queries

### Methods

| Method | SQL |
|---|---|
| `DB.Table` | source (`FROM`) |
| `.where(pred)` | `WHERE` (`HAVING` after `group_by`) |
| `.select(e1, e2 as x, …)` | projection |
| `.join(T)`, `.join(T, (a, b) => …)` | `INNER JOIN … ON` |
| `.left_join` / `.right_join` / `.full_join` / `.cross_join` | the corresponding joins |
| `.group_by(…)` | `GROUP BY` |
| `.order_by(.Name.desc(), .TrackId)` | `ORDER BY` |
| `.limit(n)`, `.offset(n)` | `LIMIT/OFFSET`, or `TOP` / `OFFSET … FETCH` in T-SQL |
| `.distinct()` | `SELECT DISTINCT` |
| `.first()` | `LIMIT 1` / `TOP 1`; the result is `T?` |
| `.union(q)`, `.union_all(q)`, `.intersect(q)`, `.except(q)` | set operations (column types must match) |

### Projection
```
Music.Track.all_rows().select(.Name, .Milliseconds // 1000 as secs)!;
```
Multi-source:
```
Music.Track.join(Music.Album)
  .where((t, a) => a.Title == "Let There Be Rock")
  .select((t, a) => (t.Name, a.Title as album))!;
-- equivalently
Music.Track.join(Music.Album)
  .where(.Album.Title == "Let There Be Rock")
  .select(.Track.Name, .Album.Title as album)!;
```

### Joins
- `.join(Music.Album)` infers the `ON` clause from the foreign key (`Track.AlbumId → Album.AlbumId`).
  It is an error if there is no FK, or more than one.
- An explicit condition is always allowed: `.join(Music.Genre, (t, g) => t.GenreId == g.GenreId)`.

### Aggregates
- `count()`, `count(.x)`, `sum(.x)`, `avg(.x)`, `min(.x)`, `max(.x)`.
- After `group_by`, `select` may only use grouped keys and aggregates (type-checked).
- `.where` after `group_by` becomes `HAVING` and may use select aliases.

```
Music.Track.all_rows()
  .group_by(.AlbumId)
  .select(.AlbumId, count() as n, sum(.Milliseconds) as total)
  .where(.n > 10)!;
-- SELECT "AlbumId", COUNT(*) AS "n", SUM("Milliseconds") AS "total"
-- FROM "Track" GROUP BY "AlbumId" HAVING COUNT(*) > 10;
```

### Window functions
```
Music.Track.all_rows().select(
  .Name,
  row_number().over(partition_by: .AlbumId, order_by: .Milliseconds.desc()) as rn
)!;
```

## 10. DML, DDL, transactions

### Insert
```
Music.Genre.insert({ GenreId: 30, Name: "Synth" })!;
Music.Genre.insert([{ GenreId: 31, Name: "A" }, { GenreId: 32, Name: "B" }])!;
DB.Archive.insert(Music.Track.where(.TrackId < 5).select(.TrackId, .Name))!;
```
- Fields are checked against the columns (names and strict types).
- A missing NOT NULL column without a default is an error.

### Update
```
Music.Track.where(.TrackId == 5).update({ Name: "x", UnitPrice: .UnitPrice * 2.00d })!;
Music.Track.all_rows().update({ UnitPrice: 0.99d })!;   -- .all_rows() required
```

### Delete
```
Music.Track.where(.TrackId == 5).delete()!;
DB.Users.all_rows().delete()!;
```

### Returning
```
Music.Genre.insert({ GenreId: 33, Name: "X" }).returning(.GenreId)!;
```
- PG and SQLite: `RETURNING`. T-SQL: `OUTPUT inserted.…`. MySQL: **compile error**.

### Upsert
```
Music.Genre.insert({ GenreId: 1, Name: "Rock" }).on_conflict(.GenreId).update({ Name: "Rock" })!;
Music.Genre.insert({ GenreId: 1, Name: "Rock" }).on_conflict(.GenreId).ignore()!;
```
- PG/SQLite: `ON CONFLICT`. MySQL: `ON DUPLICATE KEY UPDATE` / `INSERT IGNORE`. T-SQL: `MERGE`.

### Create table
```
Music.create table Playlist2 {
  id: i64 @pk @auto,
  name: String @unique,
  owner_id: i64? @ref(Music.Customer.CustomerId) @on_delete(cascade),
  created: DateTime = now(),
  @index(name, owner_id),
}!;
```
- Column attributes: `@pk`, `@auto`, `@unique`, `@ref(DB.Table.Col)`, `@on_delete(cascade|restrict|set_null|no_action)`,
  `@on_update(...)`. Defaults use `= expr`.
- Table-level attributes: `@index(cols…)`, `@unique(cols…)`, `@pk(cols…)` (composite).

### Alter / drop
```
Music.Track.add_column(rating: i32? = null)!;
Music.Track.rename_column(.Name, "Title")!;
Music.Track.drop_column(.Bytes)!;
Music.Track.add_index(.Name, .AlbumId)!;
Music.Playlist2.all_rows().truncate()!;
Music.Playlist2.all_rows().drop()!;
```

### Transactions
```
DB.tx {
  DB.Account.where(.id == 1).update({ bal: .bal - 10.00d })!;
  DB.Account.where(.id == 2).update({ bal: .bal + 10.00d })!;
}
```
- `BEGIN; … COMMIT;` (T-SQL: `BEGIN TRANSACTION; … COMMIT;`).

### Migrations
- Out of scope for v1.

## 11. Ahead-of-time safety checks

1. **Impact report**: for each UPDATE/DELETE (and INSERT…SELECT), yqlc runs a read-only `COUNT(*)`
   of the same `where` against the DB, inside a transaction that is rolled back, and reports e.g.
   `warning: delete affects 3503 rows (Track)`.
   - On by default for `sqlite(...)`, because it is a local file and cheap to query.
   - For `postgres/mysql/tsql` it is opt-in (`--impact` or `#impact on;`), so a compile never
     silently queries what may be a production server. Introspection always happens.
2. **Thresholds**: `#warn rows > N;`, `#warn ratio > R;`, `#deny …` (see §2).
3. **Static lints**: see §13.3 for the full catalogue and §13.2 for how lints are configured.
4. **Warnings are errors by default** (see §14.3). `--allow-warnings` relaxes this for local work.

## 12. CLI & output

```
yqlc -c file.yql -o out/            # one file per DB: out/Music.sql, out/Hr.sql (+ .json manifests)
yqlc -c file.yql -o out.sql         # allowed when the file uses exactly one DB
     -t <dialect>                   # optional override of the directive's dialect
     --impact                       # enable impact counting for server DBs
     --allow-warnings               # warnings no longer fail the build (default: they do)
     --pedantic                     # enable the pedantic lint group
     -O0 | -O1 | -O2                # optimizer level (default -O1), see §15
     --explain-opt                  # print optimizer rewrites as notes
     --format human|json            # diagnostic format
yqlc fix file.yql                   # apply machine-applicable suggestions
yqlc explain E0304                  # long-form explanation of an error code
```

Output format (`out/Music.sql`):
```
-- name: track_by_id :one
-- params: id i64
SELECT * FROM "Track" WHERE "TrackId" = ? LIMIT 1;

-- statement 3
DELETE FROM "Users";
```
- fn kinds: `:one` (`.first()`), `:many` (SELECT), `:exec` (DML/DDL), `:execrows` (DML whose affected count matters).
- `out/Music.json` manifest: for each exported fn, its name, doc comment, kind, params (name, type),
  and result columns (name, type, nullability), for future codegen of Rust/TS bindings.

## 13. Injection safety and lints

### 13.1 Injection guarantees (always enforced, cannot be disabled)
1. **Params are always bound.** fn params never become SQL text. They are always `$n` (PG), `?`
   (SQLite, MySQL) or `@pn` (T-SQL), including in `LIMIT`, `OFFSET` and `IN` lists.
   An array param in `.in(ids)` compiles to `= ANY($1)` on PG. Other dialects need a fixed-size
   array type `[i64; 10]`, which expands to `IN (?, ?, …)`, or the code is a compile error.
2. **No dynamic identifiers.** Table and column names must be known at compile time. There is no
   `DB[name]` or `.col(param)`. Dynamic sorting uses `match`, which compiles to `CASE` inside `ORDER BY`:
   ```
   fn tracks_sorted(by: String<10>) =
     Music.Track.all_rows()
       .order_by(match by { "len" => .Milliseconds, "bytes" => .Bytes ?? 0, _ => .TrackId })
       .select(.Name)!;
   -- ORDER BY CASE WHEN ? = 'len' THEN "Milliseconds" WHEN ? = 'bytes' THEN COALESCE("Bytes", 0) ELSE "TrackId" END
   ```
3. **`raw<T>`** accepts only a string literal, with values passed through bound `{}` slots (§8).
4. **LIKE params are escaped.** When the argument of `.contains(q)`, `.starts_with(q)` or `.ends_with(q)` is
   a param or column, `%`, `_` and `\` are escaped and an `ESCAPE '\'` clause is emitted, so the
   user's input can never act as a wildcard. `.like(param)` lets the caller control the wildcards and
   triggers the `like_param` lint (warn).
5. **Literal escaping.** String, bytes and temporal literals are escaped per dialect when emitted:
   quotes are doubled, MySQL backslashes are escaped, NUL is rejected, and T-SQL strings use `N'…'`.
   Literals are never copied into the output unescaped.
6. **Guards for `String<N>` params** (§7) reject oversized input where the dialect allows it.

### 13.2 Lint configuration (Rust-style attributes)
Every lint has a name and a level, which is one of `allow`, `warn` or `deny`.
```
#deny(select_without_limit);                       -- with `;` → applies to the whole file

#allow(leading_wildcard, "search box, small table")  -- no `;` → applies to the next item
fn search(q: String<50>) = Music.Track.where(.Name.contains(q)).select(.Name)!;
```
- Scopes: the whole file (with `;`), or the next item (fn, statement, `tx {}` block, `let`/`alias`). The innermost scope wins.
- Every `#allow(...)` **must include a reason string**. An allow without a reason is a compile error. Reasons are copied into the JSON manifest so reviewers can audit them.
- `#warn(lint)` / `#deny(lint)` raise or lower a lint's level, and do not need a reason.
- `#deny(...)` with parentheses is a lint level. `#deny rows > N;` without parentheses is a row
  threshold (§2). The parser tells them apart by the `(`.
- Warnings fail the build by default (§14.3). `--allow-warnings` turns that off. `#allow` with a reason is the per-item way to silence a lint.
- A lint whose default is **deny** can still be allowed, but only with a reason.

### 13.3 Lint catalogue (default levels)

**Query performance**
| Lint | Default | Fires on |
|---|---|---|
| `non_sargable` | warn | a function or expression on an indexed column in `where` (`.Name.lower() == x`) |
| `leading_wildcard` | warn | LIKE patterns starting with `%`, including `.contains()` / `.ends_with()` |
| `unindexed_filter` | warn | `where` on a column with no index (on tables above a size threshold, if impact data is available) |
| `unindexed_join` | warn | a join key with no index on either side |
| `large_offset` | warn | `.offset(n)` with literal n > 1000; suggests keyset pagination |
| `select_without_limit` | warn | an `.all_rows()` SELECT without `.limit` on a large table (uses impact counts) |

**Correctness traps**
| Lint | Default | Fires on |
|---|---|---|
| `not_in_nullable` | **deny** | `!x.in(subquery)` where the subquery column is `T?` (if any NULL is present, nothing matches) |
| `float_equality` | warn | `==` / `!=` on `f64` |
| `float_money` | warn | `f64` columns or casts named like `price`, `amount`, `total`, `cost`, `balance`; suggests `Decimal` |
| `distinct_after_join` | warn | `.distinct()` on a joined query, which often hides a wrong join |
| `order_by_in_subquery` | warn | `order_by` without `limit` in a subquery or CTE, where the ordering is ignored |
| `count_nullable` | warn | `count(.x)` on a `T?` column, which silently skips NULLs; use `count()` or `.x.is_some()` |
| `tautology` / `contradiction` | warn | `.TrackId == .TrackId`, `.x > 5 && .x < 3` |
| `like_param` | warn | `.like(param)`, where the caller controls the wildcards |
| `useless_default` | warn | `x ?? d` where `x` is not nullable |

**Data safety**
| Lint | Default | Fires on |
|---|---|---|
| `plaintext_secret` | **deny** | inserting or updating a literal or param into a column named like `password`, `passwd`, `secret`, `token`, `api_key` |
| `update_pk` | warn | an `update` that sets a primary key column |
| `cross_join` | **deny** | any `cross_join`; it must be explicitly allowed with a reason |
| `drop_in_script` | warn | `drop` / `drop_column` / `truncate` outside a `tx {}` block |
| `delete_without_returning_in_tx` | warn | a `delete` inside `tx {}` without `.returning`, so nothing records what was removed |
| `raw_sql` | warn | any `raw<T>` |

**Style / hygiene**
| Lint | Default | Fires on |
|---|---|---|
| `unused_alias` / `unused_let` / `unused_param` / `unused_type` | warn | unused bindings |
| `shadowed_binding` | warn | an alias/let/param that shadows another name in scope |
| `magic_number` | pedantic | numeric literals other than 0/1 in `where`; suggests an `alias` |
| `missing_doc` | pedantic | an exported fn without a `---` doc comment |
| `long_chain` | pedantic | a method chain longer than 8 calls; suggests splitting with `let`/`alias` |
| `mixed_logic` | pedantic | `&&` and `\|\|` mixed without parentheses |
| `implicit_order` | pedantic | `.limit`/`.first` without `.order_by` (the result is nondeterministic) |

`pedantic` lints are off by default and enabled with `#pedantic;` (file) or `--pedantic`. Each one can
then be adjusted individually with `#allow`/`#warn`/`#deny`.

> `redundant_cast` is not a lint: under strict typing a cast to the same type is already a compile error.

## 14. Diagnostics

### 14.1 Format (rustc-style)
Every diagnostic has a **severity**, a **code** (errors) or **lint name** (warnings), a primary
source span, optional secondary labelled spans, `note:` lines (facts), and `help:` lines
(suggestions, with a rendered fix where possible).

```
error[E0304]: delete without a filter needs .all_rows()
  --> app.yql:12:1
   |
12 | DB.Users.delete()!;
   | ^^^^^^^^^^^^^^^^^ this deletes every row in "Users"
   |
   = note: Users currently has 4,812 rows (impact check)
   = help: if you really mean every row, say so:
   |
12 | DB.Users.all_rows().delete()!;
   |         +++++++++++
   = help: or add a filter: DB.Users.where(.Id == id).delete()!;
```

```
error[E0301]: mismatched types: cannot compare `i64?` with `i64`
  --> app.yql:4:22
   |
 4 | Music.Track.where(.AlbumId == 1).select(.Name)!;
   |                   --------    ^ this is `i64`
   |                   |
   |                   `AlbumId` is nullable (`i64?`)
   |
   = note: NULL == 1 is never true in SQL, so rows with a NULL AlbumId would silently disappear
   = help: provide a default:   (.AlbumId ?? 0) == 1
   = help: or exclude NULLs explicitly:   .AlbumId.is_some() && (.AlbumId ?? 0) == 1
```

```
warning[leading_wildcard]: pattern starts with a wildcard, so no index can be used
  --> app.yql:9:38
   |
 9 | fn search(q: String<50>) = Music.Track.where(.Name.contains(q)).select(.Name)!;
   |                                              ^^^^^^^^^^^^^^^^ compiles to LIKE '%' || ? || '%'
   |
   = note: Track has 3,503 rows; this scans all of them
   = help: use .starts_with(q) if prefix search is enough
   = help: or silence it with a reason: #allow(leading_wildcard, "…")
   = note: `#[warn(leading_wildcard)]` is on by default; warnings are errors unless --allow-warnings
```

Rules:
- Every error has a stable code `Ennnn`. `yqlc explain Ennnn` prints a long explanation with
  wrong and right examples, and every code has an entry.
- Lint warnings are identified by their lint name (`warning[non_sargable]`).
- Every diagnostic has at least one `help:` unless no fix exists. Where it is unambiguous, the help
  is a concrete rewrite rendered as a diff (`+++` / `---` markers).
- Each suggestion has an applicability: **machine-applicable** (used by `yqlc fix`), **maybe-incorrect**
  (shown, not auto-applied), or **has-placeholders** (e.g. `.where(<condition>)`).
- Notes include live facts where available: row counts from the impact check, the column's declared
  DB type, the FK path used for an inferred join, and the dialect that lacks a feature.
- Colors are used on a TTY and disabled with `NO_COLOR` or when output is piped.

### 14.2 Behaviour
- **Error recovery**: the parser and checker recover (they resync at `;` / `}`) and report **all**
  errors in one run. Follow-on errors caused by an earlier error are suppressed (via a poisoned/error type).
- Diagnostics are sorted by file and position. At the end: `error: could not compile app.yql (3 errors, 2 warnings)`.
- **Did-you-mean everywhere**: unknown tables, columns, methods, fns, types, aliases, lint names,
  directives and dialects get edit-distance suggestions. Case-only differences are always suggested
  (`.trackid` → `.TrackId`).
- `--format json`: one JSON object per diagnostic (code/lint, severity, message, spans with
  file/line/col/byte offsets and labels, notes, helps with replacement edits and applicability).
  Intended for editors, CI annotations and a future LSP.
- `yqlc fix file.yql` applies all machine-applicable suggestions in place, re-checks, and prints
  what it changed. `--dry-run` shows the diff only.
- No output files are written if there is any error (including warnings, which are errors by default).

### 14.3 Strictness
- **Warnings are errors by default.** Any warning gives exit code 1 and writes no output.
  `--allow-warnings` turns this off for local iteration.
- Opt-in **pedantic** group (`#pedantic;` / `--pedantic`) on top: `missing_doc`, `magic_number`,
  `long_chain`, `implicit_order`.
- Silencing is explicit and auditable: `#allow(lint, "reason")` only, with reasons copied into the manifest.
- The always-on rules (strict typing, null rules, safety markers, injection guarantees) are
  **errors, not lints**, and cannot be allowed.

### 14.4 Error code ranges
| Range | Area | Examples |
|---|---|---|
| E00xx | lexer | E0001 invalid character, E0002 unterminated string, E0003 bad literal suffix |
| E01xx | parser / syntax | E0101 expected `;`, E0102 `!` not at statement end, E0103 unbalanced braces |
| E02xx | name resolution | E0201 unknown table, E0202 unknown column, E0203 unknown DB handle, E0204 cross-DB query |
| E03xx | types & safety markers | E0301 mismatched types, E0302 nullable misuse, E0303 string too long, E0304 missing `.all_rows()`, E0305 missing `.all_cols()`, E0306 redundant marker, E0307 non-grouped column after `group_by` |
| E04xx | injection rules | E0401 `raw` needs a literal, E0402 slot count mismatch, E0403 dynamic identifier |
| E05xx | DB / introspection | E0501 cannot connect, E0502 unmappable column type, E0503 ambiguous FK join |
| E06xx | dialect support | E0601 `.returning` unsupported on MySQL, E0602 array param needs a fixed size |
| E07xx | attributes / lints | E0701 `#allow` without a reason, E0702 unknown lint name |

## 15. Optimizer

The optimizer (`src/optimizer.rs`) rewrites the typed IR between checking and SQL emission.

Invariants:
- Every pass is **semantics-preserving**, including NULL semantics, row multiplicity and ordering
  guarantees. A pass that cannot prove equivalence does nothing.
- Lints and errors run on the **source** before optimization, so the optimizer never hides a diagnostic.
- Exported fn signatures (params, result columns, kind) never change.
- Output must be deterministic: the same input always gives byte-identical SQL.
- Levels: `-O0` (no rewrites, SQL mirrors the source), `-O1` (default: expression and CTE passes),
  `-O2` (adds join/projection and dialect-aware passes).
- `--explain-opt` prints each rewrite as a `note:` with the before and after.

### Passes
**Expression simplification** (`-O1`)
- Constant folding: `1000 * 60` → `60000`, `"a" ++ "b"` → `"ab"`.
- Boolean simplification: `!(a > b)` → `a <= b` (only for non-nullable operands), `x && true` → `x`,
  `x || false` → `x`, double negation.
- Chained `.where(a).where(b)` → `WHERE a AND b`. Duplicate predicates are removed.
- `.between` / `.in([single])` normalization (`.in([5])` → `= 5`).
- `??` on a non-nullable operand is removed (this is also the `useless_default` warning at check time).

**CTE / subquery** (`-O1`)
- `let` CTEs used once are inlined. Unused CTEs are removed. `let rec` is never inlined.
- Predicate pushdown into CTEs and derived tables when the predicate only references passed-through columns.
- `.in(subquery)` → `EXISTS` / semi-join when the subquery column is non-nullable (keeps NOT IN semantics safe).

**Join / projection** (`-O2`)
- Projection pruning: unused columns of inner queries and CTEs are dropped.
- Join elimination: an inner join whose columns are never used is removed **only** when an FK plus
  NOT NULL guarantee exactly one match. A `left_join` is removed when the joined key is unique.
- `.distinct()` is removed when the projection includes a PK or unique key of every source.

**Dialect-aware** (`-O2`)
- Array `.in(param)` → `= ANY($1)` (PG).
- `.first()` → `LIMIT 1` / `TOP 1` / `FETCH FIRST 1 ROWS ONLY`, whichever is native.
- `EXISTS` vs `IN` chosen per dialect when they are equivalent.
- `COALESCE` with constant arguments is folded.

## 16. Open questions

None currently. Nullable FK joins, the type mapping, and row-type naming were resolved in §7.

## 17. Implementation notes (tokenizer gaps vs. current `src/tokenizer.rs`)

New tokens needed: postfix `!` (fire) vs prefix `!` (NOT; disambiguated in the parser), `@`, `?`,
`??`, `++`, `=>`, `->`, `:`, `{ } [ ]`, `/* */`, `---` doc comments, `#allow/#warn/#deny(...)` attributes, `[T; N]` array types, numeric suffixes (`18i32`,
`0.99d`; currently rejected by the "invalid character after number literal" check), `<N>` type arguments (`String<200>`, `Query<T>`), prefixed
strings (`date"…"`, `time"…"`, `datetime"…"`, `uuid"…"`, `b"…"`).

New keywords: `fn let rec alias use type if else match tx create table as true false null`
(remove `query`, `select`, `where`, `all` as keywords: they are now ordinary method names).
