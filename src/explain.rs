//! Long-form explanations for `yqlc explain CODE`. Every error code emitted anywhere in the
//! compiler must have an entry (enforced by a test below).

pub fn explain(code: &str) -> Option<&'static str> {
    Some(match code {
        "E0001" => "An invalid character was found in the source.\n\nYQL uses `&&`/`and` and `||`/`or` for logic. Parameters are not written with `$`; declare them as fn parameters.",
        "E0002" => "A string literal was not closed.\n\nWrong:  .where(.Name == \"AC/DC)\nRight:  .where(.Name == \"AC/DC\")",
        "E0003" => "A number literal has an invalid suffix.\n\nValid suffixes: `i32`, `i64`, `f64`, `d` (Decimal).\nExponents (`1e10`) and digit separators (`1_000`) are not supported.\n\nRight:  18i32   0.99d   2f64",
        "E0004" => "Unknown escape sequence in a string.\n\nSupported: \\n \\r \\t \\0 \\\\ \\\" \\'",
        "E0005" => "A block comment was not closed. Block comments nest, so every `/*` needs its own `*/`.",
        "E0006" => "A literal has invalid contents.\n\ndate\"2009-01-31\"   time\"13:05:00\"   datetime\"2009-01-31T13:05:00\"\nuuid\"0f8fad5b-d9cb-469f-a165-70867728950e\"\n\nDates must exist in the calendar (no 2023-02-29).\nLike patterns may only escape `%`, `_` and `\\` with a backslash.",
        "E0101" => "Syntax error: the parser expected something else here.\n\nEvery statement ends with `;`. Fired queries end with `!;`.",
        "E0102" => "`!` (fire) is in the wrong place.\n\nA query is fired once, at the very end of a statement:\n\n    Music.Track.where(.TrackId == 1).all_cols()!;\n\nAliases cannot be fired, and queries passed as arguments are not fired.",
        "E0104" => "Comparisons cannot be chained.\n\nWrong:  .where(1 < .TrackId < 10)\nRight:  .where(1 < .TrackId && .TrackId < 10)\n   or:  .where(.TrackId.between(2, 9))",
        "E0105" => "A statement has no effect.\n\nA query is a value; it does nothing until it is fired with `!`:\n\n    Music.Track.where(.TrackId == 1).all_cols()!;",
        "E0106" => "`as` names output columns and is only valid inside `.select(...)`.",
        "E0110" => "This feature is part of the YQL spec (docs/SPEC.md) but is not implemented yet.\n\nFor a `postgres(...)` database, queries compile; writes, schema changes, triggers and `raw<T>(...)` do not yet. The `mysql` and `tsql` dialects are planned.",
        "E0603" => "`DateTimeTz` is a moment in time (PostgreSQL's `timestamptz`). SQLite has no such type, so a statement that runs on SQLite cannot use one.\n\nOn SQLite use `DateTime`, a date and a time without a zone, and keep it in UTC.",
        "E0201" => "The database has no table with this name. Names are case-sensitive.",
        "E0202" => "The table has no column with this name. Names are case-sensitive, exactly as in the database.",
        "E0203" => "A name could not be found, or is used before it is defined.\n\nDatabases, aliases and other items must be defined above the line that uses them.",
        "E0204" => "A query combines tables from different databases. A query runs on exactly one database.",
        "E0205" => "A name is defined twice. Bindings are immutable; choose another name.",
        "E0206" => "This value or query has no such method or field.\n\nThere is no `.unwrap()`: handle NULL with `x ?? default` or `.is_some()`.",
        "E0207" => "Unknown dialect. Use sqlite(\"...\"), postgres(\"...\"), mysql(\"...\") or tsql(\"...\").",
        "E0208" => "Unknown or malformed type.\n\nValue types: i32 i64 f64 Decimal bool String String<N> Date Time DateTime Bytes Uuid Json, with `?` for nullable.\nQuery types: Query<Track> or Query<Music.Track> (not nullable).",
        "E0301" => "Mismatched types. YQL never converts implicitly, not even i64 to f64.\n\nWrong:  .where(.UnitPrice > 0.99)      -- Decimal vs f64\nRight:  .where(.UnitPrice > 0.99d)\n\nConvert explicitly with constructor functions: f64(x), i64(x), Decimal(x), String(x).",
        "E0302" => "A nullable value (`T?`) is used where a non-null `T` is required.\n\nIn SQL, NULL compared to anything is unknown, which silently drops rows. YQL makes you decide:\n\n    .where((.Composer ?? \"\") == \"AC/DC\")\n    .where(.Composer.is_some())\n\nComparing with `null` is never true; use `.is_null()` / `.is_some()`.",
        "E0303" => "A value may be longer than the column allows. `String<N>` columns hold at most N characters; a longer literal, or a string without a known limit, has to be cut explicitly:\n\n    M.Genre.where(.GenreId == 1).update({ Name: (.Name ++ \" (live)\").truncate(120) })!;",
        "E0304" => "A query has no `.where(...)`, so it touches every row. Say so explicitly:\n\n    Music.Track.all_rows().select(.Name)!;\n\nThis prevents accidents like deleting a whole table.",
        "E0305" => "A query has no `.select(...)`, so it returns every column. Say so explicitly:\n\n    Music.Track.where(.TrackId == 1).all_cols()!;\n\nor list the columns you need with `.select(.A, .B)`.",
        "E0306" => "A safety marker is redundant: `.all_rows()` with a `.where(...)`, or `.all_cols()` with a `.select(...)`. Remove it.",
        "E0308" => "A method or function was called with the wrong arguments: too few or too many, an unknown or repeated `name: value` argument, a positional argument after a named one, or a named argument where none are allowed.\n\nNamed arguments work in calls of your own fns (`f(id: 5, name: \"x\")`, in any order, after the positional ones) and in `.over(partition_by: …, order_by: …)`. Built-in functions and methods take positional arguments.",
        "E0309" => "`.all_rows()` must be called directly on the table:\n\n    Music.Track.all_rows().order_by(.Name).select(.Name)!;",
        "E0310" => "Query methods are in the wrong order.\n\nYQL requires methods in execution order: filters (`where`) first, then ordering, then row limits (`limit`, `offset`, `first`). Projection (`select`/`all_cols`) may come anywhere after the filters.",
        "E0311" => "A query method is applied twice. Combine the calls, e.g. `.order_by(.A, .B)`.",
        "E0312" => "A value of the wrong kind is used here, e.g. firing something that is not a query, or using a query where a value is expected.",
        "E0313" => "A literal or constant expression is out of range or invalid (integer overflow, NUL in a string, negative row count).",
        "E0314" => "A column (`.Col`) is used outside a query method. Columns only exist inside `.where(...)`, `.select(...)`, `.order_by(...)` and similar.",
        "E0315" => "Output columns need unique names. Computed columns are named with `as`:\n\n    .select(.Name, .Milliseconds // 1000 as secs)",
        "E0316" => "An operation is not defined for this type, e.g. `<` on bool, `//` on f64, or `++` on numbers.",
        "E0317" => "Division by a literal zero.",
        "E0318" => "`.in([])` with an empty list is always false.",
        "E0319" => "A conversion to the type the value already has. Remove it.",
        "E0320" => "A filter or ordering key does not depend on the row, so it is the same for every row.\n\nWrong:  .order_by(1)        -- in SQL this would mean \"the first column\"\nWrong:  .where(true)\nRight:  .order_by(.Name)    .where(.TrackId > 18)",
        "E0321" => "A `.where(...)` condition is always true, so it filters nothing. That would bypass the `.all_rows()` rule.\n\nWrong:  Music.Track.where(.TrackId == .TrackId).select(.Name)!;\nRight:  Music.Track.all_rows().select(.Name)!;",
        "E0322" => "Aliases that use aliases are nested too deeply. Flatten the chain.",
        "E0307" => "In a grouped query each output row is one group, so every column must be a `.group_by(...)` key or inside an aggregate.\n\nWrong:  M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, .Name)!;\nRight:  M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as n)!;\n\nThe same applies to a query that aggregates without `.group_by(...)` (it returns a single row).",
        "E0323" => "In a query over several tables, `.Col` is ambiguous. Qualify it as `.Table.Col`, or name the tables with a lambda:\n\n    M.Track.join(M.Album).select(.Track.Name, .Album.Title)!;\n    M.Track.join(M.Album).select((t, a) => (t.Name, a.Title))!;\n\nIf a table is joined twice, only lambdas can tell the two apart.",
        "E0324" => "After `.group_by(...)`, a `.where(...)` may refer to output columns by name, but this name is also a column of the table with a different meaning. Rename the output column with `as`.",
        "E0325" => "Aggregates (count, sum, avg, min, max) are only allowed in `.select(...)`, in a `.where(...)` after `.group_by(...)` (HAVING), and in `.order_by(...)` after `.group_by(...)`. They cannot be nested.",
        "E0326" => "A fn whose body ends in `!` is an exported prepared statement; it cannot be called from YQL. Put the reusable query in a fn without `!` and call it from both places.",
        "E0327" => "The declared return type of a fn does not match its body. For an exported fn, `-> Track?` means: at most one row (`.first()`) with exactly the columns of `Track`.",
        "E0328" => "Parameters of an exported fn are bound at run time, so they must be values (i64, String<N>, …), not queries.",
        "E0329" => "A lambda passed to a query method takes one parameter per table in the query, in order:\n\n    M.Track.join(M.Album).where((t, a) => a.Title == \"X\")",
        "E0330" => "Inlining aliases and fns made one statement larger than 100,000 expression nodes. This happens when an alias or fn uses a parameter several times and is nested, so its size doubles with each level. Restructure the expression.",
        "E0331" => "With `.distinct()`, ordering by a column that is not selected has no defined result: after duplicates are removed, rows with different values of that column may have been merged. Select the ordering key too.",
        "E0332" => "This combination of query methods and writes is not allowed. `.insert(...)` is called directly on a table; `.update(...)` / `.delete()` work on rows of one table chosen with `.where(...)` or `.all_rows()` (no joins, grouping, projection, ordering or limits). After a write only `.returning(...)` (and for inserts `.on_conflict(...)` with `.update(...)` / `.ignore()`) may follow.",
        "E0333" => "An insert must give a value for every NOT NULL column that has no default (an `INTEGER PRIMARY KEY` is filled in automatically).",
        "E0334" => "All records of a multi-row insert must set the same columns, because they become one `VALUES` list.",
        "E0335" => "`.on_conflict(cols)` must name exactly the columns of a primary key or unique constraint: only those can conflict.",
        "E0336" => "Views can be read but not written, unless an `instead of` trigger says what the write does (`let trigger name = view.instead_of_delete().run(old => { … })!;`). An update through a view must only set columns that one of its `instead of update` triggers handles; a write through a view cannot have `.returning(...)` (the database would return the values given to the view, not what the trigger stored), and an insert into a view cannot have `.on_conflict(...)`. A `let` is never writable. Otherwise write to the underlying table.",
        "E0358" => "An invalid trigger.\n\n  let trigger name = Db.Table.after_insert().when(new => cond).run(new => {\n    stmt!;\n  })!;\n\nThe timing is `before_`, `after_` or `instead_of_` with `insert`, `update` (which may list columns: `.after_update(.Name)`) or `delete`. The lambdas name the rows: `new` for an insert, `old` for a delete, `(old, new)` for an update. `before` and `after` triggers are on tables; `instead of` triggers are on views (not `let temp` views) and make the view writable for that event. The body holds at least one fired insert, update or delete on the same database, or `fail(\"message\")`, which makes the write that fired the trigger fail. It cannot read rows to nowhere, use `.returning(...)`, change the schema, or use a `let` (SQLite has no CTEs inside triggers). `old` is the row before the write (update, delete) and `new` the row after it (insert, update); in a `before insert` trigger the new row's id is not known yet. Tables named `old` or `new` cannot be used in a trigger.",
        "E0337" => "Generated columns (`GENERATED ALWAYS AS …`) are computed by the database and cannot be written.",
        "E0338" => "Invalid threshold or file directive. Use `#warn rows > 1000;` (a whole number of rows) or `#deny ratio > 0.5;` (a share of the table between 0 and 1). `#impact` and `#guards` may each be set once per file.",
        "E0339" => "A `match` arm can never be reached: its value is already matched by an earlier arm, or it comes after `_`.",
        "E0340" => "A `match` must cover every value. In SQL a value that matches no arm would silently become NULL, so YQL requires a `_ => …` arm (unless the arms cover `true` and `false`).",
        "E0341" => "A `let` has the same name as a table of its database. In SQL the CTE would hide the table, so choose another name.",
        "E0342" => "A recursive `let rec` must be `base.union_all(step)` (or `.union`), where the step refers to the `let rec` name exactly once, runs on the same database, returns columns that fit the base's, and does not group, aggregate or use `.distinct()`.",
        "E0343" => "The right side of a set operation cannot itself be a combined query. Combine left to right (`a.union(b).union(c)`), or name the inner combination with `let`.",
        "E0344" => "The subquery of `.in(...)` must return exactly one column: `.TrackId.in(M.Track.where(…).select(.TrackId))`.",
        "E0345" => "An aggregate inside a subquery must aggregate a column of that subquery. `max(a.AlbumId)` where `a` is the enclosing query's row would be computed by the enclosing query in SQL, silently turning it into an aggregate query.",
        "E0359" => "A text is used where a value of an enum is expected, and it is not one of the enum's values (or may not be).\n\n    type Status = enum(\"open\", \"closed\");\n    M.Ticket.insert({ status: \"opne\" })!;        -- error: not a value of Status\n    M.Ticket.where(.status == \"opne\").all_cols()!; -- error: the column never holds it\n\nA string that is only known when the statement runs is converted with the enum type's name, which gives NULL for any other text:\n\n    fn set_status(id: i64, s: String) = M.Ticket.where(.id == id).update({ status: Status(s) ?? \"open\" })!;",
        "E0360" => "A write of constant values breaks a CHECK constraint of the table, so the database would reject it when it runs. The constraint is read from the table's SQL (or from `@check(...)`).\n\n    M.create table Item { qty: i64 @check(.qty >= 0) }!;\n    M.Item.insert({ qty: -1 })!;   -- error: breaks CHECK (qty >= 0)\n\nOnly constraints the compiler reads completely, and values that are constants, are judged; anything else is left to the database.",
        "E0361" => "Two rows of one insert have the same value for a primary key or unique column, so the database would reject the insert.\n\nGive every row its own key, or say what a repeated key does with `.on_conflict(...)`.",
        "E0501" => "The schema of a database could not be read at compile time. For sqlite, the path is resolved relative to the .yql file and the file must exist; it is opened read-only.",
        "E0502" => "A column's declared type has no YQL equivalent (see docs/SPEC.md §7). Select other columns explicitly.",
        "E0346" => "A name is already taken: a table that already exists in the database (SQLite ignores letter case in names), a column defined twice, an index on columns that already have one.\n\n    Music.create table Genre { id: i64 @pk @auto }!;   -- Genre exists already\n\nTo change an existing table, use `.add_column(...)`, `.rename_column(...)` or `.drop_column(...)`.",
        "E0347" => "A column or table definition is invalid.\n\n    Music.create table Tag {\n        id:    i64 @pk @auto,             -- the database fills it in\n        name:  String<40> @unique,\n        owner: i64? @ref(Music.Customer.CustomerId) @on_delete(set_null),\n        added: DateTime = now(),\n        @index(owner),\n    }!;\n\nColumn attributes: `@pk`, `@auto` (an `i64 @pk`), `@unique`, `@ref(Db.Table.Col)` (a primary key or unique column), `@on_delete(...)` / `@on_update(...)` (`cascade`, `restrict`, `set_null`, `no_action`). Table attributes: `@pk(a, b)`, `@unique(a, b)`, `@index(a, b)`.\nDefaults are constants of the column's type, or `now()` (DateTime) / `today()` (Date).\nSQLite cannot add a primary-key or unique column to an existing table, nor a NOT NULL column without a default, and it has no 32-bit integer columns (use `i64`).",
        "E0348" => "A column or table cannot be dropped (or a table truncated) because something depends on it: it is (part of) the primary key, a unique key, an index or a foreign key, or it is the table's only column; or other tables refer to it, so their rows would point at rows that no longer exist. Remove what depends on it first. A table can be truncated after the tables that refer to it were truncated earlier in the file, or when their references delete along (`@on_delete(cascade)` / `set_null`).",
        "E0350" => "A `let` or a view was checked against a table that a later schema change in the same file altered (a renamed or dropped column, a dropped table). Its SQL would still use the old shape.\n\n    let g = Music.Genre.all_rows().select(.Name);\n    Music.Genre.rename_column(.Name, \"Title\")!;\n    g.all_rows().all_cols()!;          -- E0350\n\nDefine the `let` after the change. For a view, run the schema changes first: the view's new columns are then read from the database.",
        "E0351" => "Window functions (`row_number().over(...)`, `sum(x).over(...)` …) are only allowed in `.select(...)` and `.order_by(...)`: SQL computes them after filtering and grouping. To filter on one, select it, name the query with `let`, and filter that:\n\n    let ranked = Music.Track.all_rows()\n        .select(.Name, .AlbumId, row_number().over(partition_by: .AlbumId, order_by: .Milliseconds.desc()) as rn);\n    ranked.where(.rn <= 3).select(.Name, .AlbumId)!;",
        "E0352" => "`.over(...)` belongs to a window function or an aggregate, and a window function needs `.over(...)`.\n\nWindow functions: row_number, rank, dense_rank, percent_rank, cume_dist, ntile, lag, lead, first_value. Aggregates (count, sum, avg, min, max) with `.over(...)` are computed per window instead of collapsing the rows.\n\n    row_number().over(order_by: .Milliseconds.desc())",
        "E0353" => "Invalid window. `.over(...)` takes the named arguments `partition_by:` and `order_by:` (each one key or a list `[.A, .B]`), each at most once. Every window function except the aggregates needs `order_by:`, because without an order which row comes first is arbitrary. `preceding:` and `following:` take a non-negative integer literal or `unbounded`, need `order_by:`, and work only with aggregates and `first_value`.\n\n    rank().over(partition_by: .AlbumId, order_by: [.Milliseconds.desc(), .TrackId])",
        "E0354" => "Intervals (`days(n)`, `hours(n)`, `minutes(n)`, `seconds(n)`, `months(n)`, `years(n)`) are not values: they can only be added to or subtracted from a `Date` or `DateTime`, written after it. A `Date` takes days, months and years; convert it with `DateTime(x)` for hours and smaller.\n\n    .InvoiceDate + days(30)\n    now() - hours(2)",
        "E0355" => "A query used as a value must return at most one row. SQLite takes the first row of a scalar subquery and silently drops the rest, so yqlc only accepts queries that cannot return more: an aggregate without `.group_by(...)` (exactly one row), `.first()` or `.limit(1)`, or a `.where(...)` that fixes every column of the table's primary key or of a unique index with `==`. Without a row the value is NULL, so its type is `T?` (except for an aggregate).\n\n    Music.Invoice.all_rows().select((i) => (i.InvoiceId, Music.Customer.where(.CustomerId == i.CustomerId).select(.Email) as email))",
        "E0356" => "A `let` inside a fn becomes a CTE: one query computed once for the whole statement. It cannot use a query argument that refers to the rows of the query the fn is called under (a correlated subquery). Use `alias` there: an alias is substituted where it is used, so it can depend on the row.",
        "E0357" => "`raw<T>(\"…\", args…)` takes its SQL as a string literal, so nothing built at run time can reach it, and the text must be one SQL expression: no `;`, comments or parameter markers (`?`, `:x`, `@x`, `$x`, `#x`), balanced parentheses and quotes, no `select` or `values`, and calls only to deterministic scalar functions of SQLite (`abs`, `instr`, `round`, `strftime`, `json_extract`, …): an aggregate or window function would change the query around it without yqlc knowing, and a function like `random()` would be computed once for the whole statement. Values enter only through `{}` slots, each taking a YQL expression; `{{` and `}}` are literal braces. The result is checked at run time to be a `T`.\n\n    raw<f64>(\"sqrt({})\", f64(.Milliseconds))\n    raw<bool>(\"{} GLOB 'A*'\", .Name)",
        "E0209" => "`use \"path\";` reads another .yql file, relative to the importing file. The file must exist, and files cannot import each other in a cycle. A file imported twice (directly or through other files) is read once.",
        "E0210" => "A file imported with `use` provides definitions: database declarations, `alias`, `let`, `type` and `fn` items. Statements (`…!;`), transactions, `let view` / `let temp`, thresholds and file-wide attributes would run or apply in every file that imports it, so they belong in the main file. Item attributes such as `#allow(lint, \"reason\")` before a definition are kept.",
        "E0349" => "Schema changes (`create table`, `.add_column(...)`, `.drop()` …) are statements of the script. They cannot be the body of an exported fn, which the application runs many times as a prepared statement, and they cannot be used as values.",
        "E0504" => "SQLite rejected a schema change. yqlc copies the database's schema (without any rows) into memory and runs the file's schema changes there, in order, so mistakes that only SQLite knows about (a view or trigger using a dropped column, a duplicate index name, …) are found at compile time. The database itself is never changed.",
        "E0503" => "`.join(T)` without a condition uses the foreign key between T and the query. There must be exactly one; otherwise give the condition:\n\n    M.Employee.join(M.Employee, (e, m) => e.ReportsTo == m.EmployeeId)",
        "E0999" => "Internal compiler error: a statement produced neither SQL nor an error. This is a bug in yqlc; please report it with the source file.",
        "E0701" => "`#allow(lint, \"reason\")` requires a reason. Reasons are recorded so reviewers can audit silenced lints.",
        "E0702" => "Unknown lint name in an attribute. The lints are listed in docs/SPEC.md §13.3.",
        "E0703" => "A lint attribute without `;` applies to the next item, but no item follows. End it with `;` to apply it to the whole file. Inside a trigger body or a `tx` block, an attribute applies to the whole trigger or block, so it has no `;` there.",
        _ => return None,
    })
}

/// The explanation of a lint, for `yqlc explain <lint>`.
pub fn explain_lint(name: &str) -> Option<String> {
    use crate::diag::{Level, Lint};
    let lint = Lint::from_name(name)?;
    let level = match lint.default_level() {
        Level::Allow => "allow",
        Level::Warn => "warn (warnings fail the build unless --allow-warnings)",
        Level::Deny => "deny",
        Level::Pedantic => "off; enabled by `#pedantic;` or --pedantic",
    };
    let strict = match lint.strict_level() {
        Level::Deny => "deny (an error, also with --allow-warnings)",
        Level::Warn => "warn",
        Level::Allow | Level::Pedantic => "off",
    };
    let mut s = format!("Lint `{name}`, default level: {level}; under `--strict` / `#strict;`: {strict}.\n\nFires on {}.", lint.description());
    s.push_str(&format!("\n\nChange its level with `#allow({name}, \"<reason>\")` before an item, or file-wide with `#allow({name}, \"<reason>\");`, `#warn({name});` or `#deny({name});`."));
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_lint_is_emitted() {
        let sources = [include_str!("check/mod.rs"), include_str!("check/query.rs"), include_str!("check/scalar.rs"), include_str!("check/ddl.rs"), include_str!("check/funcs.rs"), include_str!("check/lints.rs"), include_str!("check/triggers.rs"), include_str!("check/constraints.rs"), include_str!("lib.rs")].concat();
        for l in crate::diag::ALL_LINTS {
            // `impact` is reported by the threshold check, not as a lint diagnostic
            let emitted = *l == crate::diag::Lint::Impact || sources.contains(&format!("Lint::{l:?},")) || sources.contains(&format!("Lint::{l:?})"));
            assert!(emitted, "lint `{}` is never emitted", l.name());
            assert!(explain_lint(l.name()).is_some());
        }
    }

    #[test]
    fn every_emitted_code_is_explained() {
        let sources = [include_str!("tokenizer.rs"), include_str!("parser.rs"), include_str!("check/mod.rs"), include_str!("check/query.rs"), include_str!("check/scalar.rs"), include_str!("check/ddl.rs"), include_str!("check/funcs.rs"), include_str!("check/lints.rs"), include_str!("check/triggers.rs"), include_str!("check/constraints.rs"), include_str!("lib.rs")];
        let mut missing = Vec::new();
        for src in sources {
            let mut rest = src;
            while let Some(i) = rest.find("\"E0") {
                let code = &rest[i + 1..(i + 6).min(rest.len())];
                if code.len() == 5 && code[1..].bytes().all(|b| b.is_ascii_digit()) && explain(code).is_none() {
                    missing.push(code.to_string());
                }
                rest = &rest[i + 3..];
            }
        }
        assert!(missing.is_empty(), "codes without explanation: {missing:?}");
    }
}
