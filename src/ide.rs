//! Editor features for the language server: completion and hover. They work on the tokens of
//! the (possibly unfinished) source text plus the introspected schemas, so they keep working
//! while the code does not compile.
use crate::ast::ItemKind;
use crate::diag::Span;
use crate::schema::{Schema, Table};
use crate::tokenizer::{Token, TokenType as T, tokenize_str};

/// What the file declares: databases (with their schemas, when they could be read), aliases,
/// fns and lets.
#[derive(Default)]
pub struct Ctx {
    /// Namespaces of `use "x" as ns;` (and the ones inside them, `ns.inner`); the definitions of
    /// such a file are listed under their full names (`ns.long`, `ns.Music`).
    pub namespaces: Vec<String>,
    pub dbs: Vec<DbInfo>,
    pub aliases: Vec<(String, String)>,
    /// name, signature text, doc comment
    pub fns: Vec<(String, String, Option<String>)>,
    pub lets: Vec<(String, String)>,
}

pub struct DbInfo {
    pub name: String,
    pub dialect: String,
    pub conn: String,
    pub schema: Option<Schema>,
}

impl Ctx {
    /// Reads the declarations of `src`; `load` gives the schema of a `(dialect, conn)`. Files it
    /// imports with `use` are not read (see `with_imports`).
    pub fn new(src: &str, load: &mut dyn FnMut(&str, &str) -> Option<Schema>) -> Ctx {
        let mut ctx = Ctx::default();
        ctx.read(src, None, std::path::Path::new(""), &mut Vec::new(), load);
        ctx
    }

    /// As `new`, and also reads the files `src` imports with `use` (paths relative to `dir`, the
    /// directory of the file), with their definitions under their namespaces. `conn` paths of
    /// databases in them are given to `load` relative to `dir`, like the main file's.
    pub fn with_imports(src: &str, dir: &std::path::Path, load: &mut dyn FnMut(&str, &str) -> Option<Schema>) -> Ctx {
        let mut ctx = Ctx::default();
        ctx.read(src, Some(dir), std::path::Path::new(""), &mut Vec::new(), load);
        ctx
    }

    /// The declarations of one file. `dir`: where to read its imports from (None: do not);
    /// `rel`: its directory relative to the main file's, for database paths; `seen`: the files
    /// on the import path, against cycles.
    fn read(&mut self, src: &str, dir: Option<&std::path::Path>, rel: &std::path::Path, seen: &mut Vec<std::path::PathBuf>, load: &mut dyn FnMut(&str, &str) -> Option<Schema>) {
        let lexed = tokenize_str(src);
        let (prog, _) = crate::parser::parse(&lexed.tokens, Vec::new(), lexed.docs.clone());
        let text = |s: &Span| src.get(s.clone()).unwrap_or("").to_string();
        let ctx = self;
        for item in &prog.items {
            match &item.kind {
                ItemKind::Use { path, alias, .. } => {
                    let Some(dir) = dir else { continue };
                    let file = crate::normalize(&dir.join(path));
                    if seen.contains(&file) {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(&file) else { continue };
                    let sub_rel = crate::normalize(&rel.join(path)).parent().map(std::path::Path::to_path_buf).unwrap_or_default();
                    let mut inner = Ctx::default();
                    seen.push(file.clone());
                    inner.read(&text, file.parent(), &sub_rel, seen, load);
                    seen.pop();
                    let p = |n: &str| alias.as_ref().map_or_else(|| n.to_string(), |a| format!("{}.{n}", a.name));
                    if let Some(a) = alias {
                        ctx.namespaces.push(a.name.clone());
                    }
                    ctx.namespaces.extend(inner.namespaces.iter().map(|n| p(n)));
                    ctx.dbs.extend(inner.dbs.into_iter().map(|d| DbInfo { name: p(&d.name), ..d }));
                    ctx.aliases.extend(inner.aliases.into_iter().map(|(n, v)| (p(&n), v)));
                    ctx.lets.extend(inner.lets.into_iter().map(|(n, v)| (p(&n), v)));
                    ctx.fns.extend(inner.fns.into_iter().map(|(n, s, d)| (p(&n), s, d)));
                }
                ItemKind::Db { name, dialect, conn, .. } if dialect.name == "sqlite" && !std::path::Path::new(conn).is_absolute() && conn != ":memory:" && !rel.as_os_str().is_empty() => {
                    // relative to the main file, as the compiler reads it
                    let conn = rel.join(conn).display().to_string();
                    let schema = load(&dialect.name, &conn);
                    ctx.dbs.push(DbInfo { name: name.name.clone(), dialect: dialect.name.clone(), conn, schema });
                }
                ItemKind::Db { name, dialect, conn, .. } => {
                    let schema = load(&dialect.name, conn);
                    ctx.dbs.push(DbInfo { name: name.name.clone(), dialect: dialect.name.clone(), conn: conn.clone(), schema });
                }
                ItemKind::Alias { name, value } => ctx.aliases.push((name.name.clone(), text(&value.span))),
                ItemKind::Let { name, value, rec, .. } => ctx.lets.push((name.name.clone(), format!("let {}{} = {}", if *rec { "rec " } else { "" }, name.name, text(&value.span)))),
                // schema changes of the file, in order
                ItemKind::Fire { expr, .. } | ItemKind::Bare { expr } => ctx.follow(expr),
                ItemKind::Tx { stmts, .. } => stmts.iter().for_each(|(e, _)| ctx.follow(e)),
                ItemKind::Fn(def) => {
                    let sig_end = def.ret.as_ref().map_or_else(|| def.params.last().map_or(def.name.span.end, |p| p.ty.span.end + 1), |r| r.span.end);
                    let sig = format!("fn {}", src.get(def.name.span.start..sig_end).unwrap_or(&def.name.name));
                    ctx.fns.push((def.name.name.clone(), sig, def.doc.clone()));
                }
                _ => {}
            }
        }
    }

    /// `ns.name` (and `ns.inner.name`, `ns.Db`) as one name token, so the rest of completion and
    /// hover look names up as the compiler names them. The name touching `keep` (the cursor) is
    /// left alone: it is being typed.
    fn merge_namespaces(&self, toks: &mut Vec<Token>, keep: Option<usize>) {
        if self.namespaces.is_empty() {
            return;
        }
        let mut i = 0;
        while i + 2 < toks.len() {
            let merge = toks[i].token_type == T::Identifier
                && self.namespaces.contains(&toks[i].value)
                && toks[i + 1].token_type == T::Dot
                && toks[i + 2].is_name()
                && keep.is_none_or(|k| toks[i + 2].span.end != k)
                && (i == 0 || toks[i - 1].token_type != T::Dot);
            if merge {
                let name = toks.remove(i + 2);
                toks.remove(i + 1);
                let t = &mut toks[i];
                t.value = format!("{}.{}", t.value, name.value);
                t.span = t.span.start..name.span.end;
                t.token_type = T::Identifier;
                // a namespace inside it may follow: `ns.inner.name`
                continue;
            }
            i += 1;
        }
    }

    /// Applies a schema change of the file (`create table`, `.add_column(...)`, `.drop()`) to the
    /// schemas, so later completions see it.
    fn follow(&mut self, e: &crate::ast::Expr) {
        use crate::ast::ExprKind;
        // the `Db.Table` a method chain starts with
        fn source(e: &crate::ast::Expr) -> Option<(&str, &str)> {
            match &e.kind {
                ExprKind::Member { recv, name } => match &recv.kind {
                    ExprKind::Name(db) => Some((&db.name, &name.name)),
                    _ => None,
                },
                ExprKind::Method { recv, .. } | ExprKind::AddColumn { recv, .. } => source(recv),
                _ => None,
            }
        }
        let (db, change) = match &e.kind {
            ExprKind::CreateTable(ct) => match &ct.db.kind {
                ExprKind::Name(db) => (db.name.as_str(), e),
                _ => return,
            },
            ExprKind::AddColumn { .. } | ExprKind::Method { .. } => match source(e) {
                Some((db, _)) => (db, e),
                None => return,
            },
            _ => return,
        };
        let Some(schema) = self.dbs.iter_mut().find(|d| d.name == db).and_then(|d| d.schema.as_mut()) else { return };
        match &change.kind {
            ExprKind::CreateTable(ct) => {
                schema.tables.retain(|t| t.name != ct.name.name);
                schema.tables.push(defined_table(ct));
            }
            ExprKind::AddColumn { col, .. } => {
                let Some((_, table)) = source(change) else { return };
                let defined = defined_table(&crate::ast::CreateTable { db: change.clone(), name: col.name.clone(), columns: vec![(**col).clone()], attrs: Vec::new(), head_span: 0..0 });
                if let Some(t) = schema.tables.iter_mut().find(|t| t.name == table) {
                    t.columns.extend(defined.columns);
                }
            }
            ExprKind::Method { name, .. } if name.name == "drop" => {
                if let Some((_, table)) = source(change) {
                    schema.tables.retain(|t| t.name != table);
                }
            }
            _ => {}
        }
    }

    fn db(&self, name: &str) -> Option<&DbInfo> {
        self.dbs.iter().find(|d| d.name == name)
    }

    fn table(&self, db: &str, table: &str) -> Option<&Table> {
        self.db(db)?.schema.as_ref()?.table(table)
    }
}

/// The table a `create table` defines, for completion and hover.
fn defined_table(ct: &crate::ast::CreateTable) -> Table {
    use crate::ast::TypeArg;
    use crate::types::{Base, Ty};
    let columns = ct
        .columns
        .iter()
        .map(|c| {
            let base = match (c.ty.path[0].name.as_str(), c.ty.args.first()) {
                ("i32", _) => Base::I32,
                ("i64", _) => Base::I64,
                ("f64", _) => Base::F64,
                ("Decimal", _) => Base::Decimal,
                ("bool", _) => Base::Bool,
                ("String", Some(TypeArg::Num(n, _))) => Base::Str(Some(*n)),
                ("String", _) => Base::Str(None),
                ("Date", _) => Base::Date,
                ("Time", _) => Base::Time,
                ("DateTime", _) => Base::DateTime,
                ("DateTimeTz", _) => Base::DateTimeTz,
                ("Bytes", _) => Base::Bytes,
                ("Uuid", _) => Base::Uuid,
                ("Json", _) => Base::Json,
                (other, _) => Base::Unmappable(other.to_string()),
            };
            let pk = c.attrs.iter().any(|a| a.name.name == "pk");
            crate::schema::Column { name: c.name.name.clone(), ty: Ty { base, nullable: c.ty.nullable }, decl: String::new(), pk, has_default: c.default.is_some(), generated: false, rowid_alias: false, format_checked: false, length_checked: false, type_checked: false, collation: "BINARY".into(), range: None }
        })
        .collect();
    Table { name: ct.name.name.clone(), columns, ..Default::default() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    Database,
    Table,
    Column,
    Method,
    Function,
    Type,
    Alias,
    Lint,
    Directive,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub kind: Kind,
    pub detail: String,
    pub doc: Option<String>,
    /// A snippet with `$1` placeholders, when the item takes arguments.
    pub snippet: Option<String>,
}

fn item(label: &str, kind: Kind, detail: impl Into<String>) -> Item {
    Item { label: label.to_string(), kind, detail: detail.into(), doc: None, snippet: None }
}

/// (name, signature, what it does, snippet)
const QUERY_METHODS: &[(&str, &str, &str, &str)] = &[
    ("where", "where(condition)", "Keeps the rows where the condition is true. After `group_by` it filters groups (HAVING) and may use select aliases.", "where(${1})"),
    ("select", "select(expr [as name], …)", "Chooses the output columns. Name computed columns with `as`.", "select(${1})"),
    ("all_rows", "all_rows()", "Safety marker: this statement reads or changes **every row** (no `where`). Must come right after the table.", "all_rows()"),
    ("all_cols", "all_cols()", "Safety marker: return **every column** (SELECT *), instead of `.select(...)`.", "all_cols()"),
    ("order_by", "order_by(key, …)", "Sorts the rows. Use `.Col.desc()` for descending order.", "order_by(${1})"),
    ("limit", "limit(n)", "Returns at most n rows. Does not count as a filter for `.all_rows()`.", "limit(${1})"),
    ("offset", "offset(n)", "Skips the first n rows.", "offset(${1})"),
    ("distinct", "distinct()", "Removes duplicate rows.", "distinct()"),
    ("first", "first()", "At most one row (LIMIT 1). Exported, the result type ends in `?`.", "first()"),
    ("group_by", "group_by(key, …)", "One output row per group; the select may only use grouped keys and aggregates.", "group_by(${1})"),
    ("join", "join(Db.Table [, (a, b) => condition])", "Inner join. Without a condition the foreign key is used.", "join(${1})"),
    ("left_join", "left_join(Db.Table [, (a, b) => condition])", "Left join: the columns of the joined table become nullable.", "left_join(${1})"),
    ("right_join", "right_join(Db.Table [, (a, b) => condition])", "Right join: the columns of the left side become nullable.", "right_join(${1})"),
    ("full_join", "full_join(Db.Table [, (a, b) => condition])", "Full join: the columns of both sides become nullable.", "full_join(${1})"),
    ("cross_join", "cross_join(Db.Table)", "Every pair of rows. Denied by default (`cross_join` lint).", "cross_join(${1})"),
    ("insert", "insert({ Col: value, … } | [records] | query)", "Inserts one record, a list of records, or the rows of a query.", "insert({ ${1} })"),
    ("update", "update({ Col: value, … })", "Updates the matching rows. Values may use the row's columns.", "update({ ${1} })"),
    ("delete", "delete()", "Deletes the matching rows.", "delete()"),
    ("returning", "returning(expr, …)", "Returns columns of the written rows.", "returning(${1})"),
    ("on_conflict", "on_conflict(.Col, …)", "Upsert: what to do when the insert hits a unique key. Follow it with `.update({...})` or `.ignore()`.", "on_conflict(${1})"),
    ("ignore", "ignore()", "On a conflict, skip the row.", "ignore()"),
    ("union", "union(query)", "Rows of both queries, without duplicates.", "union(${1})"),
    ("union_all", "union_all(query)", "Rows of both queries, with duplicates.", "union_all(${1})"),
    ("intersect", "intersect(query)", "Rows in both queries.", "intersect(${1})"),
    ("except", "except(query)", "Rows of this query that are not in the other.", "except(${1})"),
    ("exists", "exists()", "`true` if the query has any row. Use it inside a condition.", "exists()"),
    ("add_column", "add_column(name: T @attr = default)", "Adds a column to the table. A NOT NULL column needs a default.", "add_column(${1:name}: ${2:T})"),
    ("rename_column", "rename_column(.Old, \"New\")", "Renames a column; indexes, foreign keys and views follow.", "rename_column(.${1}, \"${2}\")"),
    ("rename", "rename(\"New\")", "Renames the table; foreign keys and views that use it follow.", "rename(\"${1}\")"),
    ("drop_column", "drop_column(.Col)", "Removes a column and its data. Not allowed for keys, indexed columns and foreign keys.", "drop_column(.${1})"),
    ("add_index", "add_index(.A, .B, …, name: \"idx\")", "Adds an index on the columns, named `Table_A_B_idx` unless `name:` is given.", "add_index(.${1})"),
    ("drop", "drop()", "Drops the table with all its rows. Needs `.all_rows()` before it.", "drop()"),
    ("truncate", "truncate()", "Deletes every row, keeping the table. Needs `.all_rows()` before it.", "truncate()"),
];

const SCALAR_METHODS: &[(&str, &str, &str, &str)] = &[
    ("is_null", "is_null() -> bool", "`true` if the value is NULL.", "is_null()"),
    ("is_some", "is_some() -> bool", "`true` if the value is not NULL.", "is_some()"),
    ("is", "is(y) -> bool", "`x == y` where NULL equals NULL (`IS`); never NULL.", "is(${1})"),
    ("is_not", "is_not(y) -> bool", "`x != y` where NULL equals NULL (`IS NOT`); never NULL.", "is_not(${1})"),
    ("map", "map(v => f(v)) -> T?", "On a nullable value: NULL when it is NULL, else `f` of it.", "map(${1:v} => ${2})"),
    ("len", "len() -> i64", "The number of characters.", "len()"),
    ("lower", "lower() -> String", "Lowercase. On SQLite only ASCII letters change (`ascii_case_mapping`).", "lower()"),
    ("upper", "upper() -> String", "Uppercase. On SQLite only ASCII letters change (`ascii_case_mapping`).", "upper()"),
    ("trim", "trim() -> String", "Removes leading and trailing spaces.", "trim()"),
    ("replace", "replace(from, to) -> String", "Every `from` in the text becomes `to`. An empty `from` changes nothing.", "replace(${1}, ${2})"),
    ("find", "find(s) -> i64?", "The position of the first `s` in the text, counting from 0; NULL when it is not there.", "find(${1})"),
    ("contains", "contains(s) -> bool", "`true` if the text contains `s`. Wildcards in `s` are matched literally.", "contains(${1})"),
    ("starts_with", "starts_with(s) -> bool", "`true` if the text starts with `s`.", "starts_with(${1})"),
    ("ends_with", "ends_with(s) -> bool", "`true` if the text ends with `s`.", "ends_with(${1})"),
    ("like", "like(\"pattern\") -> bool", "SQL LIKE with a literal pattern: `%` any text, `_` one character.", "like(\"${1}\")"),
    ("truncate", "truncate(n) -> String<n>", "Cuts the text to at most n characters.", "truncate(${1})"),
    ("in", "in([a, b, …] | query) -> bool", "`true` if the value is in the list, or in the one-column query.", "in([${1}])"),
    ("between", "between(lo, hi) -> bool", "`lo <= x && x <= hi`.", "between(${1}, ${2})"),
    ("year", "year() -> i32", "The year of a `Date` or `DateTime`.", "year()"),
    ("month", "month() -> i32", "The month (1-12) of a `Date` or `DateTime`.", "month()"),
    ("day", "day() -> i32", "The day of the month of a `Date` or `DateTime`.", "day()"),
    ("weekday", "weekday() -> i32", "The day of the week of a `Date` or `DateTime`: 0 is Sunday, 6 Saturday.", "weekday()"),
    ("format", "format(\"%Y-%m\") -> String", "The date or time as text. Specifiers: `%Y %m %d %H %M %S %f %j %w %W %%` (`Time`: `%H %M %S %f %%`).", "format(\"${1:%Y-%m-%d}\")"),
    ("hour", "hour() -> i32", "The hour (0-23) of a `Time` or `DateTime`.", "hour()"),
    ("minute", "minute() -> i32", "The minute of a `Time` or `DateTime`.", "minute()"),
    ("second", "second() -> i32", "The whole seconds of a `Time` or `DateTime`.", "second()"),
    ("date", "date() -> Date", "The date part of a `DateTime`.", "date()"),
    ("diff_days", "diff_days(other) -> i64", "Whole days from `other` to this date, truncated toward zero.", "diff_days(${1})"),
    ("diff_seconds", "diff_seconds(other) -> i64", "Whole seconds from `other` to this time or datetime, truncated toward zero.", "diff_seconds(${1})"),
    ("substr", "substr(start, len) -> String<len>", "The `len` characters from position `start`, counting from 0.", "substr(${1:0}, ${2})"),
    ("repeat", "repeat(k) -> String<N*k>", "The text `k` times.", "repeat(${1})"),
    ("over", "over(partition_by: keys, order_by: keys, preceding: n, following: n)", "Computes a window function or aggregate over related rows. `preceding:` / `following:` limit an aggregate or `first_value` to rows around the current one (`unbounded`: all). Only in `.select(...)` and `.order_by(...)`.", "over(order_by: ${1})"),
    ("desc", "desc()", "In `order_by`: descending order.", "desc()"),
    ("asc", "asc()", "In `order_by`: ascending order (the default).", "asc()"),
];

const FUNCTIONS: &[(&str, &str, &str, &str)] = &[
    ("count", "count() | count(x) -> i64", "`count()` counts rows; `count(x)` counts non-NULL values of x.", "count(${1})"),
    ("sum", "sum(x)", "Sum of a number column.", "sum(${1})"),
    ("avg", "avg(x)", "Average; `f64` for integer and float columns.", "avg(${1})"),
    ("count_distinct", "count_distinct(x) -> i64", "Counts the different non-NULL values of x (`COUNT(DISTINCT x)`).", "count_distinct(${1})"),
    ("sum_distinct", "sum_distinct(x)", "Sum of the different values of x (`SUM(DISTINCT x)`).", "sum_distinct(${1})"),
    ("avg_distinct", "avg_distinct(x)", "Average of the different values of x (`AVG(DISTINCT x)`).", "avg_distinct(${1})"),
    ("min", "min(x)", "Smallest value.", "min(${1})"),
    ("max", "max(x)", "Largest value.", "max(${1})"),
    ("abs", "abs(x)", "Absolute value.", "abs(${1})"),
    ("i32", "i32(x) -> i32", "Converts to `i32`.", "i32(${1})"),
    ("i64", "i64(x) -> i64", "Converts to `i64` (rounds toward zero).", "i64(${1})"),
    ("f64", "f64(x) -> f64", "Converts to `f64`.", "f64(${1})"),
    ("Decimal", "Decimal(x) -> Decimal", "Converts to `Decimal`.", "Decimal(${1})"),
    ("String", "String(x) -> String", "Converts to text.", "String(${1})"),
    ("bool", "bool(x) -> bool", "An integer as a `bool`: 0 is false, anything else true.", "bool(${1})"),
    ("Bytes", "Bytes(text) -> Bytes", "The UTF-8 bytes of a text.", "Bytes(${1})"),
    ("Uuid", "Uuid(text) -> Uuid?", "A UUID read from text (lowercased), or NULL if the text is not one.", "Uuid(${1})"),
    ("Json", "Json(text) -> Json?", "A JSON document read from text, or NULL if the text is not valid JSON.", "Json(${1})"),
    ("Date", "Date(x) -> Date", "The date of a `DateTime`, or a `Date?` parsed from text.", "Date(${1})"),
    ("DateTime", "DateTime(x) -> DateTime", "Midnight of a `Date`, or a `DateTime?` parsed from text.", "DateTime(${1})"),
    ("DateTimeTz", "DateTimeTz(x) -> DateTimeTz", "The moment a `DateTime` names in UTC (PostgreSQL only). `DateTime(t)` gives a moment's date and time in UTC.", "DateTimeTz(${1})"),
    ("Time", "Time(x) -> Time", "The time of a `DateTime`, or a `Time?` parsed from text.", "Time(${1})"),
    ("now", "now() -> DateTime", "The current date and time (UTC), the same within one statement.", "now()"),
    ("today", "today() -> Date", "The current date (UTC).", "today()"),
    ("days", "days(n)", "An interval to add to or subtract from a date: `.InvoiceDate + days(30)`.", "days(${1})"),
    ("hours", "hours(n)", "An interval for a `DateTime`: `x + hours(2)`.", "hours(${1})"),
    ("minutes", "minutes(n)", "An interval for a `DateTime`: `x + minutes(15)`.", "minutes(${1})"),
    ("seconds", "seconds(n)", "An interval for a `DateTime`: `x + seconds(30)`.", "seconds(${1})"),
    ("months", "months(n)", "An interval to add to or subtract from a date. On SQLite the day overflows (Jan 31 + 1 month = Mar 2 or 3).", "months(${1})"),
    ("years", "years(n)", "An interval to add to or subtract from a date.", "years(${1})"),
    ("ceil", "ceil(x)", "Rounds an `f64` or `Decimal` up to a whole number.", "ceil(${1})"),
    ("floor", "floor(x)", "Rounds an `f64` or `Decimal` down to a whole number.", "floor(${1})"),
    ("round", "round(x, digits)", "Rounds an `f64` or `Decimal` to `digits` decimals (0-15, default 0), halves away from zero.", "round(${1}, ${2:2})"),
    ("greatest", "greatest(a, b, …)", "The largest of the values.", "greatest(${1}, ${2})"),
    ("least", "least(a, b, …)", "The smallest of the values.", "least(${1}, ${2})"),
    ("row_number", "row_number().over(…) -> i64", "Window function: 1, 2, 3 … in window order.", "row_number().over(order_by: ${1})"),
    ("rank", "rank().over(…) -> i64", "Window function: rank with gaps after ties (1, 1, 3).", "rank().over(order_by: ${1})"),
    ("dense_rank", "dense_rank().over(…) -> i64", "Window function: rank without gaps (1, 1, 2).", "dense_rank().over(order_by: ${1})"),
    ("percent_rank", "percent_rank().over(…) -> f64", "Window function: (rank - 1) / (rows - 1), from 0 to 1.", "percent_rank().over(order_by: ${1})"),
    ("cume_dist", "cume_dist().over(…) -> f64", "Window function: the fraction of rows ordered at or before this one.", "cume_dist().over(order_by: ${1})"),
    ("ntile", "ntile(n).over(…) -> i64", "Window function: splits the rows into n groups of nearly equal size, numbered from 1.", "ntile(${1:4}).over(order_by: ${2})"),
    ("lag", "lag(x, offset, default).over(…)", "Window function: x from the row `offset` (default 1) rows before; NULL or `default` when there is none.", "lag(${1}).over(order_by: ${2})"),
    ("lead", "lead(x, offset, default).over(…)", "Window function: x from the row `offset` (default 1) rows after; NULL or `default` when there is none.", "lead(${1}).over(order_by: ${2})"),
    ("first_value", "first_value(x).over(…)", "Window function: x of the first row of the window.", "first_value(${1}).over(order_by: ${2})"),
];

const KEYWORDS: &[(&str, &str)] = &[
    ("fn", "a function: `fn name(p: T) = body;` (fire the body with `!` to export it)"),
    ("alias", "an inline name for an expression or query: `alias long = .Milliseconds > 300000;`"),
    ("let", "a named query, emitted as a CTE: `let name = query;`"),
    ("rec", "`let rec name = base.union_all(step);`: a recursive CTE"),
    ("if", "`if c { a } else { b }`, a CASE expression"),
    ("else", "the other branch of an `if`"),
    ("match", "`match x { 1 => \"a\", _ => \"b\" }`, a CASE expression"),
    ("tx", "`Db.tx { stmt!; stmt!; }`: statements in one transaction"),
    ("true", "bool"),
    ("false", "bool"),
    ("null", "the missing value of a `T?`"),
    ("and", "logical and (also `&&`)"),
    ("or", "logical or (also `||`)"),
    ("not", "logical not (also `!`)"),
    ("as", "names an output column: `.Milliseconds // 1000 as secs`"),
];

const TYPES: &[(&str, &str)] = &[
    ("i32", "32-bit integer"),
    ("i64", "64-bit integer"),
    ("f64", "64-bit floating point"),
    ("bool", "true or false"),
    ("String", "text; `String<N>` has at most N characters"),
    ("Decimal", "exact decimal number (money)"),
    ("Date", "a calendar date"),
    ("Time", "a time of day"),
    ("DateTime", "a date and a time"),
    ("DateTimeTz", "a moment in time (PostgreSQL `timestamptz`)"),
    ("Bytes", "binary data"),
    ("Uuid", "a UUID"),
    ("Json", "a JSON document"),
    ("Query", "`Query<Table>`: a query of a table, for template parameters"),
];

const DIRECTIVES: &[(&str, &str, &str)] = &[
    ("allow", "allow(lint, \"reason\")", "allow(${1}, \"${2}\")"),
    ("warn", "warn(lint) | warn rows > N", "warn(${1})"),
    ("deny", "deny(lint) | deny rows > N", "deny(${1})"),
    ("impact", "impact on | off", "impact ${1:on};"),
    ("pedantic", "pedantic;", "pedantic;"),
];

fn catalog_items(list: &[(&str, &str, &str, &str)], kind: Kind) -> Vec<Item> {
    list.iter().map(|(n, sig, doc, snip)| Item { label: n.to_string(), kind, detail: sig.to_string(), doc: Some(doc.to_string()), snippet: Some(snip.to_string()) }).collect()
}

fn catalog_doc(name: &str) -> Option<(&'static str, &'static str)> {
    QUERY_METHODS.iter().chain(SCALAR_METHODS).chain(FUNCTIONS).find(|e| e.0 == name).map(|e| (e.1, e.2))
}

/// The tokens of `src`, without the end-of-file token.
fn tokens(src: &str) -> Vec<Token> {
    let mut t = tokenize_str(src).tokens;
    t.retain(|t| t.token_type != T::Eof);
    t
}

/// The index range of the statement around token `i`: from after the previous `;` (or the
/// start) to the next `;`, at bracket depth 0.
fn statement(toks: &[Token], i: usize) -> std::ops::Range<usize> {
    let mut start = i.min(toks.len());
    let mut depth = 0i32;
    while start > 0 {
        match toks[start - 1].token_type {
            T::Rpar | T::RBracket | T::RBrace => depth += 1,
            T::Lpar | T::LBracket | T::LBrace if depth > 0 => depth -= 1,
            T::Semicolon if depth == 0 => break,
            _ => {}
        }
        start -= 1;
    }
    let mut end = i.min(toks.len());
    let mut depth = 0i32;
    while end < toks.len() {
        match toks[end].token_type {
            T::Lpar | T::LBracket | T::LBrace => depth += 1,
            T::Rpar | T::RBracket | T::RBrace => depth -= 1,
            T::Semicolon if depth <= 0 => break,
            _ => {}
        }
        end += 1;
    }
    start..end
}

/// The tables a statement uses: `Db.Table` and `Query<Table>` / `Query<Db.Table>`.
fn tables_in<'c>(ctx: &'c Ctx, toks: &[Token]) -> Vec<(&'c str, &'c Table)> {
    let mut out: Vec<(&str, &Table)> = Vec::new();
    let mut push = |db: &'c DbInfo, t: &'c Table| {
        if !out.iter().any(|(d, x)| *d == db.name && x.name == t.name) {
            out.push((&db.name, t));
        }
    };
    for (i, t) in toks.iter().enumerate() {
        if t.token_type != T::Identifier {
            continue;
        }
        if let Some(db) = ctx.db(&t.value)
            && toks.get(i + 1).is_some_and(|d| d.token_type == T::Dot)
            && let Some(name) = toks.get(i + 2)
            && let Some(table) = db.schema.as_ref().and_then(|s| s.table(&name.value))
        {
            push(db, table);
        }
        if t.value == "Query" && toks.get(i + 1).is_some_and(|l| l.token_type == T::Lt) {
            // Query<Track> (the only database), or Query<Db.Track>
            let (db, name) = match (toks.get(i + 2), toks.get(i + 3), toks.get(i + 4)) {
                (Some(d), Some(dot), Some(n)) if dot.token_type == T::Dot => (ctx.db(&d.value), n),
                (Some(n), _, _) => (if ctx.dbs.len() == 1 { ctx.dbs.first() } else { None }, n),
                _ => (None, t),
            };
            if let Some(db) = db
                && let Some(table) = db.schema.as_ref().and_then(|s| s.table(&name.value))
            {
                push(db, table);
            }
        }
    }
    out
}

/// The first token of the method chain that ends just before token `end` (exclusive): skips
/// back over names, dots and balanced bracket groups.
fn chain_head(toks: &[Token], end: usize) -> Option<usize> {
    let mut i = end;
    let mut head = None;
    while i > 0 {
        let t = &toks[i - 1];
        match t.token_type {
            T::Rpar | T::RBracket => {
                let mut depth = 0i32;
                while i > 0 {
                    match toks[i - 1].token_type {
                        T::Rpar | T::RBracket => depth += 1,
                        T::Lpar | T::LBracket => depth -= 1,
                        _ => {}
                    }
                    i -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            T::Dot => {
                i -= 1;
                head = Some(i);
            }
            _ if t.is_name() => {
                i -= 1;
                head = Some(i);
            }
            _ => break,
        }
    }
    head
}

fn column_item(table: &Table, c: &crate::schema::Column) -> Item {
    let mut it = item(&c.name, Kind::Column, format!("{}.{}: {}", table.name, c.name, c.ty));
    it.doc = Some(column_doc(table, c));
    it
}

fn column_doc(table: &Table, c: &crate::schema::Column) -> String {
    let mut facts = Vec::new();
    if c.pk {
        facts.push("primary key".to_string());
    }
    for fk in table.fks.iter().filter(|fk| fk.from.len() == 1 && fk.from[0] == c.name) {
        facts.push(format!("references `{}.{}`", fk.table, fk.to.first().map(String::as_str).unwrap_or("?")));
    }
    if c.generated {
        facts.push("generated".to_string());
    }
    else if c.has_default {
        facts.push("has a default".to_string());
    }
    let decl = if c.decl.is_empty() { String::new() } else { format!(", declared `{}`", c.decl) };
    format!("Column of `{}`{decl}{}", table.name, if facts.is_empty() { String::new() } else { format!("; {}", facts.join(", ")) })
}

/// Completion items at byte `offset`.
pub fn complete(src: &str, offset: usize, ctx: &Ctx) -> Vec<Item> {
    let mut toks = tokens(src);
    ctx.merge_namespaces(&mut toks, Some(offset));
    // the tokens before the cursor; a name being typed (touching the cursor) is not context
    let mut i = toks.partition_point(|t| t.span.end <= offset);
    if i > 0 && toks[i - 1].span.end == offset && toks[i - 1].is_name() {
        i -= 1;
    }
    let prev = |k: usize| if i >= k { toks.get(i - k) } else { None };

    // `#…` directives, and lint names inside `#allow(` / `#warn(` / `#deny(`
    if prev(1).is_some_and(|t| t.token_type == T::Hashtag) {
        let mut v: Vec<Item> = DIRECTIVES.iter().map(|(n, sig, snip)| Item { label: n.to_string(), kind: Kind::Directive, detail: format!("#{sig}"), doc: None, snippet: Some(snip.to_string()) }).collect();
        v.push(Item { label: "sqlite".into(), kind: Kind::Directive, detail: "#Name = sqlite(\"path\");".into(), doc: Some("Declares a database.".into()), snippet: Some("${1:Db} = sqlite(\"${2:path}\");".into()) });
        return v;
    }
    if prev(1).is_some_and(|t| t.token_type == T::Lpar) && prev(2).is_some_and(|t| matches!(t.value.as_str(), "allow" | "warn" | "deny")) && prev(3).is_some_and(|t| t.token_type == T::Hashtag) {
        return crate::diag::ALL_LINTS.iter().map(|l| item(l.name(), Kind::Lint, l.description())).collect();
    }

    if prev(1).is_some_and(|t| t.token_type == T::Dot) {
        let before = prev(2);
        // `ns.` -> what the file imported as `ns` defines
        if let Some(ns) = before.filter(|b| ctx.namespaces.contains(&b.value)).map(|b| b.value.clone()) {
            let under = |n: &str| n.strip_prefix(ns.as_str()).and_then(|r| r.strip_prefix('.')).filter(|r| !r.contains('.')).map(str::to_string);
            let mut v: Vec<Item> = Vec::new();
            v.extend(ctx.namespaces.iter().filter_map(|n| under(n)).map(|n| item(&n, Kind::Keyword, format!("namespace {ns}.{n}"))));
            v.extend(ctx.dbs.iter().filter_map(|d| under(&d.name).map(|n| item(&n, Kind::Database, format!("#{} = {}(\"{}\")", d.name, d.dialect, d.conn)))));
            v.extend(ctx.aliases.iter().filter_map(|(n, val)| under(n).map(|s| item(&s, Kind::Alias, format!("alias {n} = {val}")))));
            v.extend(ctx.lets.iter().filter_map(|(n, val)| under(n).map(|s| item(&s, Kind::Table, val.clone()))));
            v.extend(ctx.fns.iter().filter_map(|(n, sig, doc)| under(n).map(|s| Item { label: s.clone(), kind: Kind::Function, detail: sig.clone(), doc: doc.clone(), snippet: Some(format!("{s}(${{1}})")) })));
            return v;
        }
        let st = statement(&toks, i.saturating_sub(1));
        let in_stmt = tables_in(ctx, &toks[st]);
        // `Db.` -> tables (and `tx`)
        if let Some(db) = before.and_then(|b| ctx.db(&b.value)).filter(|_| prev(3).is_none_or(|t| t.token_type != T::Dot)) {
            let mut v: Vec<Item> = db
                .schema
                .iter()
                .flat_map(|s| &s.tables)
                .map(|t| {
                    let mut it = item(&t.name, Kind::Table, format!("{} {} ({} columns)", if t.is_view { "view" } else { "table" }, t.name, t.columns.len()));
                    let mut doc = String::new();
                    crate::connect::table_block(t, &mut doc);
                    it.doc = Some(format!("```yql\n{doc}```"));
                    it
                })
                .collect();
            v.push(item("tx", Kind::Keyword, "Db.tx { … } — a transaction"));
            v.push(Item {
                label: "create table".into(),
                kind: Kind::Keyword,
                detail: "Db.create table Name { col: T, … }".into(),
                doc: Some("Creates a table. Column attributes: `@pk`, `@auto`, `@unique`, `@ref(Db.Table.Col)`; table attributes: `@pk(a, b)`, `@unique(a, b)`, `@index(a, b)`.".into()),
                snippet: Some("create table ${1:Name} {\n\tid: i64 @pk @auto,\n\t${2}\n}!;".into()),
            });
            return v;
        }
        // `.Table.` inside a joined query -> that table's columns
        if let Some(b) = before
            && prev(3).is_some_and(|t| t.token_type == T::Dot)
            && prev(4).is_none_or(|t| ctx.db(&t.value).is_none())
            && let Some((_, t)) = in_stmt.iter().find(|(_, t)| t.name == b.value)
        {
            return t.columns.iter().map(|c| column_item(t, c)).collect();
        }
        let starts_value = before.is_none_or(|b| !(b.is_name() || matches!(b.token_type, T::Rpar | T::RBracket | T::Number | T::String)));
        if starts_value {
            // `.Col` -> columns of the statement's tables, and their names for `.Table.Col`
            let mut v: Vec<Item> = in_stmt.iter().flat_map(|(_, t)| t.columns.iter().map(move |c| column_item(t, c))).collect();
            if in_stmt.len() > 1 {
                v.extend(in_stmt.iter().map(|(_, t)| item(&t.name, Kind::Table, format!("columns of `{}`: `.{}.Col`", t.name, t.name))));
            }
            return v;
        }
        // a method: query methods when the chain starts at a query, value methods otherwise
        let head = chain_head(&toks, i - 1).map(|h| &toks[h]);
        let query = head.is_some_and(|h| h.token_type == T::Identifier && (ctx.db(&h.value).is_some() || ctx.lets.iter().any(|l| l.0 == h.value) || ctx.fns.iter().any(|f| f.0 == h.value)));
        // a lambda parameter: `t.` -> columns
        if let Some(b) = before
            && b.token_type == T::Identifier
            && prev(3).is_none_or(|t| t.token_type != T::Dot)
            && !query
            && ctx.db(&b.value).is_none()
            && !ctx.aliases.iter().any(|a| a.0 == b.value)
        {
            return in_stmt.iter().flat_map(|(_, t)| t.columns.iter().map(move |c| column_item(t, c))).collect();
        }
        return if query { catalog_items(QUERY_METHODS, Kind::Method) } else { catalog_items(SCALAR_METHODS, Kind::Method) };
    }

    // a type position
    if prev(1).is_some_and(|t| matches!(t.token_type, T::Colon | T::Arrow | T::Lt)) {
        let st = statement(&toks, i.saturating_sub(1));
        let in_fn = toks[st].first().is_some_and(|t| t.token_type == T::Fn);
        if in_fn {
            let mut v: Vec<Item> = TYPES.iter().map(|(n, d)| item(n, Kind::Type, *d)).collect();
            if prev(1).is_some_and(|t| matches!(t.token_type, T::Lt | T::Arrow)) {
                v.extend(ctx.dbs.iter().flat_map(|d| d.schema.iter().flat_map(|s| &s.tables)).map(|t| item(&t.name, Kind::Table, "a table type")));
            }
            return v;
        }
    }

    let mut v: Vec<Item> = KEYWORDS.iter().map(|(n, d)| item(n, Kind::Keyword, *d)).collect();
    v.extend(ctx.dbs.iter().map(|d| item(&d.name, Kind::Database, format!("{}(\"{}\")", d.dialect, d.conn))));
    v.extend(ctx.aliases.iter().map(|(n, t)| item(n, Kind::Alias, format!("alias {n} = {t}"))));
    v.extend(ctx.lets.iter().map(|(n, t)| item(n, Kind::Alias, t.clone())));
    v.extend(ctx.fns.iter().map(|(n, sig, doc)| Item { label: n.clone(), kind: Kind::Function, detail: sig.clone(), doc: doc.clone(), snippet: Some(format!("{n}(${{1}})")) }));
    v.extend(catalog_items(FUNCTIONS, Kind::Function));
    v
}

/// Hover text (markdown) for the name at byte `offset`, and the span it covers.
pub fn hover(src: &str, offset: usize, ctx: &Ctx) -> Option<(Span, String)> {
    let mut toks = tokens(src);
    ctx.merge_namespaces(&mut toks, None);
    let i = toks.iter().position(|t| t.span.start <= offset && offset <= t.span.end && t.is_name())?;
    let t = &toks[i];
    let prev = |k: usize| if i >= k { toks.get(i - k) } else { None };
    let after_dot = prev(1).is_some_and(|p| p.token_type == T::Dot);
    let called = toks.get(i + 1).is_some_and(|n| n.token_type == T::Lpar);
    let code = |s: &str| format!("```yql\n{s}\n```");

    if !after_dot {
        if let Some(db) = ctx.db(&t.value) {
            let tables = db.schema.as_ref().map_or_else(|| "the schema could not be read".to_string(), |s| format!("{} tables", s.tables.len()));
            return Some((t.span.clone(), format!("{}\n\nDatabase, {tables}.", code(&format!("#{} = {}(\"{}\");", db.name, db.dialect, db.conn)))));
        }
        if let Some((_, sig, doc)) = ctx.fns.iter().find(|f| f.0 == t.value) {
            return Some((t.span.clone(), format!("{}{}", code(sig), doc.as_ref().map(|d| format!("\n\n{d}")).unwrap_or_default())));
        }
        if let Some((n, v)) = ctx.aliases.iter().find(|a| a.0 == t.value) {
            return Some((t.span.clone(), code(&format!("alias {n} = {v};"))));
        }
        if let Some((_, v)) = ctx.lets.iter().find(|l| l.0 == t.value) {
            return Some((t.span.clone(), code(&format!("{v};"))));
        }
        if called && let Some((sig, doc)) = catalog_doc(&t.value) {
            return Some((t.span.clone(), format!("{}\n\n{doc}", code(sig))));
        }
        if let Some((n, d)) = TYPES.iter().find(|x| x.0 == t.value) {
            return Some((t.span.clone(), format!("`{n}`: {d}")));
        }
        if let Some((n, d)) = KEYWORDS.iter().find(|x| x.0 == t.value) {
            return Some((t.span.clone(), format!("`{n}`: {d}")));
        }
        return None;
    }

    // `Db.Table`
    if let Some(db) = prev(2).and_then(|d| ctx.db(&d.value)).filter(|_| prev(3).is_none_or(|p| p.token_type != T::Dot))
        && let Some(table) = ctx.table(&db.name, &t.value)
    {
        let mut s = String::new();
        crate::connect::table_block(table, &mut s);
        return Some((t.span.clone(), code(s.trim_end())));
    }
    if called && let Some((sig, doc)) = catalog_doc(&t.value) {
        return Some((t.span.clone(), format!("{}\n\n{doc}", code(&format!(".{sig}")))));
    }
    // a column: of the table named before it (`.Track.Name`), or of the statement's tables
    let st = statement(&toks, i);
    let in_stmt = tables_in(ctx, &toks[st]);
    let qualifier = prev(2).filter(|_| prev(3).is_some_and(|p| p.token_type == T::Dot));
    let hits: Vec<String> = in_stmt
        .iter()
        .filter(|(_, tb)| qualifier.is_none_or(|q| q.value == tb.name))
        .filter_map(|(_, tb)| tb.column(&t.value).map(|c| format!("{}\n\n{}", code(&format!("{}.{}: {}", tb.name, c.name, c.ty)), column_doc(tb, c))))
        .collect();
    if !hits.is_empty() {
        return Some((t.span.clone(), hits.join("\n\n---\n\n")));
    }
    // `.Table` in a joined query
    if let Some((_, tb)) = in_stmt.iter().find(|(_, tb)| tb.name == t.value) {
        let mut s = String::new();
        crate::connect::table_block(tb, &mut s);
        return Some((t.span.clone(), code(s.trim_end())));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(src: &str) -> Ctx {
        let db = concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite");
        Ctx::new(src, &mut |_, _| crate::schema::introspect_sqlite(std::path::Path::new(db)).ok())
    }

    fn labels(src: &str) -> Vec<String> {
        let at = src.find('|').unwrap();
        let src = src.replacen('|', "", 1);
        complete(&src, at, &ctx(&src)).into_iter().map(|i| i.label).collect()
    }

    const HEAD: &str = "#Music = sqlite(\"x\");\n";

    #[test]
    fn follows_imports_and_namespaces() {
        let dir = std::env::temp_dir().join(format!("yqlc_ide_ns_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("lib/cat.yql"), "#M = sqlite(\"x\");\nuse \"./inner.yql\" as inner;\nalias long = .Milliseconds > 1;\n--- Two tracks.\nfn pick(n: i64) = n;\n").unwrap();
        std::fs::write(dir.join("lib/inner.yql"), "fn double(x: i64) = x * 2;\n").unwrap();
        std::fs::write(dir.join("lib/plain.yql"), "fn shared(x: i64) = x;\n").unwrap();
        let db = concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite");
        let mut conns = Vec::new();
        let src_of = |s: &str| format!("use \"./lib/cat.yql\" as cat;\nuse \"./lib/plain.yql\";\n{s}");
        let run = |s: &str, conns: &mut Vec<String>| {
            let at = s.find('|').unwrap();
            let s = s.replacen('|', "", 1);
            let ctx = Ctx::with_imports(&s, &dir, &mut |_, c| {
                conns.push(c.to_string());
                crate::schema::introspect_sqlite(std::path::Path::new(db)).ok()
            });
            (complete(&s, at, &ctx).into_iter().map(|i| i.label).collect::<Vec<_>>(), hover(&s, at, &ctx))
        };
        let (l, _) = run(&src_of("cat.|"), &mut conns);
        for want in ["long", "pick", "M", "inner"] {
            assert!(l.contains(&want.to_string()), "{want}: {l:?}");
        }
        // the library's database is read relative to the library
        assert!(conns.iter().any(|c| c == "lib/x"), "{conns:?}");
        let (l, _) = run(&src_of("cat.inner.|"), &mut conns);
        assert!(l.contains(&"double".to_string()), "{l:?}");
        let (l, _) = run(&src_of("cat.M.|"), &mut conns);
        assert!(l.contains(&"Track".to_string()), "{l:?}");
        let (l, _) = run(&src_of("cat.M.Track.where(.Mi|"), &mut conns);
        assert!(l.contains(&"Milliseconds".to_string()), "{l:?}");
        // a plain import's names come without a prefix
        let (l, _) = run(&src_of("sha|"), &mut conns);
        assert!(l.contains(&"shared".to_string()), "{l:?}");
        let (_, h) = run(&src_of("cat.pi|ck(1)"), &mut conns);
        assert!(h.is_some_and(|(_, t)| t.contains("fn pick") && t.contains("Two tracks")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn completes_tables_columns_and_methods() {
        let l = labels(&format!("{HEAD}Music.|"));
        assert!(l.contains(&"Track".to_string()) && l.contains(&"Album".to_string()), "{l:?}");
        let l = labels(&format!("{HEAD}Music.Tr|"));
        assert!(l.contains(&"Track".to_string()));
        let l = labels(&format!("{HEAD}Music.Track.where(.|)"));
        assert!(l.contains(&"Milliseconds".to_string()) && !l.contains(&"where".to_string()), "{l:?}");
        let l = labels(&format!("{HEAD}Music.Track.where(.Mi|"));
        assert!(l.contains(&"Milliseconds".to_string()));
        let l = labels(&format!("{HEAD}Music.Track.|"));
        assert!(l.contains(&"where".to_string()) && l.contains(&"all_rows".to_string()), "{l:?}");
        let l = labels(&format!("{HEAD}Music.Track.where(.TrackId > 1).|"));
        assert!(l.contains(&"select".to_string()), "{l:?}");
        let l = labels(&format!("{HEAD}Music.Track.where(.Name.|)"));
        assert!(l.contains(&"contains".to_string()) && !l.contains(&"select".to_string()), "{l:?}");
        // joins: `.Album.` gives that table's columns, and `.` offers the table names too
        let l = labels(&format!("{HEAD}Music.Track.all_rows().join(Music.Album).select(.Album.|)"));
        assert!(l.contains(&"Title".to_string()) && !l.contains(&"Milliseconds".to_string()), "{l:?}");
        let l = labels(&format!("{HEAD}Music.Track.all_rows().join(Music.Album).select(.|)"));
        assert!(l.contains(&"Album".to_string()) && l.contains(&"Title".to_string()), "{l:?}");
        // a lambda parameter
        let l = labels(&format!("{HEAD}Music.Track.where((t) => t.|)"));
        assert!(l.contains(&"Composer".to_string()), "{l:?}");
        // other statements' tables do not leak in
        let l = labels(&format!("{HEAD}Music.Album.all_rows().all_cols()!;\nMusic.Track.where(.|)"));
        assert!(!l.contains(&"Title".to_string()), "{l:?}");
    }

    #[test]
    fn completes_names_directives_lints_and_types() {
        let l = labels(&format!("{HEAD}alias long = .Milliseconds > 1;\nfn f(x: i64) = x;\n|"));
        assert!(l.contains(&"Music".to_string()) && l.contains(&"long".to_string()) && l.contains(&"f".to_string()) && l.contains(&"count".to_string()), "{l:?}");
        assert!(labels("#|").contains(&"allow".to_string()));
        assert!(labels(&format!("{HEAD}#allow(cro|")).contains(&"cross_join".to_string()));
        let l = labels(&format!("{HEAD}fn f(q: Query<|"));
        assert!(l.contains(&"Track".to_string()) && l.contains(&"i64".to_string()), "{l:?}");
        // template parameter of type Query<Track>: its columns
        let l = labels(&format!("{HEAD}fn f(q: Query<Track>) = q.where(.|"));
        assert!(l.contains(&"Milliseconds".to_string()), "{l:?}");
        // a table the file creates, and its columns
        let created = format!("{HEAD}Music.create table Tag {{ id: i64 @pk @auto, label: String<40> }}!;\n");
        assert!(labels(&format!("{created}Music.|")).contains(&"Tag".to_string()));
        assert!(labels(&format!("{created}Music.Tag.where(.|")).contains(&"label".to_string()));
        // inside a transaction, and `.add_column` / `.drop()`
        let tx = format!("{HEAD}Music.tx {{ Music.create table Tag {{ id: i64 @pk @auto }}!; }}\nMusic.Track.add_column(rating: i64? = null)!;\nMusic.tx {{ Music.Genre.all_rows().drop()!; }}\n");
        let l = labels(&format!("{tx}Music.|"));
        assert!(l.contains(&"Tag".to_string()) && !l.contains(&"Genre".to_string()), "{l:?}");
        assert!(labels(&format!("{tx}Music.Track.where(.|")).contains(&"rating".to_string()));
        // `Music.` offers `create table`
        assert!(labels(&format!("{HEAD}Music.|")).contains(&"create table".to_string()));
    }

    fn hover_at(src: &str) -> Option<String> {
        let at = src.find('|').unwrap();
        let src = src.replacen('|', "", 1);
        hover(&src, at, &ctx(&src)).map(|h| h.1)
    }

    #[test]
    fn hovers() {
        let h = hover_at(&format!("{HEAD}Music.Track.where(.Mill|iseconds > 1).select(.Name)!;")).unwrap();
        assert!(h.contains("Track.Milliseconds: i64"), "{h}");
        let h = hover_at(&format!("{HEAD}Music.Track.where(.Composer.is_so|me()).select(.Name)!;")).unwrap();
        assert!(h.contains("is_some()"), "{h}");
        let h = hover_at(&format!("{HEAD}Music.Tr|ack.where(.TrackId > 1).select(.Name)!;")).unwrap();
        assert!(h.contains("table Track") && h.contains("Composer"), "{h}");
        let h = hover_at(&format!("{HEAD}Mu|sic.Track.where(.TrackId > 1).select(.Name)!;")).unwrap();
        assert!(h.contains("sqlite(\"x\")") && h.contains("11 tables"), "{h}");
        let h = hover_at(&format!("{HEAD}--- One track.\nfn t(id: i64) -> String<200> = Music.Track.where(.TrackId == id).select(.Name)!;\nt|;")).unwrap();
        assert!(h.contains("fn t(id: i64) -> String<200>") && h.contains("One track."), "{h}");
        let h = hover_at(&format!("{HEAD}Music.Track.all_rows().join(Music.Album).select(.Album.Ti|tle)!;")).unwrap();
        assert!(h.contains("Album.Title: String<160>"), "{h}");
    }

    #[test]
    fn catalogs_cover_the_checker() {
        for m in crate::check::QUERY_METHODS {
            assert!(QUERY_METHODS.iter().any(|e| e.0 == *m), "query method `{m}` has no completion entry");
        }
        for m in crate::check::SCALAR_METHODS {
            assert!(SCALAR_METHODS.iter().any(|e| e.0 == *m), "method `{m}` has no completion entry");
        }
        for f in crate::check::FUNCTIONS {
            assert!(FUNCTIONS.iter().any(|e| e.0 == *f), "function `{f}` has no completion entry");
        }
    }
}
