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
- Modules: `use "./common.yql";` imports **all** definitions of that file (DB directives,
  aliases, `let`s, types and fns). There is no `pub`. The path is relative to the importing file,
  and SQLite paths inside the imported file are relative to that file. An imported file may contain only definitions
  (E0210), a file is read once however often it is imported, and cycles are E0209. Details in §26.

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
- Lifetimes: `let view name = query!;` creates a VIEW (it stays in the database) and
  `let temp name = query!;` a TEMP VIEW (it lives until the connection that runs the script closes).
  Both are schema changes, so they are fired, and later statements read them by name (`name` or
  `DB.name`) like a read-only table. `let rec view` / `let rec temp` make a recursive query a view.
  Details in §23.
- Inside a fn body, `let name = query;` is a CTE of the statement the fn produces (SQL name
  `fn.name`). It is computed once per statement, so it cannot depend on the caller's row (E0356;
  use `alias` for that). `let rec` works there too (§27); `let view` / `let temp` (E0349) are
  top-level only.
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

- `let` and `alias` may appear at the top level or inside fn bodies, and are block-scoped
  (a local `let` is a CTE of the statement the fn produces, §5, §26).
- `tx { }` is allowed only at the top level of a script, not inside fns.
- fns can call other fns. Recursion is an error (inlining must terminate).
- A call passes arguments by position, by name, or both: `f(1, 2)`, `f(lo: 1, hi: 2)`,
  `f(1, hi: 2)` (§27).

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
  Parameters become placeholders: `$1, $2` (PG), `?1, ?2` (SQLite, numbered so a parameter used twice
  is bound once), `?` (MySQL), `@p1, @p2` (T-SQL).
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
| `DateTimeTz` | a moment in time (`timestamptz`); PostgreSQL only (§33) |
| `Bytes` | binary |
| `Uuid`, `Json` | |
| `T?` | nullable `T` |
| `Query<T>` | an unfired query producing rows of `T` |
| `Track`, `Album`, … | the row type of a table (all its columns) |
| `type X = { … }` | a named record type (see below) |
| `type X = enum("a", "b")` | text that is one of these values (§29) |

### Record types (`type`)
Named row types for joined or projected queries:
```
type TrackAlbum = { Name: String<200>, album: String<160> };

fn long_named(q: Query<TrackAlbum>) = q.where(.Name.len() > 20);

long_named(Music.Track.all_rows().join(Music.Album).select(.Track.Name, .Album.Title as album))
  .order_by(.Name).all_cols()!;
```
- Records are **structural**: a query matches a type when it has exactly the same column names
  and its column types fit the fields (order does not matter, and extra or missing columns are
  E0301). Fitting is the argument rule of fns: `String<100>` fits a `String<200>` field, and
  `T` fits `T?`.
- The argument of a `Query<X>` parameter is a finished query: it chooses its rows itself
  (`.where` / `.all_rows()`, E0304 otherwise) and its columns (`.select` / `.all_cols()`). It
  becomes a CTE (SQL name `fn(param)`) and cannot depend on the caller's row (E0356).
- Table row types (`Track`) are predeclared records.
- Types are used in fn params (`Query<X>`), in fn return annotations (`-> X`, `-> X?` for exported
  fns, `-> Query<X>` for templates), and in the JSON manifest, where an exported fn annotated with a
  record gets `"type": "X"`. A record is not a value type: `x: X` is E0208 (write `Query<X>`).
- Type declarations are top-level and imported by `use`, like aliases and fns. A type named like a
  table of a declared database is E0346, a duplicate field E0205, a field of a query type and an
  empty record E0208. An unused type raises `unused_type`.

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
| `JSON`, `JSONB` | `Json` (on PostgreSQL only `jsonb`, §32) |
| `TIMESTAMPTZ` (PostgreSQL) | `DateTimeTz` |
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
- Other string-producing methods: `.lower()`, `.upper()`, `.trim()` keep N; `.substr(start, len)`
  (0-based `start`) with a literal `len` gives `String<min(len, N)>`, and otherwise `String<N>`;
  `.repeat(k)` with literal `k` gives `String<N*k>` (at most SQLite's 1,000,000,000), and otherwise
  an unbounded `String`. Negative literal arguments are E0313; negative computed ones count as 0.
- **fn params** typed `String<N>` are checked at runtime:
  1. The max length is recorded in the JSON manifest so generated bindings validate it.
  2. yqlc emits a guard in the SQL. PG uses a `CASE` that raises an error via a cast, T-SQL uses `IF LEN(@p1) > N THROW …`, and MySQL uses `SIGNAL`. SQLite uses the guard of §22: the statement fails with `yqlc: parameter n is not a valid String<N>`.
  Every parameter is guarded on SQLite, not only `String<N>` (§22). Inserting an unbounded `String` into a bounded column still requires `.truncate(n)`.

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
  (see §7 for the resulting `String<N>` lengths), `.replace(from, to)` (every `from` becomes `to`;
  an empty `from` changes nothing; the result keeps the `String<N>` bound only when both are
  literals and `to` is no longer than `from`, otherwise it is `String`), `.find(s)` (→ `i64?`: the
  position of the first `s` counting from 0, NULL when there is none).
- Membership and ranges: `.in([1, 2, 3])`, `.in(subquery)`, `.between(a, b)`.
- Nulls: `.is_null()`, `.is_some()`.
- Ordering: `.asc()`, `.desc()` (only inside `order_by`).
- Subqueries: `q.exists()`, `.in(q)`, and a query used as a value (a scalar subquery: one column,
  at most one row, §19, §26). Correlated subqueries reference outer rows via lambdas.
- `.like(pattern)` takes a literal pattern or any computed `String` (§26); a parameter in the
  pattern raises `like_param`.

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
Music.Track.all_rows().select(.Name, raw<f64>("sqrt({})", f64(.Milliseconds)) as r)!;
raw<bool>("{} GLOB '[XY]*'", .Name)               -- slots: values are YQL expressions
raw<bool>("Name = '" ++ name ++ "'")              -- ERROR (E0357): raw needs a string literal
```
- The first argument **must be a string literal** (E0357). Concatenation, params, aliases and `let`
  bindings are compile errors.
- The text must be **one deterministic SQL expression**: no `;`, no comments, no parameter markers
  (`?`, `:`, `@`, `$`, `#`), no NUL, balanced parentheses and quotes, and no aggregate, window
  function, `select`, `values` or `in <table>`. Function calls must be known deterministic scalar
  SQLite functions (an allowlist, §26); `random()`, unknown and quoted function names are refused
  (E0357, with the reason). Text inside quotes (`'…'`, `"…"`, `` `…` ``, `[…]`) is copied as it is.
- Values enter only through `{}` slots. Each slot takes a typed YQL expression, compiled like any
  other (a column becomes a quoted identifier, a param a bound placeholder) and emitted in
  parentheses. A slot is never interpolated as text. Outside quotes, `{{` and `}}` are literal braces
  and a lone brace is E0357.
- The number of slots must equal the number of values (E0308).
- The result is typed by the annotation and **checked at run time** (§22): a value that is not a
  `T` (NULL, for a non-null `T`) fails the statement. `raw` always triggers the `raw_sql` lint
  (warn, so an error by default; `#allow(raw_sql, "reason")`).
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
| `.limit(n)`, `.offset(n)` | `LIMIT/OFFSET`, or `TOP` / `OFFSET … FETCH` in T-SQL; `n` is any non-null `i64` that does not depend on the row |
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
- A query can be joined too: `.join(q, (a, b) => …)`. It becomes a CTE named after its first table
  (so `.Track.n` names its columns when `q` starts at `M.Track`), and it needs the condition
  (E0503: foreign keys belong to tables). It cannot depend on enclosing rows (E0356). See §26.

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
- Column attributes: `@pk`, `@auto`, `@unique`, `@ref(DB.Table.Col)`, `@on_delete(cascade|restrict|set_null|set_default|no_action)`,
  `@on_update(...)`. Defaults use `= expr` (a constant, or `now()` / `today()`). Details in §20.
- Table-level attributes: `@index(cols…)`, `@unique(cols…)`, `@pk(cols…)` (composite), `@strict` (§31).
- `@check(cond)` on a column or after the columns adds a CHECK constraint (§29).

### Alter / drop
```
Music.Track.add_column(rating: i32? = null)!;
Music.Track.rename_column(.Name, "Title")!;
Music.Track.drop_column(.Bytes)!;
Music.Track.add_index(.Name, .AlbumId)!;
Music.Playlist2.all_rows().truncate()!;
Music.Playlist2.all_rows().drop()!;
Music.long_tracks.drop()!;          -- a view: DROP VIEW, no .all_rows() (a view holds no rows)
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
   of the same `where` against the DB (on a connection opened read-only), and reports it as a non-failing
   `info` diagnostic, e.g. `info[impact]: this delete affects 3 rows of Track` (label: `3 of 3503 rows (0.1%)`).
   It becomes a warning or error only when it crosses a `#warn` / `#deny` threshold.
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
yqlc fix file.yql [--dry-run]       # apply machine-applicable suggestions
yqlc connect sqlite app.db -o app.yql  # starter file: directive, example query, schema comment
yqlc lsp                            # language server over stdio (editors/ has the clients)
yqlc explain E0304                  # long-form explanation of an error code
yqlc explain cross_join             # what a lint fires on, and its default level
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
3. **`raw<T>`** accepts only a string literal holding one expression, with values passed through `{}` slots (§8).
4. **LIKE params are escaped.** The argument of `.contains(q)`, `.starts_with(q)` or `.ends_with(q)`
   can never act as a wildcard. On SQLite these compile to `instr` / `substr` comparisons, so the
   argument is never a pattern at all (§16); dialects that use `LIKE` escape `%`, `_` and `\` in a
   param or column argument and emit an `ESCAPE '\'` clause. `.like(param)` lets the caller control the wildcards and
   triggers the `like_param` lint (warn); the pattern is still a bound value (§26).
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
| `non_sargable` | warn | a comparison in `where` (through `&&` / `\|\|`) whose side is a computation on one column that an index starts with (`.TrackId + 1 == x`, `.Name.lower() == x`); a computation of several columns is not reported, since it cannot be rewritten |
| `leading_wildcard` | warn | `.contains()`, `.ends_with()` or a `.like` pattern starting with `%` / `_` on a column that an index starts with (on a column without an index nothing is lost; a full read of a large table is `unindexed_filter`) |
| `unindexed_filter` | warn | a filtered SELECT, update or delete on a **large** table where no part of the filter can use an index |
| `unindexed_join` | warn | a join on a **large** table whose key has no index on either side (`let`s and views are not judged: SQLite builds a temporary index) |
| `large_offset` | warn | `.offset(n)` with literal n > 1000; suggests keyset pagination |
| `select_without_limit` | warn | an `.all_rows()` SELECT of a **large** table without `.limit` / `.first()` that neither groups nor aggregates |

**Correctness traps**
| Lint | Default | Fires on |
|---|---|---|
| `float_equality` | warn | `==` / `!=`, `.in([...])` with a list, or `match` on `f64` (`.in(query)` compares stored values and is not linted) |
| `float_money` | warn | an `f64` column defined (`create table`, `.add_column`), an `f64(...)` of a column, or an `f64(...)` output named like `price`, `amount`, `total`, `cost`, `balance`; suggests `Decimal` |
| `distinct_after_join` | warn | `.distinct()` on a joined query, which often hides a wrong join |
| `order_by_in_subquery` | warn | `order_by` without `limit` / `.first()` in a `let`, a query used as a value, an `.in(...)` or `.exists()` subquery, or a query that is joined, where the ordering is not kept |
| `count_nullable` | warn | `count(.x)` on a `T?` column, which silently skips NULLs; use `count()` or `.x.is_some()` |
| `tautology` / `contradiction` | warn | a part of a condition (`where`, a grouped `where`, a join condition) that is the same for every row; a whole `where` that is always true is the error E0321 instead; `.TrackId == .TrackId`, `.x > 5 && .x < 3` (contradictions: `&& false`, `x && !x`, `x != x`, comparisons of integer literals, `.between(hi, lo)`, and integer ranges that conjuncts make empty; text and floats are never judged; it assumes stored values have their declared type, which a non-STRICT SQLite table does not enforce, so integer-range reasoning only ever raises this lint, never the always-true error E0321) |
| `like_param` | warn | a parameter in a `.like(...)` pattern, where the caller controls the wildcards |
| `useless_default` | warn | `x ?? d` where `x` is not nullable |
| `self_assignment` | warn | an update that sets a column to itself (`{ Name: .Name }`); the fix removes the field (maybe incorrect: an `update of (col)` trigger still sees it set) |
| `redundant_query` | warn | a condition that is already part of the same filter (joined with `&&`, or another `.where` of the query; a grouped `where` too), or a statement of the script that repeats an earlier one on the same database with nothing written to its tables or the schema in between: a query (it reads the same rows), a delete (its rows are gone), an update that sets only constants. Not judged: inserts, exported fns, statements that read the clock or call `random`. Also a `.select(...)` / `.all_cols()` before `.exists()`, which reads no column (not with grouping, set operations, aggregates or `.distinct()`; machine-applicable fix: remove it) |
| `useless_null_check` | warn | `.is_null()` / `.is_some()` on a value that is never NULL |
| `useless_outer_join` | warn | a `left_join` / `right_join` whose condition is exactly a foreign key on NOT NULL columns, so every row has a match (while the foreign key holds; SQLite checks foreign keys only with `PRAGMA foreign_keys = ON`, so the optimizer never turns it into an inner join); or a later `.where(...)` conjunct that requires the optional side to be non-NULL (`.x.is_some()`, `(x ?? d) op r` where `d op r` is false), which drops every row the outer join added |
| `unused_join` | warn | a joined table that nothing reads outside its own join condition (not judged on queries that group or aggregate, where a join may be there to count matches) |
| `unused_let_column` | warn | output columns of a `let` that no statement reads (any use of the name counts; not judged for distinct, combined or recursive `let`s, whose columns decide their rows; one column is always left); `-O2` drops them from the SQL |
| `inexact_decimal` | warn | `Decimal` arithmetic involving a column on SQLite, which computes it in floating point |
| `ascii_case_mapping` | warn | `.lower()` / `.upper()` on SQLite (only ASCII letters change), unless applied to an ASCII-only literal |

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
| `unused_alias` / `unused_let` / `unused_param` / `unused_type` / `unused_db` / `unused_fn` | warn | unused bindings, databases and fns |
| `shadowed_binding` | warn | an alias/let/param that shadows another name in scope |
| `shadowed_builtin` | **deny** | an fn named like a built-in function (`days`, `round`, `count` …), which takes over every call by that name |
| `unenforced_types` | pedantic | a read of a column whose type nothing in the database enforces, which is checked at run time (§22); `#allow(unenforced_types, "<why>")` turns those checks off for trusted data |
| `magic_number` | pedantic | numeric literals other than 0/1 in `where` (not in an `alias`, which is the fix); suggests an `alias` |
| `missing_doc` | pedantic | an exported fn without a `---` doc comment |
| `long_chain` | pedantic | a method chain longer than 8 calls; suggests splitting with `let`/`alias` |
| `mixed_logic` | pedantic | `&&` and `\|\|` mixed without parentheses |
| `unused_parens` | warn | parentheses that group nothing: around a whole argument, value, condition, branch, lambda body or `match` scrutinee, around a single value (a name, column, literal, call or chain) anywhere, or doubled. Parentheses around an operand or a method's receiver that is not a single value group, and so do those before `as` (`(x ?? "") as name`). Machine-applicable fix: remove them |
| `implicit_order` | pedantic | `.limit`/`.first` without `.order_by` (the result is nondeterministic), unless the query has at most one row anyway (a unique key fixed by the filter, or an aggregate) |

**Large tables.** `unindexed_filter`, `unindexed_join` and `select_without_limit` judge the size of
the table: a table is large when it has more than **10,000** rows. Sizes are read like impact counts
(§11: on SQLite by default, on servers only with `--impact` / `#impact on;`; never with
`#impact off;`), with `SELECT count(*)`. A table that the file creates or changes is not judged.
The diagnostic notes the size. These lints apply to exported fns too: the table's size is a property
of the database, not of one run.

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
  `long_chain`, `mixed_logic`, `implicit_order`, `unenforced_types`.
- Opt-in **strict** levels (`#strict;` / `--strict`): every pedantic lint is on (warn), and these
  lints are **deny**, so they are errors that `--allow-warnings` does not relax: `non_sargable`,
  `leading_wildcard`, `unindexed_filter`, `unindexed_join`, `large_offset`, `select_without_limit`,
  `implicit_order`, `float_equality`, `float_money`, `distinct_after_join`, `order_by_in_subquery`,
  `count_nullable`, `tautology`, `contradiction`, `like_param`, `useless_outer_join`, `unused_join`,
  `inexact_decimal`, `ascii_case_mapping`, `update_pk`, `drop_in_script`,
  `delete_without_returning_in_tx`, `raw_sql`, `self_assignment`, `redundant_query` (besides the
  default-deny `plaintext_secret`, `cross_join`, `shadowed_builtin`). The other lints keep their
  default level (style and unused names stay warnings). Lint attributes still decide over the strict
  level, so an exception is an `#allow(lint, "reason")`, with its reason in the manifest. The manifest
  records `"strict": true`. `yqlc explain LINT` shows both levels. `yqlc fix --strict` checks with
  the strict levels.
- Silencing is explicit and auditable: `#allow(lint, "reason")` only, with reasons copied into the manifest.
- The always-on rules (strict typing, null rules, safety markers, injection guarantees) are
  **errors, not lints**, and cannot be allowed.

### 14.4 Error code ranges
| Range | Area | Examples |
|---|---|---|
| E00xx | lexer / literals | E0001 invalid character, E0002 unterminated string, E0003 bad literal suffix, E0004 unknown escape, E0005 unterminated block comment, E0006 invalid literal contents (date, time, uuid, like pattern) |
| E01xx | parser / syntax | E0101 syntax error (expected …), E0102 `!` in the wrong place, E0104 chained comparison, E0105 statement has no effect (missing `!`), E0106 `as` outside `select`, E0110 not supported yet |
| E02xx | name resolution | E0201 unknown table, E0202 unknown column, E0203 unknown name or used before definition, E0204 cross-DB query, E0205 duplicate definition, E0206 unknown method/field, E0207 unknown dialect, E0208 unknown or malformed type, E0209 unreadable or cyclic `use`, E0210 a statement in an imported file |
| E03xx | types & safety markers | E0301 mismatched types, E0302 nullable misuse, E0303 string too long, E0304 missing `.all_rows()`, E0305 missing `.all_cols()`, E0306 redundant marker, E0307 non-grouped column after `group_by`, E0308 wrong argument count, E0309 `.all_rows()` not on the table, E0310 clause order, E0311 clause applied twice, E0312 wrong kind of value (e.g. firing a non-query), E0313 literal out of range / invalid constant, E0314 column outside a query, E0315 output column naming, E0316 operation not defined for type, E0317 division by literal zero, E0318 empty `.in([])`, E0319 redundant conversion, E0320 filter/ordering key does not depend on the row, E0321 condition is always true, E0322 aliases nested too deeply, E0323 ambiguous column, E0324 output column shadows a table column, E0325 aggregate not allowed here, E0326 calling an exported fn, E0327 wrong return type, E0328 query parameter on an exported fn, E0329 lambda parameter count, E0330 expansion too large, E0331 DISTINCT with an unselected ordering key, E0332 write shape, E0333 missing required column, E0334 records set different columns, E0335 conflict target not unique, E0336 writing a view, E0337 writing a generated column, E0338 malformed threshold, E0339 unreachable match arm, E0340 non-exhaustive match, E0341 `let` named like a table, E0342 malformed `let rec`, E0343 nested set operation, E0344 subquery with several columns, E0345 aggregate of only outer columns, E0346 name already taken, E0347 invalid column/table definition, E0348 cannot drop (dependencies), E0349 schema change in the wrong place, E0350 a `let` or view used after a schema change it depends on, E0351 window function outside `select`/`order_by`, E0352 missing or misplaced `.over(...)`, E0353 invalid window specification, E0354 interval misuse, E0355 a query used as a value may return several rows, E0356 a `let`, `Query<X>` argument or joined query that depends on an enclosing row, E0357 invalid `raw<T>` SQL (not a literal, or not one expression), E0358 invalid trigger, E0359 a text that is not (or may not be) a value of an enum, E0360 constant values that a CHECK constraint rejects, E0361 two inserted rows with the same key |
| E04xx | injection rules | reserved (E0401 `raw` needs a literal, E0402 slot count mismatch, E0403 dynamic identifier); the implementation reports `raw` errors as E0357 and E0308 |
| E05xx | DB / introspection | E0501 cannot connect, E0502 unmappable column type, E0503 ambiguous FK join, E0504 SQLite rejects a schema change |
| E06xx | dialect support | E0601 `.returning` unsupported on MySQL, E0602 array param needs a fixed size, E0603 `DateTimeTz` on a dialect without it |
| E09xx | internal | E0999 a statement produced neither SQL nor an error (a compiler bug) |
| E07xx | attributes / lints | E0701 `#allow` without a reason, E0702 unknown lint name, E0703 item attribute with nothing after it, or a file-wide attribute inside a trigger body or `tx` block |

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
- `--explain-opt` prints each rewrite as an `info[opt]` diagnostic on the rewritten span, saying
  what was done. Folding that the checker does at every level (integer and Decimal constants) is
  not an optimizer rewrite and is not listed.

### Passes
**Expression simplification** (`-O1`)
- Constant folding: `1000 * 60` → `60000`, `"a" ++ "b"` → `"ab"`.
- Boolean simplification: `!(a > b)` → `a <= b` (only for non-nullable operands), `x && true` → `x`,
  `x || false` → `x`, double negation.
- Chained `.where(a).where(b)` → `WHERE a AND b`. Duplicate predicates are removed.
- `.between` / `.in([single])` normalization (`.in([5])` → `= 5`).
- `??` on a non-nullable operand is removed (this is also the `useless_default` warning at check time).

**CTE / subquery** (`-O1`)
- Inlining: a `let` read by exactly one source in the statement, which is the main source of the
  statement's query (or of an insert's rows), is merged into that query when the `let` only filters
  and projects (no grouping, `.distinct()`, ordering, limits, aggregates, window functions or set
  operations). Its sources, joins and filters move into the query, and its columns are replaced by
  their expressions. A table alias of the `let` that the query (or one of its subqueries) also
  declares is renamed first (`"Album" AS "Album_2"`). Not done when the query has right/full joins,
  a set operation or a correlated subquery reading the `let`. `let rec` is never inlined. Integer
  literals are never written as bare sort or group keys (SQLite would read them as column
  positions): `CAST(2 AS INTEGER)`.
  Unused `let`s are never emitted in the first place.
- Pushdown: in a grouped `let` read once as the main source, the conjuncts of the outer filter that
  only test group keys (no aggregates, windows or subqueries) move into the `let`'s `WHERE`. Not
  done when the `let` has window functions, limits or a set operation, nor for text keys of a table
  that declares a `COLLATE` (a NOCASE group holds values a BINARY test tells apart).
- `.in(subquery)` → `EXISTS (… AND x = col)` when the subquery is correlated, its column is non-null,
  it has no grouping, limit or set operation, and `x` uses no alias the subquery declares: EXISTS stops at the first match and can use an
  index. An uncorrelated `.in` stays: SQLite computes its list once. Both sides are non-null, so
  `!x.in(q)` keeps its meaning. `x = col` keeps the collation `IN` would use.

**Join / projection** (`-O2`, implemented for SQLite)
- Projection pruning: output columns of a `let` that nothing in the statement reads (any column
  reference by that name counts) are dropped. Not for `let`s with `.distinct()`, set operations or
  `let rec`. Writes are left alone.
- Join elimination: a `left_join` none of whose columns are used anywhere (projection, filters,
  grouping, ordering, other joins, subqueries) is removed when its condition fixes every column of a
  unique key of the joined table with `=` conjuncts. Collations: for values stored as text (strings,
  dates, `Uuid`, `Json`), the key column must be the left operand, or the other side must not carry a
  collation (a column, also through `CAST` or a unary operator), because SQLite compares with the
  left column's collation and keys are BINARY. Text keys of a table whose SQL declares any `COLLATE`
  are not used at all (the compiler does not track column collations).
- No `-O2` rewrite touches a select with `.limit` / `.offset` but no `.order_by`: which rows it
  keeps depends on the plan, and the rows must be the same at every level.
- An inner join is never removed on SQLite: foreign keys are enforced only on connections with
  `PRAGMA foreign_keys = ON`, so an FK does not guarantee a match.
- `.distinct()` is removed when the projection includes, as bare columns, a NOT NULL unique key
  (or primary key) of every source, and the query has no grouping, aggregates or set operation.
- Joins are not reordered: SQLite's planner orders inner joins itself, and outer joins cannot be
  reordered without changing results.

**Dialect-aware** (`-O2`, for the other dialects)
- Array `.in(param)` → `= ANY($1)` (PG).
- `.first()` → `LIMIT 1` / `TOP 1` / `FETCH FIRST 1 ROWS ONLY`, whichever is native.
- `EXISTS` vs `IN` chosen per dialect when they are equivalent.
- `COALESCE` with constant arguments is folded.

## 16. Semantics decided during implementation (milestone 1)

These rules were not spelled out above and were fixed while implementing the SQLite slice.

- **Paths**: `sqlite("path")` is resolved relative to the directory of the `.yql` file. The file
  is opened read-only and is never created.
- **Clause order** (E0310): joins come first, but a `.where` may come before an inner, left or cross
  join (it filters the rows so far; those joins keep or drop each such row as a whole, so this is the
  same as filtering after the join). A `.where` before a `right_join` / `full_join` is E0310: those add
  rows the filter has not seen. `.where` must come before projection, ordering and row limits.
  `.order_by` and `.distinct` must come before `.limit` / `.offset` / `.first`. After `.first()`, only
  `.select(...)` / `.all_cols()` may follow. Each clause may be applied once (E0311). Use one
  `.order_by(a, b)` with several keys. Several `.where(...)` calls are ANDed.
- **`.all_cols()`** emits an explicit column list (in schema order), never `SELECT *`, so the
  result always matches the types checked at compile time.
- **Output columns**: a bare column keeps its name. Any computed column needs `as name` (E0315).
  Duplicate output names are an error.
- **NULL ordering**: NULLs sort **last** in both directions on every dialect (`NULLS LAST` is
  emitted for nullable keys).
- **Division**: `/` on integers truncates toward zero, and `//` floors (they differ for negative
  operands). Division or `%` gives a **nullable** result, because SQL returns NULL on division by
  zero, unless the divisor is known to be nonzero: a nonzero constant, an integer whose range
  excludes 0 (a CHECK constraint such as `x > 0`, §29), `count()` of a group (a group has at least
  one row), or a numeric conversion of one of these (`f64(count())`). Division by a literal zero is
  an error (E0317). On SQLite, Decimal
  division is done in floating point.
- **Constant overflow**: integer constant expressions that overflow their type are errors (E0313).
- **Nullable receivers**: string methods, `.in`, `.between`, arithmetic, comparisons and `++`
  require non-null operands. Only `.is_null()` / `.is_some()`, `.is(y)` / `.is_not(y)` and `??`
  accept `T?`. `x.is(y)` is SQL `x IS y` (equality where NULL equals NULL) and `x.is_not(y)` is
  `x IS NOT y`; both are `bool`, never NULL, need operands of the same kind, and `x.is(null)` is
  E0302 (use `.is_null()`). Between values that are never NULL they raise `useless_null_check`.
- **`x.map(v => f(v))`** on a nullable `x`: NULL when `x` is NULL, else `f(x)`, as
  `CASE WHEN x IS NOT NULL THEN f(x) END` (`T?` of `f`'s type). Inside, `v` is `x` as a `T`. On a value
  that is never NULL it raises `useless_null_check`; a `v` the body does not use raises `unused_param`.
- **Narrowing**: a bare column or parameter tested for NULL is `T` (not `T?`) where the test
  guarantees it is not NULL: on the right of `x.is_some() && …` and of `x.is_null() || …`, in the
  branch of `if x.is_some()` (and in the `else` of `if x.is_null()`, and in later branches after
  such a test), and in every clause after `.where(x.is_some())` (also in the query's output types),
  except in the `.returning(...)` of an update (it reads the row after the write). Inside the
  arguments of a window function only the facts of `.where` hold (it reads other rows).
  `!` flips a test, and `&&` / `||` combine them. This is sound under three-valued logic: a fact
  derived from `c` being true holds whenever `c` is not false, and one derived from `c` being false
  holds whenever `c` is not true; `AND` evaluates its right side only for a left side that is not
  false, `OR` for one that is not true, and a CASE branch runs only when its condition is true.
- **String matching is case-sensitive on every dialect**. On SQLite, `.contains`, `.starts_with` and `.ends_with`
  compile to `instr`/`substr` (the argument is never a pattern), except `.starts_with("literal")`,
  which compiles to `GLOB 'literal*'` with GLOB's own wildcards bracketed, so SQLite can search an
  index for the prefix. `.like(pattern)` compiles to a case-sensitive `GLOB`. `.like` patterns use `%`, `_` and `\` as the escape for `%`, `_` and `\`. On SQLite,
  `.lower()` / `.upper()` only change ASCII letters.
- **Casts**: numeric ↔ numeric is allowed, and anything except `Bytes` and `bool` can become
  `String` (`Json` too, later). `bool(int)` is `x <> 0` and `i64(bool)` is 0 or 1; `Bytes(text)`
  is its UTF-8 bytes; `Uuid(text)` (lowercased) and `Json(text)` are nullable, NULL when the text is
  not a UUID (`8-4-4-4-12` hex digits) or valid JSON (`json_valid`). `i64(text)`, `f64(text)` and
  `Decimal(text)` are nullable too: NULL unless the text is written like a number (JSON number syntax,
  with optional surrounding spaces, tabs and line breaks; no `+`, leading zeros, hex, `Infinity`,
  `1.` or trailing text), a finite number (`1e400` is not) and, for `i64`, an integer that fits (`CAST` alone would turn any text into a
  number, or clamp a large one). A text literal is converted at compile time (E0313 when it is not a
  number). `i32(text)` is E0316: parse with `i64` and narrow with `i32`.
- **`.in([])`** is an error (E0318).
- **Unmappable column types** are only an error when such a column is used (directly or through `.all_cols()`).
- **Datetime literals** are normalized to `YYYY-MM-DD HH:MM:SS[.fff]` (the SQLite text format): a fraction is written with exactly three digits, omitted when it is zero, and more precision than milliseconds is E0006 (milestone 6).
- **Statements without `!`** are errors (E0105) with a fix that adds the `!`.
- **Row-independent filters and keys**: `.where(...)` and `.order_by(...)` arguments must reference a
  column (E0320); in SQL, `ORDER BY 1` would mean "the first column". A `.where` that is provably always
  true (`true`, `x == x`, `.ends_with("")`, `a || !a`, an integer comparison that the operands' ranges
  decide, e.g. `.id >= -9223372036854775808` or `s.len() >= 0`, …) is an error (E0321), because it would bypass
  `.all_rows()`. A provably never-true condition raises the `contradiction` lint.
- **Limits**: expressions may be at most 256 levels deep (nesting plus operator/method chain
  length), and aliases may nest 32 deep.
- **Constants**: integer constant expressions are checked for overflow as a whole (E0313), and
  division by a constant zero is an error even when it is computed (`x / (1 - 1)`).
- **`%`** follows SQL: the result has the sign of the dividend (`-7 % 2 == -1`), while `//` floors.
- **`.trim()`** strips ASCII whitespace (space, tab, newlines, vertical tab, form feed).
- **Lints inside aliases** follow the attributes written on the alias, not on the statement that uses it.
- **`-o`** refuses to overwrite the input file or any database file read at compile time, and
  refuses database names that collide on case-insensitive file systems. Text from file names is
  sanitized before it goes into SQL comments.
- **Known SQLite limitations** (not fixable in plain SQLite; may need a design decision):
  - `Decimal` arithmetic on columns is floating point. yqlc computes **constant** Decimal `+ - * /` exactly
    at compile time, at every optimizer level (`0.1d + 0.2d` becomes the literal `0.3`, `1d / 4d` becomes
    `0.25`). A constant quotient that never ends (`1d / 3d`) raises `inexact_decimal`. Arithmetic that
    involves a column raises the `inexact_decimal` lint (warn, so an error by default), with hints:
    store whole cents as `i64`, compare with a tolerance, or `#allow` it with a reason.
  - `.lower()` / `.upper()` only change ASCII letters. This raises `ascii_case_mapping` (warn) unless the
    receiver is an ASCII-only literal, so it is forbidden by default unless it is `#allow`ed with a reason.
  - Integer arithmetic on columns that overflows at runtime silently becomes floating point.
  - Text comparison of date/time columns depends on the stored format matching the canonical literal format.
- **Default output**: without `-o`, SQL goes to stdout. Each fired statement is preceded by `-- statement N`.
- **Extra lints**: `useless_null_check` (warn) for `.is_null()` / `.is_some()` on a non-null value, and
  `unused_db` (warn) for a declared database that is never used. "Unused" lints are suppressed when the file has
  syntax errors, because skipped statements could be the ones that use the binding.

## 17. Semantics decided during implementation (milestone 2)

**Joins**
- Joins must come directly after the table (and `.all_rows()`), before `.where`, `.group_by` and every
  other clause (E0310).
- `.join(T)` without a condition uses the single foreign key between `T` and any table already in the
  query. If there is none, or more than one (e.g. a self-join), the condition must be given (E0503).
- With several tables, `.Col` is ambiguous (E0323). Write `.Table.Col`, or use a lambda with one
  parameter per table in order: `(t, a) => …` (E0329 for a wrong count). A table joined twice can
  only be told apart with a lambda. In SQL the second occurrence is aliased `Table_2`.
- In a join condition, `==` between two bare columns accepts nullable columns (SQL never matches NULL
  keys), but only for comparisons at the top level of the condition or joined by `&&`. Under `!`, `||`,
  inside another comparison or a method call, and everywhere else, the strict null rules apply.
- Foreign keys are matched case-insensitively, as SQLite does (`REFERENCES person(ID)` refers to
  `Person.id`). Generated aliases for repeated tables never collide with another table, case-insensitively.
- `left_join` makes the joined table's columns nullable, `right_join` the existing ones, and `full_join` both.
- `cross_join` raises the `cross_join` lint (deny by default).
- `.all_cols()` over a join is an error when two tables share a column name (E0315).
- Tables from two databases cannot be combined (E0204). Joining a query (a subquery) needs an explicit
  condition and becomes a CTE (§26).

**Grouping and aggregates**
- `count()`, `count(x)`, `sum`, `avg`, `min`, `max`, and `count_distinct(x)`, `sum_distinct(x)`,
  `avg_distinct(x)` (`COUNT(DISTINCT x)` …, typed like their plain forms; not as window functions,
  E0353). `count` and `count_distinct` are `i64`. `avg` of integers or `f64` is `f64`, and `sum` of
  `i32` is `i64`.
- With `.group_by`, `sum/avg/min/max` are nullable only if their argument is. Without it (an aggregate
  over the whole, possibly empty, table) they are always nullable.
- Order: table → joins → `.where` → `.group_by` → `.select` / `.where` (HAVING) → `.order_by` → limits.
  An aggregating `.select` cannot follow `.limit` / `.offset` / `.first` / `.distinct` (E0310), because SQL
  aggregates first.
- An aggregate output column used inside another aggregate (e.g. `max(.total)` in HAVING) is a nested
  aggregate (E0325).
- With `.distinct()`, every ordering key must be selected (E0331). Output column names must be unique
  case-insensitively.
- After `.group_by`, every selected column, ordering key and group filter must be a grouping key
  (structurally the same expression) or inside an aggregate (E0307). A column of a table counts as a
  grouping key when every column of one of the table's unique keys without NULLs (such as its primary
  key) is a grouping key, and those columns compare under BINARY (as GROUP BY compares them under the
  column's collation): each group then holds one row of that table (on the optional side of an
  outer join, possibly the all-NULL row). A select with aggregates and no `.group_by` is a one-row
  query with the same rule.
- Aggregates are only allowed in `.select`, in a `.where` after `.group_by` (HAVING), and in `.order_by`
  after `.group_by`. They cannot be nested (E0325).
- A `.where` after `.group_by` may refer to selected columns by name (they are inlined into HAVING).
  A name that is both an output column and a different table column is an error (E0324).
- `count(x)` on a nullable `x` raises `count_nullable`, except for a column that is NOT NULL in its
  table and nullable only because it is on the optional side of an outer join (counting it counts
  the matches). `count_distinct` never raises it.

**Functions**
- `fn` with `!` (exported): checked once at its definition. Parameters must be values (E0328), and they
  become `?N`. The SQL output gets `-- name: f :one|:many` and `-- params:` headers. `-o` also writes
  `<Db>.json` next to each `<Db>.sql` with every exported query (name, doc, kind, SQL, parameters and
  result columns with type, nullability and `max_len`) and every `#allow` reason.
- `fn` without `!` (template): inlined and checked at every call, like an alias with arguments.
  Arguments are strictly typed. A shorter `String<N>` fits a longer one, and `T` fits `T?`. Inside the body a
  parameter has its **declared** type, whatever the argument, so `x: i64?` must be handled as nullable.
  `null` may be passed for a `T?` parameter.
  `Query<Track>` / `Query<Music.Track>` parameters accept a query over exactly that table.
- Bodies are `= expr;` or `{ alias a = …; … expr }`. Local aliases can only use earlier local aliases.
  Bodies are hygienic: they see their parameters and the caller's row, but not the caller's locals
  or lambda parameters.
- Exported fns cannot be called (E0326). fns see only items defined above them, so recursion is
  impossible.
- `-> T` annotations are checked (E0327). For an exported fn, `-> Track?` means `.first()` returning
  exactly the columns of `Track`, and `-> Track` means many such rows. For one value column, `?` means
  "the value may be missing": `-> String<220>?` is right for `.first()` and/or a nullable column, and
  `-> String<200>` is right for many rows of a non-null column.
- `.limit(n)` / `.offset(n)` accept `i64` parameters. They are emitted as `max(?N, 0)` because a negative
  LIMIT means "no limit" in SQLite. Since milestone 7 any non-null `i64` that does not depend on the row
  is accepted (§26).
- Inlining is bounded: each statement may copy at most 100,000 expression nodes through aliases and fns
  (E0330), so definitions that double in size per nesting level cannot exhaust memory. After an
  expansion limit is hit, nothing else in that statement is expanded and "unused" lints are skipped.
- Integer constants are folded by the checker at every optimizer level (overflow is E0313), so constant
  expressions are always literals in the output.
- Suggested fixes whose edit lies outside the current statement (in a shared alias or fn body) are never
  machine-applicable.
- A statement that produces neither SQL nor an error triggers E0999, an internal compiler error, rather
  than being dropped silently.
- Lints: `unused_fn`, `unused_param`, `shadowed_binding`, `missing_doc` (pedantic), and
  a `String<N>` length guard (the `unguarded_length` lint of this milestone was replaced by the runtime guards of §22).

## 18. Semantics decided during implementation (milestone 3)

**Writes**
- `.insert(...)` is called directly on a table (not after other methods, not through an alias that
  applies methods) and takes a record `{ Col: value, … }`, a list of records (all setting the same
  columns, E0334), or a query whose output columns are matched to the table's columns **by name**.
- Values are checked per column. The column must exist (E0202) and be writable: not a generated column
  (E0337), and not in a view (E0336). The value must have the exact type (E0301), and NULL (or a `T?`)
  is only allowed for nullable columns (E0302). Strings must fit: a `String<N>` longer than the column,
  or an unbounded `String`, needs `.truncate(n)` (E0303).
- Inserts must set every NOT NULL column that has no default and is not an `INTEGER PRIMARY KEY` (a rowid
  alias, which SQLite fills in) (E0333).
- `.update({...})` and `.delete()` work on one table's rows chosen by `.where` / `.all_rows()`. They cannot be
  combined with joins, grouping, projection, ordering or limits (E0332), and need `.where` or `.all_rows()`
  (E0304). Update values may use the row (`.UnitPrice * 2d`). `.update(r => { … })` names the row, so
  a subquery in a value can refer to it (`r.Id`), a correlated subquery as anywhere else. A value may
  not read the table being updated, directly or through a `let` (E0356): SQLite updates one row at a
  time, and a subquery for a later row would see the rows already changed.
- After a write only `.returning(...)` may follow (and for inserts `.on_conflict(...)` then `.update({...})` /
  `.ignore()`). `.returning` is like `.select` without aggregates, and is emitted unqualified.
- `.on_conflict(cols)` must name exactly a primary key or a non-partial unique index/constraint (E0335).
  The upsert `.update` sees the existing row through `.Col`, or through the parameter of
  `.update(old => { … })`; `.update((old, new) => { … })` also names the row that was to be inserted
  (SQLite's `excluded`). With two rows a bare `.Col` is ambiguous (E0323). `INSERT … SELECT … ON CONFLICT` gets a
  `WHERE 1` when the select has no filter (SQLite's parser needs it).
- Lints: `update_pk` (warn), `plaintext_secret` (deny; a string literal or parameter written to a column
  whose name contains password/passwd/pwd/secret/token/api_key/apikey), and `delete_without_returning_in_tx` (warn).

**Transactions**
- `DB.tx { s1!; s2!; }`: every statement must be fired and run on `DB` (E0204). Nesting and non-statement
  items are errors, and an empty transaction is E0105. Emitted as `BEGIN;` … `COMMIT;`.

**Impact and thresholds**
- Counts run for update, delete and `insert(query)` on SQLite by default (`#impact off;` disables them),
  never for statements that use parameters. A failed count is an `info` with the reason.
- `#warn rows > N;` / `#deny rows > N;` (whole numbers) and `#warn ratio > R;` / `#deny ratio > R;`
  (0..=1, the share of the table's current rows; not applied to inserts) are file-wide (E0338 if malformed).
- `#allow(impact, "reason")` on an item (or file-wide with `;`) exempts it from thresholds; its count is
  still reported as `info`. `#impact` may appear once (E0338).
- A count that runs longer than 5 seconds is stopped and reported as an `info`. Counts see the database as it
  is at compile time, not after earlier statements of the same file.
- Compiling never writes to a database or its directory: schema reads and counts use read-only
  connections, opened `immutable` when no `-wal` file is pending (so WAL databases get no `-shm`/`-wal` files).
- `plaintext_secret` follows literals and parameters through `.truncate`, string functions, casts, `++` and
  `??`, and also checks `insert(query)` columns.
- `INTEGER PRIMARY KEY DESC` (column-constraint form) is not a rowid alias in SQLite; it is introspected
  as an ordinary (nullable unless NOT NULL) column. `NOT NULL DEFAULT NULL` counts as no default.
- Known limitation: the always-true detection behind E0321 recognizes simple tautologies (`x == x`,
  `a || !a`, constants, empty `.contains("")`, integer comparisons decided by the operands' ranges), not arithmetic identities such as `.id + 0 == .id`.

**Exports**
- Exported writes are `:exec` (insert) / `:execrows` (update, delete), or `:one` / `:many` with
  `.returning` (`:one` for an insert of a single record). That insert returns exactly one row, so
  its `-> T` annotation has no `?`, unless `.on_conflict(...).ignore()` may skip it (then `-> T?`).
  A select that aggregates without `group_by` returns exactly one row, so it is `:one` with `-> T`.

## 19. Semantics decided during implementation (milestone 4)

**`if` / `match`** (→ `CASE`)
- `if c { a } else if d { b } else { e }` needs the `else` (an `if` is a value). Conditions are non-null `bool`.
- `match x { lit => a, …, _ => z }`: `x` must be non-null and comparable. Patterns are literals of `x`'s
  type, or `_`. A duplicate pattern or an arm after `_` is unreachable (E0339). Without `_`, the
  arms must cover `true` and `false` of a `bool` (E0340), because an unmatched value would silently be NULL.
- All branches have one type (E0301). Strings take the longest length. A `null` branch takes the others'
  type and makes the result nullable (a branch list of only `null` is E0302). `match` on `f64` raises `float_equality`.

**Subqueries**
- A query used inside a row context (a query method's argument) is a subquery. Its lambda
  parameters, and those of the enclosing queries, are visible inside it (correlation). `.Col` always
  refers to the innermost query. Alias and fn bodies cannot see their caller's lambda parameters
  (hygiene). Repeated tables get distinct SQL aliases (`Track_2`) across nesting levels.
- `q.exists()` → `bool`. The query follows the usual row rules (`.where` / `.all_rows()`), but needs no
  projection (`EXISTS (SELECT 1 …)`). An `.exists()` that does not refer to the enclosing row is the same
  for every row (E0320 in a filter).
- `x.in(q)`: `q` must return exactly one column (E0344) of `x`'s type. NULLs in that column are
  ignored (`… IN (SELECT c FROM (q) WHERE c IS NOT NULL)`), so the result is a plain `bool`, and `!x.in(q)`
  means "none of the values". This avoids SQL's `NOT IN (… NULL …)` trap.
- Scalar subqueries (a query used as a single value) are supported since milestone 7: one column,
  provably at most one row (§26).
- Subqueries run on the database of the query around them (E0204). An aggregate inside a subquery
  must aggregate a column of that subquery, not only of an enclosing query (E0345): SQL would compute
  it in the enclosing query. Columns of a grouped query used inside its correlated subqueries must be
  grouping keys (E0307). `.exists()` needs no projection (`SELECT 1`), and keeps the full query when it
  has a projection, set operation or aggregate. Queries with DISTINCT/LIMIT/OFFSET/set operations are
  wrapped (`EXISTS (SELECT 1 FROM (…))`), because inside EXISTS SQLite ignores DISTINCT when OFFSET is present.
- A `Query<T>` fn argument used under enclosing rows is renamed (`Track_2`) where its SQL names would clash.
- Patterns are compared by value (`1.0d` and `1d` are the same; E0339). `_` after a complete `true`/`false`
  match is unreachable. After a set operation, `.order_by` takes output columns only (E0332).
- A `let rec` step must read the `let rec` directly in FROM/JOIN, not inside a subquery (E0342).

**Set operations**
- `.union`, `.union_all`, `.intersect`, `.except` combine two checked queries. The column count must match,
  and types must be the same by position (E0301). Names come from the left; the result is nullable where
  either side is, and string lengths widen.
- Ordering and limits belong after the combination. The parts may not use them (E0310). After a set
  operation, only `.order_by` (by output column name), `.limit`, `.offset`, `.first`, `.exists()` and further
  set operations may follow (E0332). The right side cannot itself be combined (E0343); chain left to right.

**`let`**
- `let name = query;` defines a CTE. It is checked once, and is usable later as a read-only table whose
  columns are the query's output, with names and types. The body follows the row rules (`.where` / `.all_rows()`).
  Without `.select`, it keeps all columns. Statements emit `WITH` for the `let`s they use (transitively,
  in definition order). The same holds for writes and impact counts.
- Uses of a `let` are queries like any table: `long.all_rows().select(…)`. Joins need an explicit
  condition (a `let` has no foreign keys). Writing to a `let` is E0336.
- A `let` may not have the name of a table of its database, case-insensitively (E0341: in SQL it would
  hide the table). `let` inside fn bodies came in milestone 7 (§26).
- `let rec name = base.union_all(step)` (or `.union`) defines a recursive CTE. The step refers to
  `name` exactly once, runs on the same database, returns columns that fit the base's, and does not
  group, aggregate or use `.distinct()` (E0342). Termination is the query's responsibility.
- Unused `let`s raise `unused_let`. A `let` that fails to check does not cause follow-on errors at its uses.

## 20. Semantics decided during implementation (milestone 5: schema changes)

- **Order.** Each fired schema change updates the compiler's schema model at its position: later
  statements (and templates and aliases expanded later) see the change, earlier ones do not. A
  dropped table's name is free again afterwards.
- **Exported fns run after the script**, so their bodies are checked after every item, against the
  schema the script leaves (names stay scoped as before: an exported fn sees the items above it).
  A fn may use a table the script creates below it, and must use a renamed column's new name.
  The output keeps source order.
- **Stale definitions (E0350).** A `let` or a view that reads a table whose column is later renamed
  or dropped, or that is later dropped, was checked against the old shape; using it after that
  change is E0350 (also through other `let`s and views). A view's tables are every table name that
  occurs as a word in its SQL (a safe superset). Adding a column or an index does not invalidate.
- **Errors about removed names** (E0201 / E0202 for a name a schema change renamed or dropped)
  point at that change.
- **Names** compare like SQLite compares them, ignoring ASCII case: a table or column whose name
  differs only in case from an existing one (or from a `let`) is E0346. Names starting with `sqlite_`
  are reserved (E0347). New names follow the tokenizer's identifier rules (Unicode letters, digits, `_`).
- **Introspection** normalizes foreign keys to the real table and column names (SQLite keeps
  `REFERENCES parent` as written, in any case and possibly without a column). A unique index counts
  as a key only with the default (`BINARY`) collation. A view that no longer compiles is left out of
  the model instead of failing the build.
- **`create table` on an existing table is E0346.** There is no `IF NOT EXISTS`: skipping a create
  could leave a table with an older shape in place, and the compiler knows the live schema anyway.
- **Types.** Each YQL type is declared so that introspection reads back the same type: `i64` →
  `INTEGER` (`BIGINT` for a one-column primary key without `@auto`, so it is not a rowid alias),
  `f64` → `REAL`, `Decimal` → `NUMERIC`, `bool` → `BOOLEAN`, `String<N>` → `VARCHAR(N)`, `String` → `TEXT`,
  `Date`/`Time`/`DateTime` → `DATE`/`TIME`/`DATETIME`, `Bytes` → `BLOB`, `Uuid` → `UUID`, `Json` → `JSON`.
  `i32` columns are E0347 on SQLite (fix: `i64`), because they would read back as `i64`.
- **CHECK constraints** enforce what SQLite does not: `CHECK (length(c) <= N)` for `String<N>` and,
  for every text column, `CHECK (instr(CAST(c AS BLOB), x'00') = 0)` (no NUL, which `length()` stops at;
  a length CHECK is only trusted on introspection together with this one),
  `CHECK (c IN (0, 1))` for `bool`, and the canonical text format for dates: `CHECK (c IS date(c))`,
  `CHECK (c IS datetime(c) OR c IS strftime('%Y-%m-%d %H:%M:%f', c))` and the same with `time` (§21). Columns are `NOT NULL` unless their type is `T?`.
- **Keys.** One primary key per table: `@pk` on one column, or `@pk(a, b)` after the columns; key
  columns cannot be nullable. `@auto` (only on an `i64 @pk`, not with a default) emits SQLite's
  `INTEGER PRIMARY KEY` rowid alias, without `AUTOINCREMENT`; ids of deleted rows may be reused.
  `@unique` on a primary key, a second index on the same columns (a key, a unique column, an
  `@index` or `.add_index`) are errors.
- **References.** `@ref(Db.Table.Col)` must name the same database (E0204), a table (not a view),
  and a primary key or one-column unique key of the same type; for strings, the referenced length
  must fit the column. A column may refer to its own table. `@on_delete` / `@on_update` take
  `cascade | restrict | set_null | set_default | no_action`, need `@ref`; `set_null` needs a
  nullable column and `set_default` a column default (without one SQLite would set NULL).
  SQLite enforces foreign keys only when a connection enables `PRAGMA foreign_keys`.
- **Defaults** are constants of the column's type after folding (integer, Decimal, string `++` and
  boolean constant expressions fold; `f64` arithmetic does not), `null` on nullable columns, or `now()` (`DateTime`, `CURRENT_TIMESTAMP`) and `today()` (`Date`, `CURRENT_DATE`),
  which are allowed only as defaults for now.
- **`.add_column(def)`** takes a column definition. SQLite's limits are compile errors (E0347): no
  `@pk`/`@unique`, a NOT NULL column needs a default, no `now()`/`today()` default, and a `@ref`
  column needs a NULL default.
- **`.rename_column(.Old, "New")`**: the new name is a string literal shaped like an identifier.
  The model renames the column in indexes, keys and every foreign key that points at it.
- **`.rename("New")`** renames a table (`ALTER TABLE … RENAME TO …`). The name is a string literal
  shaped like an identifier, not starting with `sqlite_` (E0347), and not a table or view of the
  database in any letter case (E0346). Foreign keys that point at the table follow it, as SQLite
  rewrites them; the old name is then unknown (E0201, with the rename as a note), and `let`s and views
  that read the table are stale (E0350).
- **`.drop_column(.Col)`** is E0348 for a key column, a unique, indexed or foreign-key column, a column
  other tables refer to, and a table's only column. **`.add_index(.A, …)`** and `@index(A, …)` create
  `Table_A_…_idx`, or `…_idx_2`, `_3` … when the name is taken (index and table names share one namespace).
  `.add_index(.A, name: "by_a")` gives the index a name instead: a string literal shaped like an
  identifier, not starting with `sqlite_` (E0347), and not taken (E0346). Other named arguments are E0308.
- **STRICT tables**: `.add_column(...)` on one declares the column with a STRICT type and its YQL
  type in a comment, as `@strict` does (§31). `String<0>` columns are E0347.
- **`.drop()` and `.truncate()`** need `.all_rows()` (E0304) and cannot be filtered (E0332).
  `.truncate()` emits `DELETE FROM`. A table other tables refer to cannot be dropped (E0348). It can
  be truncated when every referring foreign key is `ON DELETE CASCADE` / `SET NULL`, or the referring
  tables were truncated earlier in the file and nothing was inserted into them since; E0348 otherwise.
- **Shape.** A schema change applies to a bare table: no joins, projections, filters, ordering or
  limits before it (E0332), `.all_rows()` only before `.drop()`/`.truncate()` (E0306 otherwise), and
  nothing after it. `create table` must be fired directly (E0349 as a value). Schema changes are
  statements of the script or of `tx { }`; an exported fn cannot be one (E0349), and a `let`,
  subquery or insert source cannot be one (E0312).
- **`drop_in_script`** (warn): `.drop()`, `.truncate()` and `.drop_column(...)` outside `tx { }`.
- **Validation by SQLite.** After checking, the schema changes of each database are run in order on
  an in-memory database built from the live schema (`sqlite_schema`), without rows and with
  foreign keys on (shadow tables of virtual tables are left to their virtual table). A rejected
  change is E0504, and later changes are not tried. After each change every view is compiled, and every
  trigger by preparing (not running) a statement of its own event on its table. A view or trigger that
  is broken after the **last** change is E0504 at the change that broke it; one that a later change
  repairs (drop and recreate) is fine, and one broken before the file is not blamed on it. If the
  schema cannot be copied, an `info[ddl]` says so.
- **Impact.** `.drop()` and `.truncate()` are counted like deletes (and against thresholds). Counts
  are taken on the database as it is before the script. A write that reads or writes a table the
  script changed earlier (anything but `.add_index`) is therefore not counted: an `info[impact]`
  says so, and a **warning** when `#warn` / `#deny` thresholds are set (they cannot be checked;
  `#allow(impact, "reason")` exempts it). Writes to tables the script created are not counted
  and need no note: such a table holds only rows the script put there.

## 21. Semantics decided during implementation (milestone 6: dates, math, windows)

**Dates and times (SQLite)**
- Values are stored as text in the canonical formats `YYYY-MM-DD`, `HH:MM:SS` and
  `YYYY-MM-DD HH:MM:SS` (§16). `now()` → `datetime('now')` and `today()` → `date('now')`, both in
  **UTC**, and constant within one statement.
- `.year() .month() .day()` work on `Date` and `DateTime`; `.hour() .minute() .second()` on `Time`
  and `DateTime`. All return `i32` (→ `CAST(strftime('%Y', x) AS INTEGER)` …; `.second()` drops
  fractions). `.date()` on a `DateTime` → `Date` (`date(x)`).
- Intervals `days(n)`, `hours(n)`, `minutes(n)`, `seconds(n)`, `months(n)`, `years(n)` take an `i64`
  and exist only as the right operand of `+` / `-` on a date (E0354 elsewhere).
  `Date ± days/months/years` → `Date` (`date(x, '+3 days')`); `DateTime ± any interval` → `DateTime`
  (`datetime(x, …)`). Hours, minutes and seconds on a `Date` and anything on a `Time` are E0354.
  A non-constant count is spliced as `n || ' days'`.
  - On SQLite, results of `DateTime` arithmetic have whole seconds (fractions are dropped).
  - Month and year arithmetic follows SQLite: the day overflows into the next month
    (`date"2024-01-31" + months(1)` is `2024-03-02`).
  - SQLite's dates span the years 0000–9999. A constant count larger than that span, or a literal
    date shifted out of it, is E0313. A parameter count (`n` or `-n`) gets `min`/`max` in the
    manifest so bindings can check them early. A result outside the range fails the statement
    (`yqlc: a date shifted outside the years 0000-9999`, §22), so date arithmetic is never NULL.
- **Checked formats.** Date functions parse the stored text, and SQLite returns NULL for any other
  format than the canonical one, which a non-null type would hide. A date column is therefore read
  through a runtime guard (§22) unless its format is enforced: introspection recognizes
  `CHECK (c IS date(c))` (or `=`, and `datetime` / `time`), and `create table` writes it for every
  date column (§20). Only a constraint that is exactly that comparison counts (one that adds `OR …`
  does not enforce the format); comments, string literals and quoted names are ignored.
- `d.weekday()` (`Date` / `DateTime`) is the day of the week as `i32`: 0 is Sunday, 6 Saturday.
  `d.format("…")` gives the value as `String` (`strftime`). The format is a string literal (E0313
  otherwise) whose specifiers are checked: SQLite returns NULL for an unknown one, and these are the ones every
  supported SQLite version formats:
  `%Y %m %d %H %M %S %f %j %w %W %%` for `Date` and `DateTime`, `%H %M %S %f %%` for `Time`.
- `a.diff_days(b)` needs two `Date`s or two `DateTime`s and returns the whole days from `b` to `a`,
  truncated toward zero, as `i64` (computed on Unix seconds, or milliseconds for `DateTime`, so it is exact).
  `a.diff_seconds(b)` needs two `DateTime`s or two `Time`s and returns the whole seconds from `b`
  to `a`, truncated toward zero, as `i64` (computed on milliseconds).
- Conversions: `Date(x)` from `DateTime` (`date(x)`), `DateTime(x)` from `Date` (midnight), `Time(x)`
  from `DateTime`. From a `String` they parse with SQLite's date functions and the result is
  **nullable** (`Date?`), because text SQLite cannot read becomes NULL. SQLite's parser is lenient: an
  impossible day rolls over (`"2024-02-30"` is `2024-03-01`) and a bare number is a Julian day.
- Receivers and operands must be non-null, like every other method (§16).

**Math**
- `ceil(x)` / `floor(x)` take `f64` or `Decimal` and keep the type. On an integer they are E0319 with
  a fix that removes the call. They compile to plain arithmetic (SQLite's `ceil`/`floor` exist only in
  builds with the math functions).
- `round(x)` / `round(x, n)` take `f64` or `Decimal`, keep the type, and `n` must be an integer literal
  from 0 to 15. Halves round away from zero (SQLite's `round`). On SQLite, `round` of a `Decimal` raises
  `inexact_decimal`, because it rounds in floating point (`round(2.675d, 2)` is 2.67).
- `greatest(a, b, …)` / `least(a, b, …)` take two or more non-null values of the same orderable type
  (string lengths combine like `if` branches) and compile to SQLite's multi-argument `max` / `min`.

**Window functions**
- `f.over(partition_by: keys, order_by: keys)`; both named arguments are optional, and each takes one
  expression or a list `[a, b]`. `order_by` keys may use `.desc()` / `.asc()`.
- Functions: `row_number() rank() dense_rank()` → `i64`, `percent_rank() cume_dist()` → `f64`,
  `ntile(n)` (`n` a positive integer literal) → `i64`, `lag(x)`, `lag(x, k)`, `lag(x, k, default)` and the
  same for `lead` (`k` a non-negative integer literal; the result is nullable unless a non-null
  default is given), `first_value(x)` → type of `x`, and the aggregates `count() count(x) sum avg min max`.
  A window aggregate's frame always contains the current row, so it is nullable only when its argument is.
- Every function except the aggregates needs `order_by` (E0353): without an order their result is arbitrary.
  With `order_by`, an aggregate is a running value (SQL's default frame: the partition up to the current
  row and its peers).
- `preceding: n` and `following: n` (a non-negative integer literal, or `unbounded`) give an aggregate
  or `first_value` a frame of rows: `ROWS BETWEEN n PRECEDING AND m FOLLOWING`, where a side that is
  not given is the current row. The frame always contains the current row, so nullability does not
  change. They need `order_by:`, and other window functions do not take them (E0353).
- Window functions are allowed only in `.select(...)` and `.order_by(...)` (E0351). They cannot nest,
  appear inside an aggregate, or appear in the step of a `let rec` (E0342), and they contain aggregates
  only in a query with `.group_by(...)` (`sum(count()).over(order_by: .CustomerId)`). To filter on one, select it and name the query
  with `let`: `let ranked = …select(…, row_number().over(…) as rn); ranked.where(.rn <= 3)…`.
- A window function written without `.over(...)` and `.over(...)` on anything else are E0352. A windowed
  aggregate does not make a query aggregating (`count().over()` keeps every row).

## 22. Runtime guards

Every value a statement produces is exactly what its YQL type says, or the statement fails. Where
the database does not enforce a type, the generated SQL checks the value when it runs:
```
CASE WHEN <the value is valid> THEN <value> ELSE json_extract('{}', 'yqlc: <message>') END
```
SQLite has no `RAISE` outside triggers, but an invalid JSON path is an error that carries its text
(`bad JSON path: 'yqlc: parameter n is not a valid String<5>'`), and `CASE` evaluates it only when
the value is invalid. This needs SQLite 3.38 or later (JSON built in).

- **What "valid" means**: `i64` is an integer; `i32` also within its range; `f64` a real (an integer
  bound for an `f64` parameter is converted to real); `Decimal` an integer or real; `bool` 0 or 1;
  `String<N>` text of at most N characters, `String` text, both without NUL (SQLite's `length()`
  stops at one); `Bytes` a blob; `Date` / `Time` / `DateTime` text in the canonical format, with a
  year 0000–9999 (SQLite also writes negative years) and no `.000` fraction (a zero fraction is not
  written, so two spellings of one value would compare unequal); `Uuid` lowercase `8-4-4-4-12` hex
  without NUL; `Json` a document `json_valid` accepts, without NUL (`GLOB` and `json_valid` stop at
  one). A JSON number stored as a number (a `JSON` column has numeric affinity) is read as its text;
  `create table` declares `JSON TEXT`, which keeps it text. NULL is valid for `T?` only.
- **Parameters** of exported fns are always guarded at every use: the application binds them, and
  the manifest's type is only a promise. A guarded parameter is a constant expression, so indexes
  are still used.
- **Columns** are guarded where they are read, unless their values are enforced: the table is
  STRICT (for `INTEGER`, `REAL`, `TEXT` with a NUL check, `BLOB`), or CHECK constraints enforce the
  type and format, exactly in the forms `create table` writes them (§20):
  `CHECK (typeof(c) = 'integer')` / `IN ('integer', 'null')`, the `String<N>` length and NUL checks,
  the date format checks, `CHECK (c IN (0, 1))` for `bool`, `CHECK (c GLOB '<uuid>')` and
  `CHECK (json_valid(c))` with a `typeof` text check, and the NUL check for both. A date check counts
  only together with `CHECK (c GLOB '[0-9][0-9][0-9][0-9]-*')`. Names are compared exactly, folding
  ASCII case only, as SQLite does. The rowid alias is always an integer. Columns
  of views are guarded; columns of `let`s and set operations are not, because their values were
  checked where they were read. SQLite cannot search an index through a guard; see **Indexes** below.
- **Opting out**: `#allow(unenforced_types, "<why>")` (for an item, or file-wide with `;`) states
  that the data has its declared types and reads columns unguarded. `unenforced_types` is a pedantic
  lint that otherwise notes each guarded read.
- **Date arithmetic** is guarded like a `Date` / `DateTime` value: a result outside the years
  0000–9999 (NULL or a negative year) fails the statement, so it is never NULL.
- **Arithmetic**: SQLite turns an integer overflow into a real and NaN into NULL. Each chain of
  `+ - *` and negation on integers is checked once at its top (an overflow anywhere in it makes the
  result a real), `/` and `//` check their result (`i64::MIN / -1`), and `i32` results are checked
  against the `i32` range: `yqlc: integer overflow`. Non-null `f64` arithmetic and `sum` are checked
  not to be NULL (`yqlc: arithmetic gave no number (NaN)`). `i64(x)` of an `f64` / `Decimal` outside
  the i64 range fails instead of clamping. Integer `sum` already fails on overflow in SQLite.
- **Collations**: a CASE has no collation, so a guarded column states its own explicitly
  (`… END COLLATE NOCASE`) exactly where SQLite would use the column's: as a comparison operand, a
  sort, group or partition key, an output column, `min` / `max`, the left side of `IN` / `BETWEEN`.
  An explicit collation beats a column's implicit one, so on the right side of a comparison it is
  only stated when the left side is not a column. Guarded and unguarded reads compare alike.
- **Indexes**: in a filter position (a WHERE, ON or HAVING condition, through `AND` and `OR`, which
  are monotone), a test SQLite cannot search an index for gets a test **P** on the bare column in
  front: `P AND test`. P holds for every row the test keeps, so `P AND test` is the test, also
  under three-valued logic. A row that P drops is one the test rejects, or one with an invalid
  stored value whose guard would have failed the statement; nothing is read from it.
  - A guarded column (with its stated collation) compared by `== < <= > >=` with a value that does
    not read the column's table, or tested by `.in([...])`, `.between(…)`, `.is_null()`, a literal
    `.like(…)` or `.starts_with("…")`: P is the same test on the bare column. A valid value is the
    stored value itself, compared the same way.
  - `(x ?? d) op r` with `x` a column (integers and `bool` for `== < <= > >=`, text types for `==`):
    if `d op r` is false for literals `d` and `r` (text must differ under every collation), P is
    `x op r`; otherwise `(x op r OR x IS NULL)`, which SQLite answers with two index searches.
  - For integers and `bool`, the value compared with may read other tables of the query, or the
    outer row of a correlated subquery: for each of their rows it is a constant SQLite can search
    the index for. Text compares under a collation that SQLite takes from the operands, so for text
    types the value must read no column (a literal, a parameter, a constant); then P and the test
    compare under the same collation.
  In an output or under `NOT` there are no prefilters: there, P could turn a guard failure into a
  value computed from invalid data. The `non_sargable` lint (§13.3) reports the comparisons that
  still cannot use an index.
- **`#guards silent;` / `#guards loud;`** (file-wide, at most once, E0338; default `silent`). A
  prefilter decides on the stored value: a row whose invalid value fails P is dropped without its
  guard running. In a subquery under `!` (`!q.exists()`, `!x.in(q)`), an aggregate or an outer
  join, that dropped row can change the answer instead of failing the statement. `#guards loud;`
  emits no prefilter on a guarded value anywhere, so every invalid value a filter reads fails the
  statement; prefilters on unguarded columns (`??` on a trusted column) stay. It is reported with an
  `info[guards]` note: filters on checked columns can then not use an index, so they may be much
  slower.
- Joins inferred from foreign keys read their columns like any other read (guarded when unenforced).
- Like every lint attribute, `#allow(unenforced_types, …)` written on an `alias`, `let` or template
  fn applies to the code of that item wherever it is used.
- Guards are checked by the optimizer like any other expression; a guard compares equal to another
  guard of the same check, and grouping keys match through guards.
- The guarantee assumes writes go through SQLite with its default settings: a program that turns
  off CHECK constraints (`PRAGMA ignore_check_constraints`) or edits the file directly can store
  values a table claims to refuse. Reading such values unguarded is then wrong, which is why only
  enforced columns are read without guards and `unenforced_types` must be allowed explicitly.

## 23. `let` lifetimes

- `let x = q;` is a CTE in each statement that uses it (unchanged). `let view x = q!;` emits
  `CREATE VIEW "x" AS … ;`, `let temp x = q!;` emits `CREATE TEMP VIEW`. Without `!` it is E0105;
  `let x = q!;` stays E0102. `view` / `temp` are lifetimes only when a name follows, so `let view = q;`
  is still a CTE named `view`. `let rec view x = base.union_all(step)!;` (and `let rec temp`) emits
  `CREATE VIEW "x" AS WITH RECURSIVE "x" AS (…) SELECT … FROM "x"`.
- The `let`s a view reads are emitted inside it (`CREATE VIEW "x" AS WITH "a" AS (…) SELECT …`): a
  view cannot see a statement's `WITH`.
- The schema model gains the view in order (§20): later statements read it by its bare name or as
  `DB.x`; using it before its `let` is E0203; a name that is already a table or view is E0341.
- An exported fn cannot read a `let temp` (E0349): the application runs exported fns on its own
  connection, where the temporary view does not exist. A `let view` can be read.
- SQLite knows no types for a view's computed columns, so the view records its YQL types in its SQL:
  `CREATE VIEW "x" AS /* yqlc: {"Name":"String<200>"} */ …`. Introspection reads them back. Columns
  of an introspected view are always checked when read (§22), so a wrong comment can only make a
  statement fail.
- Within the file that creates it, a view's columns need no checks unless the file trusts its data:
  the view's own SQL checks the values.
- `DB.x.drop()!;` (or `x.drop()!;`) drops a view: `DROP VIEW "x"`. A view holds no rows, so
  `.all_rows()` is redundant (E0306), and it raises no `drop_in_script`. `.truncate()` on a view stays
  E0336. Later uses of the view are E0201, and its name is free again.

## 24. Open questions

None currently. Nullable FK joins, the type mapping, and row-type naming were resolved in §7.

## 25. Implementation notes

- The tokenizer handles the full token set of this spec. Two-character operators may be separated by
  spaces on one line (`a = = b`). Note that this makes `String<5> = "x"` lex as `>=`, so the parser must split
  `>=` when it closes a generic argument list (`eat_assign` does this for fn bodies and defaults).
- Milestone 1 (done): SQLite only. Directives, `alias`, fired SELECT queries with
  `where/select/all_rows/all_cols/order_by/limit/offset/distinct/first`, the scalar operators and methods listed in §8,
  casts, `abs`, all literals, lint attributes, rustc-style and JSON diagnostics, `yqlc explain`, -O0/-O1.
- Milestone 2 (done): joins (FK-inferred and explicit, all join kinds, lambdas, `.Table.Col`), `group_by`,
  aggregates and HAVING, `fn` (exported with bound parameters and a JSON manifest, and templates),
  `Query<T>` / scalar parameter types, and return annotations.
- Milestone 3 (done): insert (records, lists, queries), update, delete, `.returning`, upserts,
  `tx { }`, row-impact `info` diagnostics with `#warn` / `#deny` thresholds and `#impact`, and the
  data-safety lints `plaintext_secret`, `update_pk` and `delete_without_returning_in_tx`.
- Milestone 4 (done): `if` / `match`, correlated subqueries (`.exists()`, `.in(query)`), set
  operations, `let` and `let rec` CTEs.
- Milestone 5 (done): schema changes (§10, §20) with CHECK-enforced types, the schema model updated
  in order, and validation of every change by SQLite on an empty copy of the schema.
- Milestone 6 (done): date/time functions, intervals and conversions, `round`/`ceil`/`floor`/`greatest`/`least`,
  window functions and named arguments in `.over(...)` (§21).
- Milestone 7 (done): scalar subqueries, `let` inside fn bodies, record types, `raw<T>`, `use`,
  `.like()` with a computed pattern, `i32()` narrowing, joining a query, dropping views,
  `let rec view` / `let rec temp`, and computed row counts (§26).
- Milestone 8 (done): every lint of §13.3, the index prefilters of §22, `#guards`.
- Milestone 9 (done): `let rec` inside fns, named arguments in fn calls, methods of values on a
  query used as a value, ordering by output columns (§27). The SQLite dialect is complete.
- E0110 "not supported yet" reports the dialects that are not built (`mysql`, `tsql`), and what PostgreSQL does not compile yet (writes, schema changes, `raw<T>`; §33).

## 26. Semantics decided during implementation (milestone 7)

**Scalar subqueries**
- A query used where a value is expected (an operand, a `.select` column, an update value, a fn
  argument …) is a scalar subquery, `(SELECT …)`. It must select exactly one column (E0344) and
  provably return **at most one row** (E0355, with a `.first()` suggestion), because SQLite would
  silently use the first of several rows. Proofs that are accepted:
  - an aggregate without `.group_by(...)` and without set operations: exactly one row;
  - `.first()`, or `.limit(n)` with a literal `n` of 0 or 1;
  - a `.where` whose `&&`-conjuncts fix every column of the table's primary key or of a unique
    index (BINARY collation, §20) with `==` to a value that does not read the table; only for a
    single table (no joins, no set operations), because a join could repeat the row.
- Without a row the value is NULL, so the type is `T?`. The exception is the aggregate case
  (one row always exists): its type is the aggregate's own (`count()` is `i64`, while `max(x)` over
  the whole table stays `T?`, §17). With `.offset` or `.limit(0)` an aggregate may have no row and is
  nullable.
- The value has no collation: SQLite compares the result of a scalar subquery as BINARY, whatever
  the column's collation.
- A computed column inside the subquery still needs `as` (E0315), and so does the subquery itself
  as an output column of the enclosing `.select`.
- It runs on the database of the query around it (E0204), may refer to enclosing rows through
  lambda parameters (correlation, §19), and follows the row rules (`.where` / `.all_rows()`).
- Methods after a scalar subquery are query methods: `q.is_some()` is E0206. Use `q ?? d`, or
  `.exists()` for "has a row".

**`let` inside fn bodies**
- A block body may hold `alias` and `let` items, in any order, before the final expression. A
  local `let name = query;` is a CTE of the statement the fn produces, emitted with the SQL name
  `"fn.name"` (`"fn.name#2"`, `#3` … when the fn is expanded again in the same statement) and
  aliased to `name` in the query, so `.name.Col` and diagnostics use the let's own name.
- A `let` is computed once per statement, so it cannot depend on the row the fn is called under,
  not even through a `Query<T>` argument that refers to an enclosing row (E0356, with a help to
  use `alias`, which is substituted where it is used).
- `let rec` inside a fn is a recursive CTE (§27); `let view` / `let temp` inside a fn is E0349 (a view is a schema
  change of the script). A local `let` named like a table of its database is E0341; an unused one
  raises `unused_let`. `let x = q!;` stays E0102.

**Record types**
- `type X = { field: T, … };` is a top-level item. Field types are value types (`T`, `T?`,
  `String<N>` …). A `Query<…>` field and an empty record are E0208; a duplicate field is E0205; a
  type named like a table of a declared database (ignoring ASCII case) is E0346. An unused type
  raises `unused_type`.
- `Query<X>` parameters accept any finished query with exactly the field names (any order, extra
  or missing columns are E0301) whose types fit the fields (the fn-argument rule: `String<100>`
  fits `String<200>`, `T` fits `T?`). The argument chooses its rows (`.where` / `.all_rows()`,
  E0304) and columns (`.select` / `.all_cols()`, E0305) itself, like a `let`. It becomes a CTE
  (`"fn.param"`, aliased to the record's name) and cannot depend on the caller's row (E0356).
  Inside the body the query has the record's declared types.
- A record used as a value parameter type (`x: X`) is E0208, with a help to write `Query<X>`.
- Exported fns may be annotated `-> X` (many rows) or `-> X?` (at most one row). The result
  columns are checked structurally against the fields (E0327), and the manifest entry gets
  `"type": "X"`. Templates may be annotated `-> Query<X>`.

**`raw<T>`**
- `raw<T>("sql", values…)`: the first argument must be a string literal (E0357). The text must be
  one deterministic SQL expression: no `;`, no `--` or `/*` comments, no parameter markers `?`, `:`,
  `@`, `$`, `#`, no NUL, balanced parentheses and quotes, no aggregate, window function, `select`,
  `values` or `in` followed by a table name, and not empty (E0357, the label says why).
- A function call in the text must name a known deterministic scalar SQLite function: `abs`,
  `coalesce`, `ifnull`, `iif`, `nullif`, `instr`, `length`, `lower`, `upper`, `trim` / `ltrim` /
  `rtrim`, `replace`, `substr`, `round`, `hex`, `quote`, `typeof`, `unicode`, `char`, `printf` /
  `format`, `glob`, `like`, `cast`, the date functions (`date`, `time`, `datetime`, `julianday`,
  `unixepoch`, `strftime`), the math functions (`sqrt`, `pow`, `ln`, `log`, `exp`, `sin`, `cos`,
  `floor`, `ceil`, `trunc`, `mod`, `pi`, `sign` …) and the scalar JSON functions (`json_extract`,
  `json_array`, `json_object`, `json_valid`, `json_type` …). Anything else (`random()`,
  `randomblob()`, a quoted or unknown function name) is E0357: the optimizer and the run-time
  guard may evaluate the expression more than once, so it must give the same value each time. Quoted text (`'…'`, `"…"`, `` `…` ``, `[…]`) is copied unchanged,
  braces included. Outside quotes, `{}` is a slot, `{{` / `}}` are literal braces, and a lone brace
  is E0357.
- The number of slots must equal the number of values (E0308). Slot values are any YQL
  expressions, type-checked as usual and emitted in parentheses.
- `T` is a value type (a query type is E0208). The result is wrapped in the run-time guard of §22
  for `T` (a non-null `T` also rejects NULL): `yqlc: raw SQL returned a value that is not T`.
- Every `raw` raises `raw_sql` (warn, so an error by default); `#allow(raw_sql, "reason")` puts the
  reason in the manifest.

**`use`**
- `use "path";` reads another file, relative to the importing file, and inserts its definitions
  at that point: database directives, `alias`, `let` (a CTE), `type` and `fn` items (item
  attributes such as `#allow(lint, "reason")` before a definition are kept and apply to it). The
  paths of `sqlite(...)` databases inside an imported file are relative to that file (server
  connection strings are used as written). Imported exported fns are exported.
- Statements, `tx { }`, `let view` / `let temp`, thresholds, `#impact`, `#pedantic` and file-wide
  attributes in an imported file are E0210: they would apply to every importer.
- A file is imported once, however often and from wherever it is imported (a later `use` of the
  same file adds nothing). A cycle, including a file that imports the main file, is E0209, and so
  is a file that cannot be read. Names are shared: a database or item defined in both the
  importer and the imported file is E0205.
- Imported definitions are never reported as unused (a library defines more than each user needs).
- **One database, several names.** A database declared with the dialect and connection of one
  declared earlier (for `sqlite`, the same path after resolving it relative to the main file and
  normalizing `.` / `..`) is that database under another name: `M` in the main file and `lib.M` in a
  file imported as `lib`, or two handles in one file. Its names may be mixed in one query, it has
  one schema model and one output file (named after the first declaration).
- Diagnostics in a file imported under a namespace use that file's names (`cannot find longis`,
  `did you mean longish?`), and `shadowed_binding` compares with its own definitions.
- The language server reads the files a document imports: their definitions complete and hover,
  under their namespace (`lib.` lists what `lib` defines; `lib.Db.` its tables).
- `use "path" as ns;` imports the definitions under the namespace `ns`: each definition of the file
  (and of the files it imports) is named `ns.name` (databases, aliases, `let`s, types, fns), and the
  file's own uses of them are renamed with them; a name bound by a lambda, a fn parameter or a fn's
  local `alias` / `let` is not a use. In the importing file, `ns.name` (and `ns.inner.name` for a
  file imported by the imported file as `inner`, and `ns.Db.Table`) refers to them, in expressions,
  calls (`ns.f(x)`) and types (`Query<ns.T>`), unless `ns` is a lambda parameter, fn parameter or
  local there; also `ns.Db.tx { … }` and triggers on `ns.Db.Table`. `ns` may not be a name the
  importing file defines (also through a plain `use`) or a second namespace of it (E0205).
  A namespace belongs to the file that writes it: a plain `use` makes the imported file's
  namespaces the importer's too (as if written there), but two files that each import a different
  file as `lib` get separate namespaces (the second one's definitions are named `lib~2.name`
  internally, which diagnostics show). A file is read once per namespace: imported into the same
  namespace again (by any file) it adds nothing; under two names, or with and without one, its
  definitions exist once under each. An exported
  fn `ns.f` is exported as `ns_f`; two exports of one database with the same name are E0205.
- Diagnostics in an imported file point into it (`--> lib/x.yql:4:25`). In the language server
  and `yqlc fix`, which work on one file, they are moved to the `use` line of the main file, and
  their fixes are not applied.

**`.like()` with a computed pattern**
- A non-literal pattern (any non-null `String` expression) is converted to a GLOB pattern at run
  time with the same semantics as a literal pattern (§16): case-sensitive, `%` and `_` wildcards,
  `\` escaping `%`, `_` and `\`, and GLOB's own `*`, `?`, `[` matching only themselves. A `\` not
  followed by `%`, `_` or `\` fails the statement (`yqlc: invalid like pattern …`). The pattern
  value is evaluated once, in a subquery.
- A parameter of an exported fn anywhere in the pattern (`.like(p ++ "%")`) raises `like_param`
  (warn): the caller controls the wildcards. Patterns computed from constants, columns or a
  template's arguments do not.

**`i32()` narrowing**
- `i32(x)` from `i64`, `f64`, `Decimal` or `bool` is a `CAST(x AS INTEGER)` checked at run time to
  lie in the `i32` range (`yqlc: a number outside the range of i32`).

**Joining a query**
- `.join(q, (a, b) => …)` (and the other join kinds) accept a query `q` of the same database. It is
  emitted as a CTE named after its first table (`"Track:join"`, numbered `#2` … when the name is
  taken) and aliased to that table's name, or `Table_2` when the name is already in the query, so
  `.Track.n` names its columns. A `let` keeps its own name.
- The condition is required (E0503): foreign keys belong to tables. The query cannot depend on
  enclosing rows (E0356), and it follows the row rules like a `let`.

**Views**
- `DB.v.drop()!;` / `v.drop()!;` on a view (introspected or created with `let view` / `let temp`)
  emits `DROP VIEW "v"`. `.all_rows()` before it is E0306 (a view holds no rows), it is not counted
  for impact, and it raises no `drop_in_script`. `.truncate()` and other writes on a view stay
  E0336. After the drop the name is free, and uses of the view are E0201.
- `let rec view x = base.union_all(step)!;` and `let rec temp` emit
  `CREATE [TEMP] VIEW "x" AS WITH RECURSIVE "x" AS (base UNION ALL step) SELECT … FROM "x"`, with
  the usual `let rec` rules (§19). Without `!` they are E0105.

**Computed row counts**
- `.limit(e)` / `.offset(e)` take any non-null `i64` expression that does not depend on the row
  (E0320; a nullable one is E0302), e.g. `.offset(page * size)`. Constants are folded and must not
  be negative (E0313). A non-constant count is emitted as `max(e, 0)`, with the overflow check of §22.
- `.truncate(n)` still needs an integer literal (E0313 for anything else, E0320 when it reads the
  row): the length is part of the type.

## 27. Semantics decided during implementation (milestone 9)

**`let rec` inside a fn body**
- `let rec name = base.union_all(step);` (or `.union`) in a fn body is a recursive CTE of the
  statement the fn produces, named `fn.name` like any local `let` (`fn.name#2` … for further
  expansions of a template, which may have other arguments). The rules of a top-level `let rec`
  apply (E0342, E0301), and the rules of a local `let`: it is computed once per statement, so
  neither the base nor the step may depend on the caller's row (E0356). The fn may be called
  under a row (in a `.select` lambda, in a subquery) as long as the `let rec` does not read it.
- The join of the step with the `let rec` itself is the recursion; `unused_join` never reports it.

**Aliases of enclosing rows inside a local `let`**
- While a local `let` is checked, the tables of the row the fn is called under keep their SQL
  aliases reserved: a table of the same name inside the `let` gets its own alias (`Employee_2`).
  A value of the caller's row that reaches the `let` through a parameter (`f(e.EmployeeId)`) is
  therefore a reference to an enclosing row and is reported (E0356); it can never be read as a
  column of the `let`'s own table.

**Named arguments**
- In a call of an fn defined in the file, an argument may be `name: value`, where `name` is a
  parameter. Positional arguments come first; named ones follow in any order. Every parameter
  gets exactly one argument. E0308 reports: a positional argument after a named one, an unknown
  name (with a suggestion), a parameter given twice, a missing parameter (named in a note).
- Names are only for calls of fns and for `.over(partition_by: …, order_by: …)` (§21). Built-in
  functions, methods and `raw<T>` take positional arguments (E0308).
- Exported fns are not called from YQL; the names of their parameters are in the manifest.

**Methods of values on a query**
- A method that exists for values but not for queries (`.is_null()`, `.is_some()`, `.len()`,
  `.lower()`, `.contains(…)`, `.in(…)`, `.between(…)`, the date parts, …) written after a finished
  query uses the query as a value, under the rules of §26: one column (E0344), at most one row
  (E0355), a nullable result unless it is an aggregate. `q.first().is_some()` is true when the
  first row exists and its value is not NULL; `q.exists()` tests for a row.
- A name that is both (`.truncate`) stays the query method.

**Ordering by output columns**
- In an `.order_by(...)` after `.select(...)`, a bare `.name` may name an output column: the key
  is that column's expression. Over one table, a name that is also a column of the table is that
  column when the output is the column itself (`.select(.TrackId).order_by(.TrackId)`); when the
  output of that name is something else (`.select(.Milliseconds as Bytes).order_by(.Bytes)`) the
  name is ambiguous (E0324): the reader of the result sees the output, the table's column is
  another value, and neither is picked silently. To order by the table's column, order before
  the `.select`. After `.group_by`, a table column that is not a key cannot be a sort key, so
  there the output column is meant. Over several tables, where a bare name is never a table
  column, the output column is the only meaning, and E0323 remains for a name that is neither.
- This makes a template declared `-> Query<X>` over a join orderable by X's fields.
- After a set operation, keys are output columns already (§18).

**Messages that are no longer "not supported"**
- An unknown `#directive` is E0101, with the directives listed and a did-you-mean. `tx`, `create`
  and `rec` at the start of a statement are E0101 with the form to write (`Db.tx { … }`,
  `Db.create table …`, `let rec …`). `raw(...)` without a type is E0357.
- Not checked by design: the body of an alias or template that is never used. Both are
  substituted where they are used and may read the caller's row, so they have no meaning on their
  own; the `unused_alias` / `unused_fn` warnings already fail the build.

## 28. Triggers and writable views

**Syntax.** A trigger is built like a query, from its table, and named by `let trigger`. Like
`let view`, it is a schema change of the script and is fired:

```
let trigger name = Target.<timing>_<event>([.col, …])
    [.when(rows => condition)]
    .run(rows => {
        statement!;
        …
    })!;

name.drop()!;
```

- **Target** is `Db.Table` (or `Db.View`), or the name of a view alone (`live_tracks`), whose
  database is the one that has a view of that name (E0201 if none, E0203 if several).
- **Timing and event** are one method: `before_insert`, `after_insert`, `instead_of_insert`, and
  the same with `update` and `delete`. Only the update ones take columns,
  `.after_update(.Name, .Composer)` (SQL `UPDATE OF`); columns elsewhere are E0101.
- **Rows.** `.when(...)` and `.run(...)` take lambdas whose parameters are the rows: one for an
  insert (the new row) and a delete (the old row), two for an update (`(old, new)`, before and
  after). The names are free; a wrong count is E0329, the same name twice E0205.
- `.when(...)` is optional and comes before `.run(...)`, which ends the chain; anything else is
  E0101. A `let trigger` must be fired (E0105). Its name is one of the file's names (E0205 with
  an alias, fn, `let` … of the same name).
- **Dropping.** `name.drop()!;` drops a trigger of the file or of the database (found by name,
  ignoring letter case; E0203 if several databases have it). A name that is also something else
  of the file, or the name of a table or view, is not taken as a trigger.
- The SQL-like form of earlier versions (`Db.create trigger name after insert on T { … }`,
  `Db.drop trigger name`) is E0101, with the chained form in the help.

- **Target and timing.** `before` and `after` triggers are on tables; `instead of` triggers are on
  views (E0358 otherwise). A `let temp` view cannot have triggers (E0358): they would be temporary
  too. An unknown target is E0201, an unknown `of` column E0202.
- **Name.** Unique among the triggers of the database, ignoring letter case (E0346). A trigger
  may have the name of a table or an index: SQLite keeps those names apart. Names starting with
  `sqlite_` are reserved (E0347).
- **Rows.** The body and the `when` condition see the rows their lambdas name: below, `old` is the
  row before the write (update, delete) and `new` the row after it (insert, update), with the
  target's columns: `old.TrackId`. Using
  a row name for the event that has none (`old` in an insert trigger) is E0358. Their values are read like any column: when
  nothing in the database enforces a column's type, the value is checked at run time (§22), so a
  trigger never copies an invalid value. In SQL they are the tables `"OLD"` and `"NEW"`, so a real
  table named `old` or `new` (in any case) cannot be read or written in a trigger (E0358).
- **The id of a new row.** In a `before insert` trigger, a rowid column of `new` (an
  `INTEGER PRIMARY KEY`) is E0358: the database chooses it when the row is stored, and SQLite reads
  it as -1 before that. An `after insert` trigger sees it.
- **`.when(...)`** is a `bool` condition; the trigger runs for the rows where it is true. What applies
  to the body's reads applies to it: no `let`, no `let temp` view.
- **Body.** One or more fired statements, each an insert, update or delete on the trigger's
  database (E0204), under all the usual rules (`.all_rows()`, types, lints). Not allowed (E0358):
  an empty body, a query (its rows would go nowhere), `.returning(...)`, and a statement that uses
  a `let` (SQLite has no CTEs inside triggers; an `alias` is substituted and works) or reads a
  `let temp` view (it exists on one connection, the trigger on all). A schema change in a body is
  E0349. Fns and aliases can be used as anywhere.
- **`fail("message")!;`** as a statement makes the write that fired the trigger fail with
  `yqlc: message` (`SELECT RAISE(ABORT, …)`). The message is a string literal. A fn of the file
  named `fail` takes the name instead.
- **`skip()!;`** keeps the row from being written and ends the trigger (`SELECT RAISE(IGNORE)`).
  Only in `before_` and `instead_of_` triggers (E0358): an `after_` trigger runs once the row is
  written. A fn named `skip` takes the name instead.
- **`if c { stmt!; … } else if d { … } else { … }`** in a body runs statements conditionally. SQLite
  has no IF in triggers, so each statement of a branch gets the branch's condition: a write in its
  WHERE (an insert reads its rows through `SELECT … WHERE c`), `fail` and `skip` as
  `SELECT RAISE(…) WHERE c`; an `else` branch gets `NOT COALESCE(c, FALSE)`. Since every statement
  tests the condition again, it may read only the trigger's rows and constants: a query in it is
  E0358. Tests in `c` narrow the rows' values in its branches (§16), and the `.when(...)` condition
  narrows the whole body.
- **Where.** At the top level of the script or in `Db.tx { … }`; never in an exported fn (E0349).
- Triggers run for each affected row. SQLite does not run triggers recursively by default.

**Writable views.** A view is writable for an event exactly when it has an `instead of` trigger
for that event; the write then does what the trigger's statements do:

- `.insert`, `.update` and `.delete` on such a view are allowed. Without the trigger they are E0336,
  with the trigger to create in the help. A `let` is never writable.
- SQLite runs an `instead of update of (cols)` trigger when the update sets one of its columns and
  ignores the other columns it sets. So every column an update sets must be named by an
  `instead of update` trigger of the view, or the view must have one without `of` (E0336).
- An insert into a view cannot have `.on_conflict(...)` (E0336; SQLite cannot upsert a view).
- A write through a view cannot have `.returning(...)` (E0336): SQLite would return the values
  given to the view, whatever the trigger stored.
- The database reports 0 changed rows for a write through an `instead of` trigger, so an exported
  `:execrows` statement on a view returns 0.

**The schema model** records each trigger (name, timing, event, `of` columns) on its table or view,
in order, and reads the triggers the database already has from their SQL (tokenized: quoted
  names, comments and schema prefixes are not keywords; a trigger whose SQL is not of the expected
  shape is ignored, so it never makes a view look writable). Exported fns are checked
against the model the script leaves (§20), so a fn that writes through a view needs the trigger to
exist then. Dropping a table or view drops its triggers. Every schema change is still validated by
SQLite (§20), which also compiles each trigger's body.

**What triggers are not part of.** Row-impact counts (§11) count the rows of the statement itself,
not what triggers do because of it; creating or dropping a trigger does not make later counts on
its table unavailable. Dropping a trigger loses no data and has no lint.

**SQL.** `CREATE TRIGGER "name" BEFORE DELETE ON "T" FOR EACH ROW [WHEN …] BEGIN stmt; stmt; END;`
on one line, so tools that split a script at `;` + line break keep it whole.


## 29. CHECK constraints, enums and ranges

What the database enforces is a fact the compiler uses: it rejects writes that the database would
reject, and drops run-time checks that cannot fail.

**`@check(cond)`.** A column attribute, or a table attribute after the columns, that adds a CHECK
constraint. `cond` is a `bool` over the table's columns (`.qty >= 0`, `.lo <= .hi`).
- On a column it may only use that column (E0347, with the table form in the help), which is not
  NULL there: a nullable column's check applies to its values, and NULL always passes
  (`CHECK ("c" IS NULL OR cond)`). A column may have several.
- On the table, columns have their declared types, nullable ones included (the null rules apply).
- A check is one row by itself, the same way every time (E0347): no subqueries or other tables, no
  `raw`, no `now()` / `today()`, no `.like(...)` with a pattern that is not a literal, nothing whose
  SQL needs a subquery (`//` or `ceil` / `floor` of a computed value). It must depend on the row
  (E0320), and one that is always true or always false is E0347. Integer arithmetic in a check is
  checked for overflow like anywhere else (an overflow fails the write), unless ranges prove it fits.
- Allowed in `create table` and `.add_column(...)`.

**Enums.** `type Status = enum("open", "closed");` declares text that is one of the listed values
(at least one, no repeats: E0208 / E0205). Enums are structural: two enum types with the same values
are the same type, written `enum("closed", "open")` (values sorted) in messages and view comments.
- A column of an enum type is declared `TEXT` with `CHECK ("c" IN ('closed', 'open'))`. Only text
  equals a listed text, so the check enforces the type, and no run-time guard is needed.
- **Introspection** gives a text column (BINARY collation) the enum type when its CHECK constraints
  allow exactly a list of texts (`c IN ('a', 'b')`, `c = 'a' OR c = 'b'`, with or without
  `OR c IS NULL`).
- An enum value is text: it works with string methods (whose results are strings), compares with
  strings, and fits a string type long enough for every value (`String<N>`, `String`) and a larger
  enum.
- Where an enum is expected (a write, a default, an argument, a return value), a value fits if it
  is an enum within it, or built only from string literals that are all values (a literal, or
  `if` / `match` branches of such literals). Any other string is E0359, with
  `Status(x)` as the fix: the conversion is NULL for a text that is not a value (compared as
  BINARY, whatever the collation of `x`). A literal that is
  not a value is E0359 with a did-you-mean, and so is comparing an enum with one (`==`, `!=`,
  `.in([...])`, `match` patterns). `Status("open")` of a literal is E0319 (write the literal).
- `x ?? "open"`, branches mixing an enum with literals, `greatest` / `least`, the default of
  `lag` / `lead`, and the columns of a set operation give the enum of all their values; mixed with
  any other string, a string.
- `match` on an enum is exhaustive when its arms list every value: no `_` is needed (and one
  is then E0339). Otherwise E0340 names the values not covered. The last arm becomes the `ELSE`.
- Exported fn parameters of an enum type are checked at run time to be one of the values; the
  manifest gives `"type": "enum"` and `"values"` (the `-- params:` line says only `enum`).

**Reading CHECK constraints.** The compiler reads the CHECK constraints of every table from its SQL,
whoever wrote it. It understands comparisons of a column with a literal or another column, `IN`
lists of literals, `BETWEEN`, `IS [NOT] NULL`, `AND`, `OR` and `NOT`, and only where SQLite compares
the values as numbers, or as text under the BINARY collation. Anything else (function calls,
arithmetic, `COLLATE`, `LIKE`, `GLOB`, a comparison that depends on type affinity) is unknown and
never proves anything. The model keeps each constraint with the column it belongs to, follows
renames, drops a column's own constraints with it, and refuses to drop a column another constraint
uses (E0348, as SQLite does).

**What the constraints prove.**
- **Constant writes.** An insert or update whose constant values a constraint certainly rejects is
  E0360, with the constraint, even when its filter might match no rows. For an insert, a column left out is NULL unless it has a default; for
  an update, a column not set is unknown. A value known only at run time (a parameter, a column) is
  left to the database. A constant default that a constraint rejects is E0360 too (in
  `.add_column(...)` too: every existing row would get it, so it is refused even on an empty table).
  Not judged when the table has a `before` or `instead of` trigger for the write, which may skip
  or change the row first.
- **Duplicate keys.** Two rows of one insert with the same constant values for a primary key or
  unique key (no NULLs) are E0361, unless the insert has `.on_conflict(...)`, the table has an insert
  trigger, or a constraint of the table has its own `ON CONFLICT` clause.
- **Ranges.** An integer column whose constraints bound it (`qty BETWEEN 0 AND 1000`,
  `qty IN (1, 2, 3)`, `n > 0` …) has that range. Integer `+ - *`, negation, `/` and `//` whose
  result is in its type's range at every step, judged from the ranges of the operands (literals,
  bounded columns, `i32` values, `.len()`, `count()`, date parts, `% k`, …), get no overflow check
  (§22), and `i32(x)` of a value in the `i32` range gets no range check. (`abs` of an `i32` that
  may be the smallest one is checked: its result would not be an `i32`.)
- **Text** compares as SQLite's BINARY collation does in the database's encoding: equality is
  certain, ordering only for ASCII text (UTF-8 and UTF-16 order other text differently).
- **Triggers.** In a `before` or `instead of` trigger, SQLite has checked nothing about `new` yet:
  its columns have no ranges, and their values are checked at run time like unenforced columns.

**Trust.** Like type CHECKs (§22), a constraint is trusted to hold for every stored row. SQLite
enforces CHECK constraints on every write, unless a connection sets `PRAGMA
ignore_check_constraints`, which the data must not have been written with.

## 30. Formatting (`yqlc fmt`)

`yqlc fmt [--check] [--max-width N] [--indent N] [--lang yql|sql] PATH…` formats `.yql` and `.sql`
files in place (by extension; directories are searched recursively, skipping hidden directories,
`target` and `node_modules`). `-` reads standard input and prints the result; its language is
`--lang` (default `yql`). With `--check` nothing is written: unformatted files are listed and the exit
code is 1, and a line diff of each shows what would change. Errors (an unreadable file, an invalid setting, code that cannot be formatted) exit 2;
other files are still formatted.

**Settings** come from `yqlfmt.toml`, in the file's directory or the nearest one above it (for
standard input, the current directory): `max_width` (20–1000, default 100), `indent_width` (1–16,
default 4), `sql_keyword_case` (`"upper"` default, `"lower"`, `"preserve"`). Lines are `key = value`;
`#` starts a comment; an unknown key or a bad value is an error. `--max-width` / `--indent` override
the file. The language server's "Format Document" uses the same settings (the editor's tab size when
there is no `yqlfmt.toml`).

**Guarantee.** Formatting changes only whitespace, trailing commas before a closing bracket, and
(in SQL) the letter case of keywords. The result is read again and compared with the source:
tokens, and comments in order; if they differ, nothing is written (an internal error). Code that
does not compile is formatted as long as it tokenizes and its brackets balance. Formatting is
idempotent.

**YQL layout** (token based; widths in display columns):
- Spacing: one space around binary operators, `=`, `=>`, `->`, after `,` and `:`; none inside
  `( )` / `[ ]`, before `(` of a call, around `.`, after `.` of a column, after `#` / `@`, inside
  type arguments (`String<20>`, `Query<T>`), before `?` and a firing `!`, after a unary `-` / `!`.
  Records and one-line braces have a space inside: `{ a: 1 }`.
- A method chain with two calls or more that does not fit gets one call per line, indented one
  level from the receiver. When its last call ends with a block of statements, that block may span
  lines while the chain stays on one.
- Brackets that do not fit get one element per line, indented, and a trailing comma (in braces,
  lists and call arguments; not in lambda parameters or tuples). A sole argument that ends with a
  bracket hugs it (`.insert({` … `})`). `create table` columns are always one per line. In braces
  with two or more `name: value` elements (columns, record fields), the values line up (spaces after
  the `:`) whenever the braces take several lines.
- Blocks of statements (`fn` bodies, `.run(…)`, `tx`) are one statement per line; the branches of
  `if … else …` break together.
- Items are separated by one line break; one empty line in the source is kept, more become one.
  Comments stay on their line: after code, or on lines of their own.

**SQL layout**: a statement that does not fit gets one clause per line (`WITH`, `SELECT`, `FROM`,
the joins, `WHERE`, `GROUP BY`, `HAVING`, `WINDOW`, `ORDER BY`, `LIMIT`, set operations, `INSERT`,
`VALUES`, `UPDATE`, `SET`, `DELETE`, `ON CONFLICT`, `RETURNING`), indenting the content of a broken
clause; lists of one item per line; a line before each `AND` / `OR` of a broken condition (not the
`AND` of `BETWEEN`); subqueries and `CASE … END` indented. `CREATE TRIGGER` stays on one line.
Keyword case applies to SQLite's keywords only, never to quoted names, strings or other words.

## 31. Constant tables, and what the SQL drills added (milestone 11)

- **`Db.values([{ a: 1, b: "x" }, { a: 2, b: null }])`** is a table of constants on `Db`, queried like
  a `let`. Every row is a record with the same fields (E0334), in any order; the first row's order
  is the column order. A column's type is the common type of its values, as for `if` branches (E0301
  when they differ; `null` makes it nullable; strings take the longest length). Values are constants
  or parameters: a value that reads a row is an error (E0356, or E0203 for a name only an enclosing
  query has). An empty list is E0318. It becomes a CTE written as
  `"#values"("a", "b") AS (VALUES (1, 'x'), (2, NULL))` (later ones `"#values#2"`, …; `#` cannot be in a
  YQL name, so it never clashes with a `let`); the optimizer never
  inlines or prunes it. It needs no `.all_rows()` (a table written in the query is read whole by
  design), so `.all_rows()` on it is E0306; it cannot be written to (E0336). It may seed a `let rec`.
- **CTE order**: a statement's CTEs are emitted after the CTEs they read, then in definition order.
- **Lint attributes inside bodies**: `#allow(lint, "reason")` (also `#warn` / `#deny`) may precede a
  statement in a trigger body or a `Db.tx { … }` block; it applies to the whole trigger or block.
  A file-wide form (ending in `;`) there is E0703.
- **Follow-on diagnostics**: a name used in an item that failed is not reported as unused (the
  checker may have stopped before it reached that use), and a failed `let view` makes later uses of
  `Db.name` and triggers on it quiet follow-on errors.
- **`unindexed_filter`** is not raised when no condition of the filter reads only one table (a
  comparison between the columns of two joined tables is checked on each joined row whatever the
  indexes are).
- **SQLite's catalog**: `Db.sqlite_schema` and `Db.sqlite_temp_schema` are read-only tables with the
  columns `type`, `name`, `tbl_name` (`String`), `rootpage` (`i64?`) and `sql` (`String?`). Writing
  them is E0336. `Db.table_info(name)` is SQLite's `pragma_table_info(name)`: one row per column of
  the table or view `name` (a non-NULL `String`, which may be a column of an enclosing query), with
  `cid` (`i64`), `name`, `type` (`String`), `notnull` (`bool`), `dflt_value` (`String?`) and `pk`
  (`i64`). It is read-only and needs `.all_rows()` or a filter like any table. A view or trigger
  cannot read it (E0349): SQLite refuses `pragma_table_info` inside schema objects on connections
  with `PRAGMA trusted_schema = OFF`. The catalog tables cannot be dropped (E0336).
- **`@strict`** after the columns of `create table` makes a STRICT table, whose column types SQLite
  enforces itself. A column is declared with a STRICT type: `INTEGER` (`i64`, `bool`; `INT` for an
  `i64` or `bool` primary key without `@auto`, which is not the rowid alias), `REAL` (`f64`), `TEXT` (strings,
  enums, dates and times, `Uuid`, `Json`), `BLOB` (`Bytes`) or `ANY` (`Decimal`: a number stays
  the integer or real it was written as, where NUMERIC would store `2.0` as the integer 2). Where that type would read back as another YQL type, the YQL type
  follows it in a comment SQLite keeps: `"day" TEXT /* yqlc: Date */`. Introspection reads it for a
  STRICT table only, and only when it fits the declared type. The `typeof` CHECKs a YQL table gets
  are left out (SQLite checks the storage class), except for `Decimal`; the other CHECKs (lengths,
  formats, `bool`, enums) stay. The model after `create table` equals what introspection reads back.

## 32. PostgreSQL: reading the schema

The PostgreSQL target is being built in steps. This section is how the schema is read; §33 is
what compiles.

- **Version**: PostgreSQL 16 or newer. An older server, or a snapshot of one, is refused.
- **Snapshot**: `yqlc schema pull URL -o hr.schema.json` connects once, reads the catalog of the
  `public` schema in one read-only transaction, and writes it as JSON: tables, views, columns,
  constraints, indexes, triggers and enum types, as the server reports them. The file is meant to be
  committed. `URL` is `postgres://user@host/db`, or `env:VAR` for a variable that holds the URL (so
  a password is not on the command line). TLS is used when the server offers it; certificates are
  checked against the usual roots plus the file named by `PGSSLROOTCERT`.
- **The directive's string**: `postgres("hr.schema.json")` reads a snapshot (a path relative to the
  .yql file), and a compile then needs no server and no credentials. `postgres("postgres://…")` and
  `postgres("env:VAR")` read the live server at compile time instead.
- **Types**: `smallint` and `integer` are `i32`, `bigint` is `i64`, `real` and `double precision`
  are `f64`, `numeric` is `Decimal`, `boolean` is `bool`, `varchar(n)` is `String<n>`, `varchar` and
  `text` are `String`, `date`, `time` and `timestamp` (without time zone) are `Date`, `Time` and
  `DateTime`, `timestamptz` is `DateTimeTz`, `bytea` is `Bytes`, `uuid` is `Uuid`, `jsonb` is `Json`,
  and a column of an enum type is that enum. Other types cannot be used (E0502 on use): `json` (it
  keeps the text as written and has no equality, so it cannot be grouped or made distinct; use
  `jsonb`), `char(n)` (it pads with spaces and compares ignoring them), `timetz`, arrays, domains,
  composite and range types.
- **What the server enforces**: every column's type, length and format, so no column is read
  through a run-time check.
- **Keys**: primary keys, unique constraints and unique indexes are unique keys, except what does
  not hold for every row a query reads: an index on an expression or with a `WHERE`, a `DEFERRABLE`
  constraint (it may be violated inside a transaction), an index under another collation than its
  columns', and every key of a table with inheritance children (reading it reads their rows too).
- **Foreign keys** are read with their `ON DELETE` action, except `NOT VALID` ones (old rows were
  never checked), those into another schema, and those of a table with inheritance children.
- **Collations**: a column with a nondeterministic collation (equal text is not the same bytes) is
  marked, so nothing reasons about its values as plain text. Views record the tables the server
  says they depend on.
- **The snapshot is reproducible**: the same schema gives the same file on any server (but for the
  server's version). It holds no object ids, and never a password.
- **Connecting** gives up after 10 seconds unless the URL sets `connect_timeout`.
- **Defaults and generated values**: a column with a default or `GENERATED BY DEFAULT AS IDENTITY`
  may be left out of an insert. `GENERATED ALWAYS` (identity or computed) cannot be written.
- **Triggers** are read from the catalog (timing, events, `UPDATE OF` columns); a trigger for
  several events counts once per event.
- CHECK constraints are not read as facts yet (§29): a constant write that one rejects is caught by
  the server, not by the compiler.

## 33. PostgreSQL: queries

`#Db = postgres("…");` compiles queries: everything that reads (§8, §9, §21, §27, `let`, `let rec`,
`Db.values`, exported fns). Writes, schema changes, triggers and `raw<T>(...)` are E0110 for a
PostgreSQL database until their forms exist. The output is one `.sql` file as for SQLite, with
`$1` placeholders (in the SQL, the `-- params:` line and the manifest).

A query means the same on both dialects: `tests/pg_diff.rs` compiles programs for both, runs them
on the same data and compares the rows. What follows is how, and where the two still differ.

**Types.** PostgreSQL types every expression, so each form has exactly the PostgreSQL type of its
YQL type: `i32` `integer`, `i64` `bigint`, `f64` `double precision`, `Decimal` `numeric`, `bool`
`boolean`, `String` and `String<N>` `text`, `Date` `date`, `Time` `time`, `DateTime` `timestamp`,
`DateTimeTz` `timestamptz`, `Bytes` `bytea`, `Uuid` `uuid`, `Json` `jsonb`.
- Literals are written with their type (`5::bigint`, `1.5::double precision`, `'x'::text`,
  `DATE '2024-02-29'`): a bare `5` would be `integer`, a bare `1.5` `numeric`, and a bare string has
  no type until its context gives it one.
- A string with a backslash is an escape string (`E'a\\b'`), which reads the same whatever
  `standard_conforming_strings` is.
- `sum` and `avg` are cast to their YQL type (the sum of `bigint`s is `numeric` in PostgreSQL). A
  sum that does not fit fails the statement.
- An enum column is read as its text (`CAST("mood" AS text)`): an enum is text in YQL, so it sorts,
  compares and concatenates as text, not in the order the type lists its labels. `==`, `!=` and
  `.in([...])` against literals compare with the column itself, so an index on it stays usable.
- The columns of a `let rec` are cast to their type in every part (PostgreSQL refuses `varchar(40)`
  in the base and `text` in the step).
- An `i32` column needs `i32` operands: `.track_id == 5i32`, as everywhere in YQL (§7 "Strictness").
  PostgreSQL schemas are mostly `integer`, so this shows more than on SQLite, where every integer
  column is `i64`. `smallint` is `i32` too; arithmetic between two `smallint` columns that leaves
  `smallint` fails the statement (convert one with `i64(...)`).

**`DateTimeTz`.** A moment in time. It compares, sorts, groups, and can be `min`/`max`ed, tested for
NULL, selected and bound as a parameter. `DateTime(t)` is its date and time in UTC, and
`DateTimeTz(d)` is the moment a `DateTime` names in UTC, whatever the session's time zone is. Date
methods and intervals work on `DateTime`: convert first. A statement on SQLite that uses the type
is E0603.

**Run-time checks.** The server enforces column types and the type of a bound parameter (each `$n`
is cast to its type at every use, which also fixes the type the application binds). What is left
is checked as on SQLite (§22), and fails the statement with a message that contains `yqlc: …`:
- a parameter of type `T` (not `T?`) bound to NULL;
- a `String<N>` parameter that is longer than N, an enum parameter that is not one of the values;
- a like pattern from a parameter with a `\` that escapes nothing;
- a date shifted outside the years 0001-9999.
PostgreSQL has no expression that raises an error, so a check is
`CASE WHEN <valid> THEN v WHEN CAST('yqlc: …' || left(timeofday(), 0) AS boolean) THEN v END`:
the text is not a boolean. The planner never computes it ahead of time (`timeofday()` is volatile).
- A value that reads no row (a parameter) is checked in a subquery of its own,
  `(SELECT CASE … END FROM (SELECT CAST($1 AS bigint) AS v) AS q)`, so the filter around it
  compares with one computed value and can search an index, under a generic plan too. PostgreSQL
  may run such a subquery before it is needed (it always does under a parallel plan). The whole
  check is inside it, so early or late it fails for an invalid value only; an invalid parameter may
  therefore fail a statement that would not have read it.
- A value of the current row (a shifted date column) is checked in place.
- Inside a grouped query nothing is bound in a subquery (PostgreSQL would not see the group key
  through it): a formula that needs its operand several times repeats it.
An installed function that raises (`yqlc_raise`) is planned as an option.
Integer overflow, a cast that does not fit and a too-large interval are errors of PostgreSQL itself
(`bigint out of range`), with its message.

**Same result as SQLite, by another form.**
- `/`, `//` and `%` give NULL for a zero divisor (`x / NULLIF(d, 0)`); PostgreSQL alone would fail.
  `//` rounds down, also for negative numbers.
- `i64(x)` of a fraction cuts it off (`trunc`); PostgreSQL's cast would round.
- `round(x, n)` of an `f64` rounds halves away from zero (through `numeric`); PostgreSQL's own
  rounds them to even and takes no digits.
- `+ months(n)` and `+ years(n)` keep the day of the month and let it overflow
  (`date"2024-01-31" + months(1)` is `2024-03-02`); PostgreSQL's own interval would stop at the
  month's last day.
- `now()` and `today()` are UTC, `now()` to the second.
- `.trim()` removes ASCII white space; `.substr` and `.repeat` take a negative count as 0;
  `.find` counts from 0; `.like`, `.find` and the three substring tests compare bytes
  (`COLLATE "C"`), also on a column whose collation ignores case.
- `String(x)` of a `Date`, `Time` or `DateTime` is the ISO text whatever `DateStyle` is, and of a
  `DateTimeTz` its UTC time followed by `+00`.
- `i64(text)`, `f64(text)`, `Decimal(text)` accept JSON number syntax only, `Uuid(text)` the
  hyphenated form only, as on SQLite; PostgreSQL's own input functions accept more.
- Set operations apply in the order written (PostgreSQL alone would apply `INTERSECT` first).
- NULLs sort last in both directions; a `.limit(n)` or `.offset(n)` from a negative parameter is 0.
- `d.format("…")` gives the same text for every specifier (`%W`, `%w` and `%j` included).

**Where the dialects differ.**
- **Text order and case.** Text sorts and compares by the collation of the column or database
  (often a language's rules); SQLite sorts by bytes unless a column says otherwise. `.lower()` and
  `.upper()` map the letters the database's locale knows; SQLite maps ASCII only.
- **`now()`** is the time the transaction started (the same in every statement of one transaction);
  on SQLite it is the time of the statement.
- **Text to dates.** `Date(text)`, `DateTime(text)` and `Time(text)` read `YYYY-MM-DD`,
  `YYYY-MM-DD HH:MM[:SS[.fff]]` (also with `T`), and for `Time` also `HH:MM[:SS[.fff]]`; the date
  must exist. SQLite also reads a few more forms (`2024-02-30` as March 1, a time alone as a time
  on 2000-01-01, `now`).
- **`Decimal`** is exact: `round(2.675d, 2)` is `2.68` (SQLite computes in floating point, lint
  `inexact_decimal`), a division keeps as many digits as PostgreSQL chooses, and `String(d)` keeps
  the scale (`2.50`).
- **`f64`**: `String(1.0)` is `1`, not `1.0`, and has as many digits as the session's
  `extra_float_digits` gives (all of them by default). NaN and infinity are values (SQLite turns
  NaN into NULL, which YQL reports as an error there). `f64("1e-400")` is NULL (SQLite: `0.0`), and
  `Decimal("1e400")` is that number (SQLite: NULL).
- **Fractions of a second** stay in a shifted `DateTime` (`t + days(1)`); SQLite drops them.
  `Time("23:59:60")` is the next second (SQLite: NULL).
- **A collation that ignores case** (a nondeterministic one) decides `==`, ordering and grouping
  on its column, as `NOCASE` does on SQLite. `.replace` on such a column is refused by PostgreSQL.
- **Dates** range over PostgreSQL's years; there is no year 0000, and `date"0000-01-01"` fails when
  the statement runs.
- **`Json`** is `jsonb`: a document is stored parsed (key order and white space are not kept).
- **Unordered results.** Without `.order_by`, rows come in whatever order each database chooses.
- The lints about index use (§13.3) describe SQLite's planner.

