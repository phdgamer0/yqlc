use crate::ast::{TriggerEvent, TriggerTiming};
use crate::types::{Base, Ty, map_sqlite_type};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Column {
    pub name: String,
    pub ty: Ty,
    pub decl: String,
    pub pk: bool,
    /// The column has a DEFAULT, so an insert may leave it out.
    pub has_default: bool,
    /// A generated column (`GENERATED ALWAYS AS …`): it can be read but never written.
    pub generated: bool,
    /// `INTEGER PRIMARY KEY` in SQLite: an alias for the rowid, filled in automatically.
    pub rowid_alias: bool,
    /// A `Date` / `Time` / `DateTime` column whose canonical text format is enforced by a CHECK
    /// constraint (`"d" IS date("d")`), so date functions on it never give NULL.
    pub format_checked: bool,
    /// A `String<N>` column whose length a CHECK constraint enforces (`length(c) <= N`).
    pub length_checked: bool,
    /// Every value is what the YQL type says (type, and for text, dates, UUIDs and JSON also the
    /// format, length and no NUL), enforced by STRICT or by CHECK constraints. Otherwise reads
    /// are checked at run time.
    pub type_checked: bool,
    /// The declared collation (`BINARY`, `NOCASE`, `RTRIM` …), upper case.
    pub collation: String,
    /// The integers a CHECK constraint allows in this column (when it is not NULL).
    pub range: Option<(i64, i64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ForeignKey {
    pub from: Vec<String>,
    pub table: String,
    pub to: Vec<String>,
    /// `ON DELETE CASCADE` / `SET NULL` / `SET DEFAULT`: deleting the referenced rows also
    /// deletes or detaches the referring ones, so the reference cannot dangle.
    pub follows_deletes: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub fks: Vec<ForeignKey>,
    /// Column lists of every index (including the primary key).
    pub indexes: Vec<Vec<String>>,
    /// Column lists that are unique: the primary key and every unique index or constraint.
    pub unique_keys: Vec<Vec<String>>,
    /// A view: it can be read but not written.
    pub is_view: bool,
    /// A `let` (CTE) of the program, not a table of the database.
    pub is_cte: bool,
    /// Names of the table's indexes. Index names are unique per database.
    pub index_names: Vec<String>,
    /// A `STRICT` table: only `INTEGER`, `REAL`, `TEXT`, `BLOB` and `ANY` columns.
    pub strict: bool,
    /// For a view: the tables (and views) it may read. A superset: every name of the database
    /// that occurs as a word in its SQL.
    pub view_reads: Vec<String>,
    /// The table's SQL declares a collation somewhere.
    pub has_collate: bool,
    /// A `let temp` view: it exists only on the connection that runs the script.
    pub temp_view: bool,
    /// The SQL name of a `let` inside a fn (`fn.name`), when it differs from `name`.
    pub sql_name: Option<String>,
    /// The triggers on the table or view, in creation order.
    pub triggers: Vec<Trigger>,
    /// The table's CHECK constraints, as far as the compiler reads them (docs/SPEC.md §29).
    pub checks: Vec<crate::facts::CheckRule>,
    /// A constraint of the table has its own `ON CONFLICT` clause (`UNIQUE ON CONFLICT REPLACE`).
    pub conflict_clause: bool,
    /// `Db.values([...])`: a table of constants written in the query, read whole by design.
    pub constant: bool,
    /// A table-valued function (`Db.table_info(name)` is `pragma_table_info(name)`): its arguments.
    pub fn_args: Option<Vec<crate::ir::TExpr>>,
}

/// A trigger, as far as the compiler needs it: its name (trigger names share the database's
/// namespace with tables and indexes), and when it fires. An `instead of` trigger makes its
/// view writable for its event.
#[derive(Debug, Clone, PartialEq)]
pub struct Trigger {
    pub name: String,
    pub timing: TriggerTiming,
    pub event: TriggerEvent,
    /// `UPDATE OF a, b`: the trigger fires only for updates that set one of these columns
    /// (as written in its SQL; compare ignoring case). Empty: every update.
    pub of: Vec<String>,
}

impl Table {
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schema {
    pub tables: Vec<Table>,
}

impl Schema {
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|t| t.name == name)
    }
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Reads the schema of a SQLite database. The file is opened read-only; it is never created
/// or modified by the compiler.
pub fn introspect_sqlite(path: &Path) -> Result<Schema, String> {
    introspect_conn(&open_read_only(path)?)
}

/// Runs schema changes on an in-memory database that has the same schema as `path` but no rows,
/// with foreign keys enforced. Per statement, a message if it fails: SQLite rejecting a change
/// stops the run, and a view or trigger that the changes break, and that is still broken after the
/// last change, is reported at the change that broke it.
pub fn validate_ddl_sqlite(path: &Path, stmts: &[String]) -> Result<Vec<Option<String>>, String> {
    let err = |e: rusqlite::Error| e.to_string();
    let src = open_read_only(path)?;
    // the shadow tables of virtual tables (FTS5's `F_data`, …) are made by the virtual table itself
    let shadow_tables: Vec<String> = column_strings(&src, "SELECT name FROM pragma_table_list WHERE type = 'shadow'").unwrap_or_default();
    let mut st = src.prepare("SELECT name, sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY rowid").map_err(err)?;
    let schema: Vec<(String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
    let shadow = Connection::open_in_memory().map_err(err)?;
    for (name, sql) in schema.iter().filter(|(n, _)| !shadow_tables.contains(n)) {
        shadow.execute_batch(sql).map_err(|e| format!("cannot copy the schema: `{name}`: {e}"))?;
    }
    shadow.execute_batch("PRAGMA foreign_keys = ON;").map_err(err)?;
    let before: Vec<String> = broken_objects(&shadow)?.into_iter().map(|(k, _, _)| k).collect();
    let mut out: Vec<Option<String>> = Vec::new();
    // object -> (statement that broke it, description, SQLite's error)
    let mut broke_at: Vec<(String, usize, String, String)> = Vec::new();
    for (i, sql) in stmts.iter().enumerate() {
        if let Err(e) = shadow.execute_batch(sql) {
            out.push(Some(format!("SQLite rejects this schema change: {e}")));
            return Ok(out);
        }
        out.push(None);
        let now = broken_objects(&shadow)?;
        // repaired by this change: forget it
        broke_at.retain(|(k, ..)| now.iter().any(|(n, _, _)| n == k));
        for (key, what, e) in now {
            if !before.contains(&key) && !broke_at.iter().any(|(k, ..)| *k == key) {
                broke_at.push((key, i, what, e));
            }
        }
    }
    for (_, i, what, e) in broke_at {
        if out[i].is_none() {
            out[i] = Some(format!("this schema change breaks {what}, and nothing later in the file repairs it ({e})"));
        }
    }
    Ok(out)
}

fn column_strings(c: &Connection, sql: &str) -> Result<Vec<String>, String> {
    let mut st = c.prepare(sql).map_err(|e| e.to_string())?;
    st.query_map([], |r| r.get(0)).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// Views and triggers that no longer compile: (key, description, SQLite's error). A view is
/// compiled by selecting from it; a trigger by preparing (never running) a statement of its
/// event on its table, which compiles the trigger's body.
fn broken_objects(c: &Connection) -> Result<Vec<(String, String, String)>, String> {
    let mut out = Vec::new();
    for v in column_strings(c, "SELECT name FROM sqlite_schema WHERE type = 'view' ORDER BY name")? {
        if let Err(e) = c.prepare(&format!("SELECT * FROM {} LIMIT 0", quote_ident(&v))) {
            out.push((format!("view {v}"), format!("the view `{v}`"), e.to_string()));
        }
    }
    let mut st = c.prepare("SELECT name, tbl_name, sql FROM sqlite_schema WHERE type = 'trigger' ORDER BY name").map_err(|e| e.to_string())?;
    let triggers: Vec<(String, String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    for (name, table, sql) in triggers {
        let q = quote_ident(&table);
        let upper = sql.to_ascii_uppercase();
        let words: Vec<&str> = upper.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').filter(|w| !w.is_empty()).collect();
        let after = words.iter().position(|w| *w == "TRIGGER").map_or(&words[..], |i| &words[i + 1..]);
        let stmt = match after.iter().find(|w| matches!(**w, "INSERT" | "DELETE" | "UPDATE")) {
            Some(&"INSERT") => format!("INSERT INTO {q} DEFAULT VALUES"),
            Some(&"DELETE") => format!("DELETE FROM {q}"),
            Some(_) => {
                // only stored columns can be set (table_xinfo: hidden 0)
                let cols = column_strings(c, &format!("SELECT name FROM pragma_table_xinfo({}) WHERE hidden = 0", quote_str_sql(&table)))?;
                if cols.is_empty() {
                    continue;
                }
                format!("UPDATE {q} SET {}", cols.iter().map(|c| format!("{0} = {0}", quote_ident(c))).collect::<Vec<_>>().join(", "))
            }
            None => continue,
        };
        if let Err(e) = c.prepare(&stmt) {
            out.push((format!("trigger {name}"), format!("the trigger `{name}` on `{table}`"), e.to_string()));
        }
    }
    Ok(out)
}

/// The triggers on `table`, in creation order, read from their SQL.
fn triggers_of(c: &Connection, table: &str) -> Result<Vec<Trigger>, String> {
    let mut st = c.prepare_cached("SELECT name, sql FROM sqlite_schema WHERE type = 'trigger' AND tbl_name = ?1 COLLATE NOCASE ORDER BY rowid").map_err(|e| e.to_string())?;
    let rows: Vec<(String, String)> = st.query_map([table], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    Ok(rows.into_iter().filter_map(|(name, sql)| trigger_shape(&sql).map(|(timing, event, of)| Trigger { name, timing, event, of })).collect())
}

/// A token of SQL text: a name or keyword (`quoted` when written as `"x"`, `` `x` `` or `[x]`,
/// which is never a keyword), or a punctuation character. Comments and strings are skipped.
fn sql_tokens(sql: &str) -> Vec<(String, bool)> {
    let cs: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        }
        else if c == '-' && cs.get(i + 1) == Some(&'-') {
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
        }
        else if c == '/' && cs.get(i + 1) == Some(&'*') {
            i += 2;
            while i < cs.len() && !(cs[i] == '*' && cs.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        }
        else if matches!(c, '"' | '`' | '[' | '\'') {
            let close = if c == '[' { ']' } else { c };
            let mut text = String::new();
            i += 1;
            while i < cs.len() {
                if cs[i] == close {
                    // a doubled quote is the quote itself
                    if close != ']' && cs.get(i + 1) == Some(&close) {
                        text.push(close);
                        i += 2;
                        continue;
                    }
                    break;
                }
                text.push(cs[i]);
                i += 1;
            }
            i += 1;
            // a string is not a name; keep its place with a token no rule matches
            out.push(if c == '\'' { ("'".to_string(), true) } else { (text, true) });
        }
        else if c.is_alphanumeric() || c == '_' || c == '$' {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_' || cs[i] == '$') {
                i += 1;
            }
            out.push((cs[start..i].iter().collect(), false));
        }
        else {
            out.push((c.to_string(), false));
            i += 1;
        }
    }
    out
}

/// `CREATE [TEMP] TRIGGER [IF NOT EXISTS] [schema.]name [BEFORE | AFTER | INSTEAD OF] event
/// [OF cols] ON …`: the timing (BEFORE when not written), the event, and the columns of
/// `UPDATE OF`. None when the text does not have exactly this shape: a trigger the compiler
/// cannot read makes nothing writable.
fn trigger_shape(sql: &str) -> Option<(TriggerTiming, TriggerEvent, Vec<String>)> {
    let toks = sql_tokens(sql);
    let kw = |i: usize, k: &str| toks.get(i).is_some_and(|(t, quoted)| !quoted && t.eq_ignore_ascii_case(k));
    let mut i = 0;
    if !kw(i, "CREATE") {
        return None;
    }
    i += 1;
    if kw(i, "TEMP") || kw(i, "TEMPORARY") {
        i += 1;
    }
    if !kw(i, "TRIGGER") {
        return None;
    }
    i += 1;
    if kw(i, "IF") && kw(i + 1, "NOT") && kw(i + 2, "EXISTS") {
        i += 3;
    }
    // the name, which may be a keyword or quoted, with an optional schema
    i += 1;
    if kw(i, ".") {
        i += 2;
    }
    let timing = if kw(i, "BEFORE") {
        i += 1;
        TriggerTiming::Before
    }
    else if kw(i, "AFTER") {
        i += 1;
        TriggerTiming::After
    }
    else if kw(i, "INSTEAD") && kw(i + 1, "OF") {
        i += 2;
        TriggerTiming::InsteadOf
    }
    else {
        TriggerTiming::Before
    };
    let event = if kw(i, "INSERT") {
        TriggerEvent::Insert
    }
    else if kw(i, "DELETE") {
        TriggerEvent::Delete
    }
    else if kw(i, "UPDATE") {
        TriggerEvent::Update
    }
    else {
        return None;
    };
    i += 1;
    let mut of = Vec::new();
    if event == TriggerEvent::Update && kw(i, "OF") {
        i += 1;
        loop {
            let (name, _) = toks.get(i)?;
            of.push(name.clone());
            i += 1;
            if kw(i, ",") {
                i += 1;
            }
            else {
                break;
            }
        }
    }
    kw(i, "ON").then_some((timing, event, of))
}

fn quote_str_sql(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// How long one impact count may run before it is abandoned (reported as an `info`).
pub const COUNT_TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs a counting query on a SQLite file opened read-only, so nothing can be modified. A count
/// that takes longer than [`COUNT_TIME_LIMIT`] is interrupted.
pub fn count_sqlite(path: &Path, sql: &str) -> Result<i64, String> {
    let mut conn = open_read_only(path)?;
    let deadline = std::time::Instant::now() + COUNT_TIME_LIMIT;
    conn.progress_handler(10_000, Some(move || std::time::Instant::now() > deadline)).map_err(|e| e.to_string())?;
    conn.query_row(sql, [], |r| r.get::<_, i64>(0)).map_err(|e| match e {
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::OperationInterrupted => {
            format!("counting took longer than {} seconds and was stopped", COUNT_TIME_LIMIT.as_secs())
        }
        e => e.to_string(),
    })
}

/// Opens a SQLite file without ever modifying anything on disk. When the database has no
/// pending write-ahead log, it is opened as `immutable`, so SQLite does not even create the
/// `-shm` / `-wal` files that WAL-mode databases otherwise get next to them. When a `-wal` file
/// already exists it holds committed data, so the file is opened normally (read-only) to see it.
fn open_read_only(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("file `{}` does not exist", path.display()));
    }
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if Path::new(&wal).exists() {
        return Connection::open_with_flags(path, flags).map_err(|e| e.to_string());
    }
    let abs = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let uri = format!("file:{}?mode=ro&immutable=1", uri_path(&abs.to_string_lossy()));
    Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI).map_err(|e| e.to_string())
}

/// Percent-encodes a path for a `file:` URI (everything but unreserved characters and `/`).
fn uri_path(p: &str) -> String {
    let mut out = String::new();
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        }
        else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn introspect_conn(conn: &Connection) -> Result<Schema, String> {
    let err = |e: rusqlite::Error| e.to_string();
    let mut names: Vec<(String, bool)> = Vec::new();
    {
        let mut st = conn
            .prepare("SELECT name, type = 'view' FROM sqlite_schema WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name")
            .map_err(err)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))).map_err(err)?;
        for r in rows {
            names.push(r.map_err(err)?);
        }
    }
    let mut tables = Vec::new();
    for (name, is_view) in names {
        // a view whose tables are gone cannot be read; it is left out rather than failing the compile
        let (mut columns, pk_count) = match columns_of(conn, &name) {
            Ok(c) => c,
            Err(_) if is_view => continue,
            Err(e) => return Err(e),
        };
        // `INTEGER PRIMARY KEY` is an alias for the rowid: it can never be NULL, even without
        // NOT NULL, and an insert may leave it out. (Not for views or WITHOUT ROWID tables, where
        // it is an ordinary column; those are rare and treated conservatively as non-aliases.)
        if pk_count == 1 && !is_view {
            for c in &mut columns {
                // `INTEGER PRIMARY KEY DESC` (as a column constraint) is a documented exception:
                // it is an ordinary column that accepts NULL, not a rowid alias.
                if c.pk && c.decl.trim().eq_ignore_ascii_case("INTEGER") && !without_rowid(conn, &name)? && !pk_desc_constraint(conn, &name)? {
                    c.ty.nullable = false;
                    c.rowid_alias = true;
                }
            }
        }
        let mut fks: Vec<ForeignKey> = Vec::new();
        {
            let mut st = conn.prepare_cached("SELECT * FROM pragma_foreign_key_list(?1)").map_err(err)?;
            let rows = st
                .query_map([&name], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(6)?)))
                .map_err(err)?;
            let mut last_id = None;
            for r in rows {
                let (id, table, from, to, on_delete) = r.map_err(err)?;
                if last_id != Some(id) {
                    let follows_deletes = matches!(on_delete.to_ascii_uppercase().as_str(), "CASCADE" | "SET NULL" | "SET DEFAULT");
                    fks.push(ForeignKey { from: Vec::new(), table, to: Vec::new(), follows_deletes });
                    last_id = Some(id);
                }
                let fk = fks.last_mut().expect("pushed above");
                fk.from.push(from);
                fk.to.push(to.unwrap_or_default());
            }
        }
        let mut indexes: Vec<Vec<String>> = Vec::new();
        let mut unique_keys: Vec<Vec<String>> = Vec::new();
        let mut index_names: Vec<String> = Vec::new();
        let pk_cols: Vec<String> = columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
        if !pk_cols.is_empty() {
            indexes.push(pk_cols.clone());
            unique_keys.push(pk_cols);
        }
        {
            let mut st = conn.prepare_cached("SELECT * FROM pragma_index_list(?1)").map_err(err)?;
            let idx: Vec<(String, bool, bool)> = st
                .query_map([&name], |r| Ok((r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0, r.get::<_, i64>(4)? != 0)))
                .map_err(err)?
                .collect::<Result<_, _>>()
                .map_err(err)?;
            for (idx_name, unique, partial) in idx {
                index_names.push(idx_name.clone());
                // key columns only (`key` = 1), with their collation
                let mut st = conn.prepare_cached("SELECT name, coll FROM pragma_index_xinfo(?1) WHERE key = 1 ORDER BY seqno").map_err(err)?;
                let info: Vec<(Option<String>, Option<String>)> = st.query_map([&idx_name], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
                // a key compared with another collation (`COLLATE NOCASE`) is not what a foreign key
                // or a conflict target means by "equal"
                let binary = info.iter().all(|(_, c)| c.as_deref().is_none_or(|c| c.eq_ignore_ascii_case("BINARY")));
                let cols: Vec<Option<String>> = info.into_iter().map(|(n, _)| n).collect();
                // expression indexes have NULL column names; they cannot serve plain column filters
                if cols.iter().all(|c| c.is_some()) {
                    let cols: Vec<String> = cols.into_iter().flatten().collect();
                    // a partial unique index is only unique for some rows, so it is no conflict target
                    if unique && !partial && binary && !unique_keys.contains(&cols) {
                        unique_keys.push(cols.clone());
                    }
                    indexes.push(cols);
                }
            }
        }
        let strict = conn.prepare_cached("SELECT strict FROM pragma_table_list WHERE name = ?1 AND schema = 'main'").and_then(|mut st| st.query_row([&name], |r| r.get::<_, bool>(0))).unwrap_or(false);
        let mut has_collate = false;
        let mut checks = Vec::new();
        let mut conflict_clause = false;
        if !is_view {
            let sql: Option<String> = table_sql(conn, &name).unwrap_or(None);
            if let Some(sql) = sql {
                if strict {
                    strict_types(&mut columns, &sql);
                }
                // flattened once: every check below looks for patterns in it
                let (flat, kind) = flatten_sql(&sql);
                mark_format_checks(&mut columns, &flat, &kind);
                mark_type_checks(&mut columns, &flat, &kind, strict);
                for c in columns.iter_mut() {
                    if let Ok((_, Some(coll), ..)) = conn.column_metadata(None::<&str>, name.as_str(), c.name.as_str()) {
                        c.collation = coll.to_string_lossy().to_ascii_uppercase();
                    }
                }
                has_collate = flat.match_indices("collate").any(|(i, _)| kind[i] == CODE);
                conflict_clause = flat.match_indices("onconflict").any(|(i, _)| kind[i] == CODE);
                checks = crate::facts::parse_checks(&sql, &columns);
                crate::facts::apply(&mut columns, &checks);
            }
        }
        let triggers = triggers_of(conn, &name)?;
        tables.push(Table { name, columns, fks, indexes, unique_keys, is_view, is_cte: false, constant: false, fn_args: None, index_names, strict, view_reads: Vec::new(), has_collate, temp_view: false, sql_name: None, triggers, checks, conflict_clause });
    }
    normalize_references(&mut tables);
    let names: Vec<String> = tables.iter().map(|t| t.name.clone()).collect();
    for t in tables.iter_mut().filter(|t| t.is_view) {
        let sql: Option<String> = conn.query_row("SELECT sql FROM sqlite_schema WHERE type = 'view' AND name = ?1", [&t.name], |r| r.get(0)).map_err(err)?;
        if let Some(types) = sql.as_deref().and_then(view_types) {
            for c in t.columns.iter_mut() {
                if let Some(ty) = types.get(&c.name) {
                    c.ty = ty.clone();
                }
            }
        }
        let words = sql.map(|s| words(&s)).unwrap_or_default();
        t.view_reads = names.iter().filter(|n| **n != t.name && words.iter().any(|w| w.eq_ignore_ascii_case(n))).cloned().collect();
    }
    Ok(Schema { tables })
}

/// The columns of a table or view, and how many are part of the primary key.
fn columns_of(conn: &Connection, name: &str) -> Result<(Vec<Column>, usize), String> {
    let err = |e: rusqlite::Error| e.to_string();
    let mut columns = Vec::new();
    let mut pk_count = 0;
    {
        // table_xinfo also lists generated columns (hidden = 2 or 3); hidden = 1 marks
        // virtual-table internals, which are not real columns
        let mut st = conn.prepare_cached("SELECT * FROM pragma_table_xinfo(?1)").map_err(err)?;
        let rows = st
            .query_map([name], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, i64>(3)? != 0,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, i64>(5)? > 0,
                    r.get::<_, i64>(6)?,
                ))
            })
            .map_err(err)?;
        for r in rows {
            let (cname, decl, notnull, dflt, pk, hidden) = r.map_err(err)?;
            let has_default = dflt.is_some();
            let dflt_is_null = dflt.as_deref().is_some_and(|d| d.trim().eq_ignore_ascii_case("NULL"));
            if hidden == 1 {
                continue;
            }
            pk_count += usize::from(pk);
            let generated = hidden == 2 || hidden == 3;
            // `NOT NULL DEFAULT NULL` has a default in name only: inserting it fails
            let has_default = has_default && !(notnull && dflt_is_null);
            columns.push(Column { name: cname, ty: Ty { base: map_sqlite_type(&decl), nullable: !notnull }, decl, pk, has_default, generated, rowid_alias: false, format_checked: false, length_checked: false, type_checked: false, collation: "BINARY".into(), range: None });
        }
    }
    Ok((columns, pk_count))
}

/// Marks the date columns whose format a CHECK constraint enforces. The whole constraint must be
/// `c IS date(c)` (or `=`; `datetime` / `time` for the other types), or exactly what
/// `create table` writes; a check that adds `OR …` does not enforce the format.
fn mark_format_checks(columns: &mut [Column], flat: &str, kind: &[u32]) {
    for c in columns.iter_mut() {
        let at_code = |pat: &str| code_match(flat, kind, pat, &c.name.to_ascii_lowercase());
        let (f, ours) = match c.ty.base {
            Base::Date => ("date", None),
            Base::DateTime => ("datetime", Some("%Y-%m-%d %H:%M:%f")),
            Base::Time => ("time", Some("%H:%M:%f")),
            _ => continue,
        };
        let n = c.name.to_ascii_lowercase();
        let mut pats = vec![format!("check({n}is{f}({n}))"), format!("check({n}={f}({n}))"), format!("check({n}=={f}({n}))")];
        if let Some(fmt) = ours {
            pats.push(format!("check({n}is{f}({n})or({n}isstrftime('{fmt}',{n})and{n}notglob'*.000'))"));
        }
        // SQLite also writes negative years, which no comparison above refuses
        let year = c.ty.base == Base::Time || at_code(&format!("check({n}glob'[0-9][0-9][0-9][0-9]-*')"));
        c.format_checked = year && pats.iter().any(|p| at_code(p));
    }
    // `CHECK (length(c) <= K)` with K at most the declared N
    for c in columns.iter_mut() {
        let Base::Str(Some(n)) = c.ty.base else { continue };
        let name = c.name.to_ascii_lowercase();
        let pat = format!("check(length({name})<=");
        let length = flat.match_indices(&pat).any(|(i, _)| {
            let rest = &flat[i + pat.len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let end = i + pat.len() + digits.len() + 1;
            rest[digits.len()..].starts_with(')') && code_match_at(flat, kind, &flat[i..end], i, &name) && digits.parse::<u64>().is_ok_and(|k| k <= n)
        });
        // length() stops at a NUL character, so the length is only bounded when NUL is refused
        let no_nul = code_match(flat, kind, &format!("check(instr(cast({name}asblob),x'00')=0)"), &name);
        c.length_checked = length && no_nul;
    }
}

/// The column types a `let view` recorded in its SQL: `/* yqlc: {"col": "String<200>?"} */`. The
/// columns of a view are never trusted, so a wrong comment only means failing checks.
fn view_types(sql: &str) -> Option<std::collections::HashMap<String, Ty>> {
    let start = sql.find("/* yqlc: ")? + "/* yqlc: ".len();
    let end = start + sql[start..].find(" */")?;
    let v: serde_json::Value = serde_json::from_str(&sql[start..end]).ok()?;
    Some(v.as_object()?.iter().filter_map(|(k, t)| Some((k.clone(), Ty::parse(t.as_str()?)?))).collect())
}

/// The YQL types that `create table … @strict` wrote next to columns whose STRICT type alone would
/// read back as another type: `"d" TEXT /* yqlc: Date */`. Only a comment directly after a
/// column's quoted name and declared type counts, and only if the type fits the declared one.
fn strict_types(columns: &mut [Column], sql: &str) {
    const OPEN: &str = "/* yqlc: ";
    let mut from = 0;
    while let Some(i) = sql[from..].find(OPEN).map(|i| i + from) {
        let Some(len) = sql[i + OPEN.len()..].find(" */") else { return };
        let ty = &sql[i + OPEN.len()..i + OPEN.len() + len];
        from = i + OPEN.len() + len;
        // before it: `"name" DECL `
        let before = sql[..i].trim_end();
        let Some(decl_at) = before.rfind(' ') else { continue };
        let decl = &before[decl_at + 1..];
        let named = before[..decl_at].trim_end();
        let Some(name) = quoted_name_before(named) else { continue };
        let Some(t) = Ty::parse(ty) else { continue };
        let fits = crate::types::sqlite_strict_decl(&t.base, false, false).is_some_and(|d| d.eq_ignore_ascii_case(decl)) || (decl.eq_ignore_ascii_case("INT") && matches!(t.base, Base::I64 | Base::Bool));
        if let Some(c) = columns.iter_mut().find(|c| c.name == name)
            && fits
            && crate::types::strict_needs_type_comment(&t.base)
        {
            c.ty.base = t.base;
        }
    }
}

/// The identifier quoted with `"…"` at the end of `s` (a `""` inside it is one `"`).
fn quoted_name_before(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.last() != Some(&b'"') {
        return None;
    }
    let mut i = b.len() - 1;
    loop {
        // the previous quote: either the opening one, or half of a `""`
        let q = s[..i].rfind('"')?;
        if q > 0 && b[q - 1] == b'"' {
            i = q - 1;
            continue;
        }
        return Some(s[q + 1..b.len() - 1].replace("\"\"", "\""));
    }
}

/// Marks the columns whose values a STRICT table or CHECK constraints make exactly what their
/// YQL type says. The checks are the ones `create table` writes, e.g.
/// `CHECK (typeof(c) IN ('integer', 'null'))`.
fn mark_type_checks(columns: &mut [Column], flat: &str, kind: &[u32], strict: bool) {
    for c in columns.iter_mut() {
        let n = c.name.to_ascii_lowercase();
        let at_code = |pat: &str| code_match(flat, kind, pat, &n);
        let typeof_is = |kinds: &[&str]| {
            let list = kinds.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(",");
            let mut pats = vec![format!("check(typeof({n})in({list},'null'))"), format!("check(typeof({n})in({list}))")];
            if kinds.len() == 1 {
                pats.push(format!("check(typeof({n})='{}')", kinds[0]));
            }
            pats.iter().any(|p| at_code(p))
        };
        let decl = c.decl.to_ascii_uppercase();
        let strict_is = |t: &str| strict && decl.split('(').next().is_some_and(|d| d.trim() == t);
        let no_nul = at_code(&format!("check(instr(cast({n}asblob),x'00')=0)"));
        c.type_checked = c.rowid_alias
            || match &c.ty.base {
                Base::I64 => strict_is("INTEGER") || strict_is("INT") || typeof_is(&["integer"]),
                Base::F64 => strict_is("REAL") || typeof_is(&["real"]),
                Base::Decimal => typeof_is(&["integer", "real"]),
                Base::Bool => at_code(&format!("check({n}in(0,1))")),
                Base::Str(Some(_)) => c.length_checked && (strict_is("TEXT") || typeof_is(&["text"])),
                Base::Str(None) => no_nul && (strict_is("TEXT") || typeof_is(&["text"])),
                Base::Date | Base::Time | Base::DateTime => c.format_checked,
                Base::Uuid => no_nul && at_code(&format!("check({n}glob'{}')", crate::transpiler::UUID_GLOB)) && (strict_is("TEXT") || typeof_is(&["text"])),
                Base::Json => no_nul && at_code(&format!("check(json_valid({n}))")) && (strict_is("TEXT") || typeof_is(&["text"])),
                Base::Bytes => strict_is("BLOB") || typeof_is(&["blob"]),
                _ => false,
            };
    }
}

const CODE: u32 = 0;
const STRING: u32 = 1;

/// Whether `pat` occurs in the flattened SQL as code: its string literals are string literals
/// there, the rest is code, and a quoted identifier is allowed only where it is all of `name`.
/// (Matching only the first byte would let a quoted identifier or a string supply the rest.)
fn code_match(flat: &str, kind: &[u32], pat: &str, name: &str) -> bool {
    flat.match_indices(pat).any(|(i, _)| code_match_at(flat, kind, pat, i, name))
}

fn code_match_at(flat: &str, kind: &[u32], pat: &str, at: usize, name: &str) -> bool {
    let (pb, end) = (pat.as_bytes(), at + pat.len());
    let (mut j, mut in_lit) = (0, false);
    while j < pb.len() {
        let k = kind[at + j];
        let lit = in_lit || pb[j] == b'\'';
        if pb[j] == b'\'' {
            in_lit = !in_lit;
        }
        if lit || k != CODE {
            if lit != (k == STRING) {
                return false;
            }
            if !lit {
                // a quoted identifier: wholly inside the match, and the column's name
                let s = (0..at + j).rev().take_while(|&x| kind[x] == k).last().unwrap_or(at + j);
                let e = (at + j..kind.len()).take_while(|&x| kind[x] == k).last().map_or(at + j, |x| x + 1);
                if s < at || e > end || &flat[s..e] != name {
                    return false;
                }
                j = e - at;
                continue;
            }
        }
        j += 1;
    }
    true
}

/// Lowercased SQL without comments, identifier quotes and whitespace outside string literals,
/// and for each byte its kind: `CODE`, `STRING` (a string literal, quotes included), or a number
/// of its own for each quoted identifier.
fn flatten_sql(sql: &str) -> (String, Vec<u32>) {
    let mut out = String::new();
    let mut in_str: Vec<u32> = Vec::new();
    let mut ident = STRING;
    // SQLite folds only ASCII letters in names
    let push = |out: &mut String, in_str: &mut Vec<u32>, c: char, s: u32| {
        // a string literal keeps its case: `'%M'` (minutes) is not `'%m'` (month)
        let l = if s == STRING { c } else { c.to_ascii_lowercase() };
        out.push(l);
        in_str.extend(std::iter::repeat_n(s, l.len_utf8()));
    };
    let cs: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '-' && cs.get(i + 1) == Some(&'-') {
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
        }
        else if c == '/' && cs.get(i + 1) == Some(&'*') {
            i += 2;
            while i < cs.len() && !(cs[i] == '*' && cs.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        }
        else if c == '\'' {
            push(&mut out, &mut in_str, c, STRING);
            i += 1;
            while i < cs.len() {
                push(&mut out, &mut in_str, cs[i], STRING);
                if cs[i] == '\'' {
                    if cs.get(i + 1) == Some(&'\'') {
                        i += 1;
                        push(&mut out, &mut in_str, '\'', STRING);
                    }
                    else {
                        break;
                    }
                }
                i += 1;
            }
            i += 1;
        }
        // a quoted identifier (or a double-quoted string, which SQLite also accepts) keeps its
        // text without the quotes, but is not code: no constraint starts inside it
        else if matches!(c, '"' | '`' | '[') {
            let close = if c == '[' { ']' } else { c };
            ident += 1;
            i += 1;
            while i < cs.len() && cs[i] != close {
                push(&mut out, &mut in_str, cs[i], ident);
                i += 1;
            }
            i += 1;
        }
        else {
            if !c.is_whitespace() {
                push(&mut out, &mut in_str, c, CODE);
            }
            i += 1;
        }
    }
    (out, in_str)
}

/// The identifier-like words of some SQL, with quotes removed.
fn words(sql: &str) -> Vec<String> {
    sql.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// SQLite stores `REFERENCES parent(id)` as written: in any letter case, and with no column when
/// the parent's primary key is meant. Foreign keys are rewritten to the real names, so the rest of
/// the compiler can compare names exactly.
fn normalize_references(tables: &mut [Table]) {
    let snapshot: Vec<(String, Vec<String>, Vec<String>)> =
        tables.iter().map(|t| (t.name.clone(), t.columns.iter().map(|c| c.name.clone()).collect(), t.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect())).collect();
    for t in tables.iter_mut() {
        for fk in &mut t.fks {
            let Some((name, cols, pk)) = snapshot.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(&fk.table)) else { continue };
            fk.table = name.clone();
            if fk.to.iter().all(|c| c.is_empty()) && pk.len() == fk.to.len() {
                fk.to = pk.clone();
            }
            for c in &mut fk.to {
                if let Some(real) = cols.iter().find(|x| x.eq_ignore_ascii_case(c)) {
                    *c = real.clone();
                }
            }
        }
    }
}

/// Whether the table uses the column-constraint form `PRIMARY KEY DESC`. (The table-constraint
/// form `PRIMARY KEY (id DESC)` is a real rowid alias.) Conservative: text inside comments or
/// strings may cause a false positive, which only makes the column count as non-alias.
/// The `CREATE TABLE` text of a table.
fn table_sql(conn: &Connection, table: &str) -> Result<Option<String>, String> {
    conn.prepare_cached("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?1")
        .and_then(|mut st| st.query_row([table], |r| r.get(0)))
        .map_err(|e| e.to_string())
}

fn pk_desc_constraint(conn: &Connection, table: &str) -> Result<bool, String> {
    let sql = table_sql(conn, table)?;
    let words: Vec<String> = sql.unwrap_or_default().to_ascii_uppercase().split(|c: char| !c.is_ascii_alphanumeric() && c != '(').filter(|w| !w.is_empty()).map(str::to_string).collect();
    Ok(words.windows(3).any(|w| w[0] == "PRIMARY" && w[1] == "KEY" && w[2] == "DESC"))
}

/// Whether a table was declared `WITHOUT ROWID` (then `INTEGER PRIMARY KEY` is not a rowid alias).
fn without_rowid(conn: &Connection, table: &str) -> Result<bool, String> {
    let sql = table_sql(conn, table)?;
    let sql = sql.unwrap_or_default().to_ascii_uppercase();
    let tail = sql.rsplit(')').next().unwrap_or("");
    Ok(tail.split(|c: char| !c.is_ascii_alphanumeric()).collect::<Vec<_>>().windows(2).any(|w| w == ["WITHOUT", "ROWID"]))
}

#[cfg(test)]
mod trigger_shape_tests {
    use super::*;

    #[test]
    fn reads_the_shape_and_nothing_else() {
        use TriggerEvent::*;
        use TriggerTiming::*;
        let shape = |sql: &str| trigger_shape(sql);
        assert_eq!(shape("CREATE TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; END"), Some((After, Insert, vec![])));
        assert_eq!(shape("create trigger t delete on x begin select 1; end"), Some((Before, Delete, vec![])));
        assert_eq!(shape("CREATE TEMP TRIGGER IF NOT EXISTS main.t INSTEAD OF UPDATE OF a, \"Gen Id\" ON v BEGIN SELECT 1; END"), Some((InsteadOf, Update, vec!["a".to_string(), "Gen Id".to_string()])));
        // event words in a quoted name, a comment or a schema are not the event
        assert_eq!(shape("CREATE TRIGGER \"x instead insert\" INSTEAD OF DELETE ON v BEGIN SELECT 1; END"), Some((InsteadOf, Delete, vec![])));
        assert_eq!(shape("CREATE TRIGGER t2 /* instead of update */ INSTEAD OF DELETE ON v BEGIN SELECT 1; END"), Some((InsteadOf, Delete, vec![])));
        assert_eq!(shape("CREATE TRIGGER t3 -- before insert\n AFTER DELETE ON v BEGIN SELECT 1; END"), Some((After, Delete, vec![])));
        assert_eq!(shape("CREATE TRIGGER main.\"delete\" AFTER INSERT ON x BEGIN SELECT 1; END"), Some((After, Insert, vec![])));
        assert_eq!(shape("CREATE TRIGGER [update] BEFORE INSERT ON x BEGIN SELECT 1; END"), Some((Before, Insert, vec![])));
        // not a shape the compiler reads: nothing
        assert_eq!(shape("CREATE TRIGGER t AFTER ON x BEGIN SELECT 1; END"), None);
        assert_eq!(shape("CREATE VIEW v AS SELECT 1"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Base;

    #[test]
    fn chinook_track() {
        let s = introspect_sqlite(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"))).unwrap();
        let t = s.table("Track").unwrap();
        assert_eq!(t.column("TrackId").unwrap().ty, Ty::new(Base::I64));
        assert_eq!(t.column("Name").unwrap().ty, Ty::new(Base::Str(Some(200))));
        assert_eq!(t.column("Composer").unwrap().ty, Ty::nullable(Base::Str(Some(220))));
        assert_eq!(t.column("UnitPrice").unwrap().ty, Ty::new(Base::Decimal));
        assert!(t.fks.iter().any(|f| f.table == "Album" && f.from == ["AlbumId"]));
        assert!(t.indexes.contains(&vec!["AlbumId".to_string()]));
        assert!(s.table("sqlite_sequence").is_none());
    }

    #[test]
    fn missing_file_is_error_and_not_created() {
        let p = Path::new("/nonexistent/dir/x.sqlite");
        assert!(introspect_sqlite(p).is_err());
        assert!(!p.exists());
    }

    #[test]
    fn integer_primary_key_is_not_null() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, x TEXT, \"we\"\"ird\" INT NOT NULL, g INTEGER GENERATED ALWAYS AS (id * 2));").unwrap();
        let s = introspect_conn(&c).unwrap();
        let t = s.table("t").unwrap();
        assert!(!t.column("id").unwrap().ty.nullable);
        assert!(t.column("x").unwrap().ty.nullable);
        assert!(t.column("we\"ird").is_some());
        assert!(t.column("g").is_some(), "generated columns are introspected");
        assert!(t.column("g").unwrap().generated);
        assert!(t.column("id").unwrap().rowid_alias);
        assert!(!t.column("x").unwrap().has_default);
    }
}

#[cfg(test)]
mod dml_tests {
    use super::*;

    #[test]
    fn primary_key_desc_and_default_null() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE d (id INTEGER PRIMARY KEY DESC, v TEXT);
             CREATE TABLE e (id INTEGER, v TEXT, PRIMARY KEY (id DESC));
             CREATE TABLE n (id INTEGER PRIMARY KEY, x INT NOT NULL DEFAULT NULL, y INT DEFAULT NULL);",
        )
        .unwrap();
        let s = introspect_conn(&c).unwrap();
        let d = s.table("d").unwrap().column("id").unwrap();
        assert!(!d.rowid_alias && d.ty.nullable, "INTEGER PRIMARY KEY DESC is an ordinary nullable column");
        assert!(s.table("e").unwrap().column("id").unwrap().rowid_alias);
        let n = s.table("n").unwrap();
        assert!(!n.column("x").unwrap().has_default);
        assert!(n.column("y").unwrap().has_default);
    }

    #[test]
    fn read_only_opening_leaves_no_files_behind() {
        let dir = std::env::temp_dir().join(format!("yqlc_wal_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("w ?#%.db");
        let _ = std::fs::remove_file(&p);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch("PRAGMA journal_mode=wal; CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);").unwrap();
        }
        let before: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(introspect_sqlite(&p).unwrap().table("t").is_some());
        assert_eq!(count_sqlite(&p, "SELECT COUNT(*) FROM t").unwrap(), 1);
        let after: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(before, after);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_unique_keys_views_and_without_rowid() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE u (id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, n INT NOT NULL DEFAULT 0, a INT, b INT, UNIQUE(a, b));
             CREATE UNIQUE INDEX part ON u(n) WHERE n > 0;
             CREATE TABLE w (k INTEGER PRIMARY KEY, v TEXT) WITHOUT ROWID;
             CREATE VIEW vu AS SELECT id FROM u;",
        )
        .unwrap();
        let s = introspect_conn(&c).unwrap();
        let u = s.table("u").unwrap();
        assert!(u.column("n").unwrap().has_default);
        assert!(u.unique_keys.contains(&vec!["email".to_string()]));
        assert!(u.unique_keys.contains(&vec!["a".to_string(), "b".to_string()]));
        assert!(!u.unique_keys.contains(&vec!["n".to_string()]), "partial unique indexes are not conflict targets");
        assert!(!s.table("w").unwrap().column("k").unwrap().rowid_alias);
        assert!(s.table("vu").unwrap().is_view);
        assert!(!u.is_view);
    }
}
