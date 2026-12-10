//! The same YQL on SQLite and on PostgreSQL must return the same rows (docs/SPEC.md §33).
//!
//! Needs a server: set `YQLC_PG_URL` (as for `tests/pg.rs`). Each SQLite database a program reads
//! is copied into a fresh PostgreSQL database with the same names and the PostgreSQL types of its
//! YQL types; the program is compiled for both (only the directive differs), every query runs on
//! both, and the rows are compared. Programs that write are skipped: PostgreSQL compiles queries
//! only, for now.
//!
//! `YQLC_DIFF_EXTRA` may name a directory with more programs: `sets/<name>/db.sqlite` and
//! `answers/<name>/*.yql`, each program reading `sqlite("./db.sqlite")`.
#![cfg(feature = "postgres")]
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use yqlc::check::SchemaLoader;
use yqlc::schema::Schema;
use yqlc::types::Base;
use yqlc::{FsLoader, Options, compile};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Reads PostgreSQL schemas from the copies made for this run, and everything else from disk.
struct Loader {
    fs: FsLoader,
    copies: HashMap<PathBuf, Schema>,
}

impl SchemaLoader for Loader {
    fn load(&self, dialect: &str, conn: &str) -> Result<Schema, String> {
        if dialect != "postgres" {
            return self.fs.load(dialect, conn);
        }
        let path = std::fs::canonicalize(self.fs.base_dir.join(conn)).map_err(|e| e.to_string())?;
        self.copies.get(&path).cloned().ok_or_else(|| "no copy of this database".to_string())
    }
    fn read_module(&self, path: &str) -> Result<(String, String), String> {
        self.fs.read_module(path).map(|(id, text)| (id, text.replace("= sqlite(", "= postgres(")))
    }
}

fn lit(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        Value::Integer(i) => format!("'{i}'"),
        Value::Real(r) => format!("'{r}'"),
        Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Blob(b) => format!("'\\x{}'", b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
    }
}

fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn idents(cols: &[String]) -> String {
    cols.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ")
}

/// Copies the SQLite database at `path` into the fresh database `db` of the server at `url`.
/// A table whose rows PostgreSQL refuses (SQLite stores any value in any column) is left out.
fn copy_database(path: &Path, url: &str, db: &str) -> Schema {
    let model = yqlc::schema::introspect_sqlite(path).unwrap();
    let mut admin = postgres::Client::connect(url, postgres::NoTls).unwrap();
    admin.batch_execute(&format!("drop database if exists {db}")).unwrap();
    // byte order and ASCII case rules, as SQLite has
    admin.batch_execute(&format!("create database {db} template template0 lc_collate 'C' lc_ctype 'C'")).unwrap();
    let db_url = format!("{}/{db}", url.rsplit_once('/').unwrap().0);
    let mut pg = postgres::Client::connect(&db_url, postgres::NoTls).unwrap();
    let lite = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut made: Vec<&str> = Vec::new();
    for t in model.tables.iter().filter(|t| !t.is_view) {
        let mut cols = Vec::new();
        let mut names = Vec::new();
        let mut script = String::new();
        for c in &t.columns {
            let ty = match &c.ty.base {
                Base::Str(Some(n)) => format!("varchar({n})"),
                Base::Enum(m) => {
                    let name = ident(&format!("{}_{}", t.name, c.name));
                    script.push_str(&format!("create type {name} as enum ({});\n", m.iter().map(|s| format!("'{}'", s.replace('\'', "''"))).collect::<Vec<_>>().join(", ")));
                    name
                }
                b => match yqlc::transpiler::pg_type(b) {
                    Some(t) => t.to_string(),
                    None => continue,
                },
            };
            cols.push(format!("{} {ty}{}", ident(&c.name), if c.ty.nullable { "" } else { " not null" }));
            names.push(c.name.clone());
        }
        let pk: Vec<String> = t.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
        if !pk.is_empty() {
            cols.push(format!("primary key ({})", idents(&pk)));
        }
        for u in t.unique_keys.iter().filter(|u| **u != pk && u.iter().all(|c| names.contains(c))) {
            cols.push(format!("unique ({})", idents(u)));
        }
        script.push_str(&format!("create table {} ({});\n", ident(&t.name), cols.join(", ")));
        let mut st = lite.prepare(&format!("select {} from {}", idents(&names), ident(&t.name))).unwrap();
        let mut rows = st.query([]).unwrap();
        let mut batch = Vec::new();
        while let Some(r) = rows.next().unwrap() {
            let vals: Vec<String> = (0..names.len()).map(|i| lit(&r.get::<_, Value>(i).unwrap())).collect();
            batch.push(format!("({})", vals.join(", ")));
        }
        for chunk in batch.chunks(500) {
            script.push_str(&format!("insert into {} values {};\n", ident(&t.name), chunk.join(", ")));
        }
        for i in t.indexes.iter().filter(|i| i.iter().all(|c| names.contains(c))) {
            script.push_str(&format!("create index on {} ({});\n", ident(&t.name), idents(i)));
        }
        match pg.batch_execute(&format!("begin;\n{script}commit;")) {
            Ok(()) => made.push(&t.name),
            Err(e) => {
                eprintln!("{db}: table `{}` is not copied: {e}", t.name);
                pg.batch_execute("rollback").unwrap();
            }
        }
    }
    for t in model.tables.iter().filter(|t| made.contains(&t.name.as_str())) {
        for f in t.fks.iter().filter(|f| made.contains(&f.table.as_str())) {
            let to = if f.to.is_empty() { String::new() } else { format!(" ({})", idents(&f.to)) };
            let action = if f.follows_deletes { " on delete cascade" } else { "" };
            // (SQLite does not check references unless asked to: the rows may break them)
            let _ = pg.batch_execute(&format!("alter table {} add foreign key ({}) references {}{to}{action}", ident(&t.name), idents(&f.from), ident(&f.table)));
        }
    }
    yqlc::pg::schema_from_snapshot(&yqlc::pg::pull(&db_url).unwrap()).unwrap()
}

struct Stmt {
    sql: String,
    params: Vec<String>,
}

/// The statements of a generated `.sql` file (see `tests/examples.rs`).
fn statements(sql: &str) -> Vec<Stmt> {
    let mut out = Vec::new();
    let mut params = Vec::new();
    let mut cur = String::new();
    for line in sql.lines() {
        if let Some(p) = line.strip_prefix("-- params: ") {
            params = p.split(", ").map(|one| one.split_whitespace().nth(2).expect("malformed params line").to_string()).collect();
        }
        else if !line.starts_with("--") && !line.trim().is_empty() {
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(line);
            if line.ends_with(';') {
                out.push(Stmt { sql: std::mem::take(&mut cur), params: std::mem::take(&mut params) });
            }
        }
    }
    out
}

/// A plausible argument for a parameter of type `ty`.
fn arg(ty: &str) -> Value {
    let base = ty.trim_end_matches('?');
    let base = if base.starts_with("enum") { base } else { base.split('<').next().unwrap() };
    match base {
        "i32" | "i64" => Value::Integer(1),
        "bool" => Value::Integer(0),
        "f64" => Value::Real(1.5),
        "Decimal" => Value::Real(0.99),
        "String" => Value::Text("a".into()),
        "Date" => Value::Text("2024-01-01".into()),
        "Time" => Value::Text("12:00:00".into()),
        "DateTime" => Value::Text("2024-01-01 00:00:00".into()),
        "Uuid" => Value::Text("0f8fad5b-d9cb-469f-a165-70867728950e".into()),
        "Bytes" => Value::Blob(b"x".to_vec()),
        _ => Value::Text("a".into()),
    }
}

fn run_sqlite(conn: &Connection, s: &Stmt) -> Result<Vec<Vec<Value>>, String> {
    let mut st = conn.prepare(&s.sql).map_err(|e| e.to_string())?;
    let args: Vec<Value> = s.params.iter().map(|t| arg(t)).collect();
    let n = st.column_count();
    let mut rows = st.query(rusqlite::params_from_iter(args)).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        out.push((0..n).map(|i| r.get::<_, Value>(i).unwrap()).collect());
    }
    Ok(out)
}

/// The fields of a row written as text (`(1,"a b",t,)`): `None` is NULL.
fn record(text: &str) -> Vec<Option<String>> {
    let inner: Vec<char> = text[1..text.len() - 1].chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        if i < inner.len() && inner[i] == '"' {
            let mut s = String::new();
            i += 1;
            while i < inner.len() {
                match inner[i] {
                    '"' if inner.get(i + 1) == Some(&'"') => {
                        s.push('"');
                        i += 2;
                    }
                    '\\' if inner.get(i + 1).is_some() => {
                        s.push(inner[i + 1]);
                        i += 2;
                    }
                    '"' => {
                        i += 1;
                        break;
                    }
                    c => {
                        s.push(c);
                        i += 1;
                    }
                }
            }
            out.push(Some(s));
        }
        else {
            let start = i;
            while i < inner.len() && inner[i] != ',' {
                i += 1;
            }
            let s: String = inner[start..i].iter().collect();
            out.push(if s.is_empty() { None } else { Some(s) });
        }
        if i >= inner.len() {
            break;
        }
        i += 1; // the comma
        if i == inner.len() {
            out.push(None);
            break;
        }
    }
    out
}

fn run_pg(pg: &mut postgres::Client, s: &Stmt) -> Result<Vec<Vec<Option<String>>>, String> {
    let msg = |e: postgres::Error| e.as_db_error().map(|d| d.message().to_string()).unwrap_or_else(|| e.to_string());
    let _ = pg.batch_execute("deallocate all");
    pg.batch_execute(&format!("prepare p as select yqlc_row::text from ({}) as yqlc_row", s.sql.trim_end().trim_end_matches(';'))).map_err(msg)?;
    let args: Vec<String> = s.params.iter().map(|t| lit(&arg(t))).collect();
    let exec = if args.is_empty() { "execute p".to_string() } else { format!("execute p({})", args.join(", ")) };
    let mut out = Vec::new();
    for m in pg.simple_query(&exec).map_err(msg)? {
        if let postgres::SimpleQueryMessage::Row(r) = m {
            let text = r.get(0).unwrap();
            assert!(text.len() >= 2, "not a row: {text:?}\n{}", s.sql);
            out.push(record(text));
        }
    }
    Ok(out)
}

/// A date or time as PostgreSQL writes it. The SQLite databases also hold `2025-08-01T01:00:00`,
/// a date alone in a `DateTime` column, and fractions that end in zeros.
fn time_text(s: &str) -> String {
    let b = s.as_bytes();
    let mut s = s.to_string();
    if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' && b[..4].iter().all(u8::is_ascii_digit) {
        s = s.replacen('T', " ", 1);
        if s.len() == 10 {
            s.push_str(" 00:00:00");
        }
    }
    if s.contains(':') && s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

fn same_value(a: &Value, b: &Option<String>) -> bool {
    let close = |x: f64, y: f64| x == y || (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0);
    match (a, b) {
        (Value::Null, None) => true,
        (_, None) | (Value::Null, _) => false,
        // an integer exactly; a whole `Decimal` is an integer in SQLite and `2.00` in PostgreSQL
        (Value::Integer(i), Some(s)) => *s == i.to_string() || (*i == 1 && s == "t") || (*i == 0 && s == "f") || (s.contains('.') && s.parse::<f64>().is_ok_and(|f| f == *i as f64)),
        (Value::Real(r), Some(s)) => s.parse::<f64>().is_ok_and(|f| close(f, *r)),
        (Value::Text(t), Some(s)) => t == s || time_text(t) == time_text(s),
        (Value::Blob(x), Some(s)) => *s == format!("\\x{}", x.iter().map(|b| format!("{b:02x}")).collect::<String>()),
    }
}

fn same_row(a: &[Value], b: &[Option<String>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_value(x, y))
}

#[derive(PartialEq)]
enum Same {
    Yes,
    /// The same rows in another order.
    Reordered,
    No,
}

fn compare(a: &[Vec<Value>], b: &[Vec<Option<String>>]) -> Same {
    if a.len() != b.len() {
        return Same::No;
    }
    if a.iter().zip(b).all(|(x, y)| same_row(x, y)) {
        return Same::Yes;
    }
    let mut taken = vec![false; b.len()];
    for x in a {
        match (0..b.len()).find(|&j| !taken[j] && same_row(x, &b[j])) {
            Some(j) => taken[j] = true,
            None => return Same::No,
        }
    }
    Same::Reordered
}

#[derive(Default)]
struct Report {
    same: usize,
    both_fail: usize,
    unordered: usize,
    skipped: Vec<String>,
    differ: Vec<String>,
}

struct Run {
    url: String,
    copies: HashMap<PathBuf, (String, Schema)>,
    report: Report,
}

impl Run {
    /// Compiles `src` (in `dir`) for both dialects, runs its queries on both, and compares.
    /// `strict`: ordered rows must come in the same order (the program's sort keys have no ties).
    fn program(&mut self, label: &str, dir: &Path, src: &str, strict: bool) {
        // every optimizer level: its rewrites must hold on both
        for level in 0..=2 {
            self.program_at(&format!("{label} -O{level}"), dir, src, strict, level);
        }
    }

    fn program_at(&mut self, label: &str, dir: &Path, src: &str, strict: bool, opt_level: u8) {
        let fs = FsLoader { base_dir: dir.to_path_buf() };
        let opts = Options { impact: Some(false), opt_level, ..Options::default() };
        let lite = compile(src, label, &fs, &opts);
        let failed = |c: &yqlc::Compiled| c.diags.iter().find(|d| d.severity == yqlc::diag::Severity::Error).map(|d| format!("{}: {}", d.code_str(), d.message));
        if let Some(e) = failed(&lite) {
            self.report.skipped.push(format!("{label}: sqlite: {e}"));
            return;
        }
        for o in &lite.outputs {
            // only queries compile for PostgreSQL so far
            if statements(&o.sql).iter().any(|s| !s.sql.starts_with("SELECT") && !s.sql.starts_with("WITH")) {
                self.report.skipped.push(format!("{label}: writes"));
                return;
            }
            if o.conn == ":memory:" {
                self.report.skipped.push(format!("{label}: reads a database in memory"));
                return;
            }
            let path = std::fs::canonicalize(dir.join(&o.conn)).unwrap();
            if !self.copies.contains_key(&path) {
                let db = format!("yqlc_diff_{}", self.copies.len());
                let schema = copy_database(&path, &self.url, &db);
                self.copies.insert(path, (db, schema));
            }
        }
        let loader = Loader { fs: FsLoader { base_dir: dir.to_path_buf() }, copies: self.copies.iter().map(|(p, (_, s))| (p.clone(), s.clone())).collect() };
        let pg = compile(&src.replace("= sqlite(", "= postgres("), label, &loader, &opts);
        if let Some(e) = failed(&pg) {
            // only queries compile for PostgreSQL so far
            if e.starts_with("E0110") {
                self.report.skipped.push(format!("{label}: {e}"));
            }
            else {
                self.report.differ.push(format!("{label}: compiles for SQLite, but not for PostgreSQL: {e}"));
            }
            return;
        }
        for (a, b) in lite.outputs.iter().zip(&pg.outputs) {
            let path = std::fs::canonicalize(dir.join(&a.conn)).unwrap();
            let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let db_url = format!("{}/{}", self.url.rsplit_once('/').unwrap().0, self.copies[&path].0);
            let mut client = postgres::Client::connect(&db_url, postgres::NoTls).unwrap();
            let (sa, sb) = (statements(&a.sql), statements(&b.sql));
            assert_eq!(sa.len(), sb.len(), "{label}: the two outputs have different statements");
            for (n, (x, y)) in sa.iter().zip(&sb).enumerate() {
                let what = format!("{label} #{}", n + 1);
                // a parallel plan runs uncorrelated subqueries first, needed or not: same rows
                client.batch_execute("set debug_parallel_query = on").unwrap();
                let parallel = run_pg(&mut client, y);
                client.batch_execute("reset debug_parallel_query").unwrap();
                let plain = run_pg(&mut client, y);
                if parallel != plain {
                    self.report.differ.push(format!("{what}: a parallel plan gives another result\n  plain: {plain:?}\n  parallel: {parallel:?}\n  postgres: {}", y.sql));
                    continue;
                }
                match (run_sqlite(&conn, x), plain) {
                    (Ok(ra), Ok(rb)) => match compare(&ra, &rb) {
                        Same::Yes => self.report.same += 1,
                        Same::Reordered if !strict || !y.sql.contains("ORDER BY") => self.report.same += 1,
                        // a limit may keep other rows where the order leaves a choice
                        Same::No if !strict && y.sql.contains(" LIMIT ") && ra.len() == rb.len() => self.report.unordered += 1,
                        Same::Reordered => self.report.differ.push(format!("{what}: the rows come in another order\n  sqlite: {}\n  postgres: {}", x.sql, y.sql)),
                        Same::No => {
                            let first = ra.iter().zip(&rb).find(|(p, q)| !same_row(p, q));
                            self.report.differ.push(format!("{what}: {} rows on SQLite, {} on PostgreSQL; first difference: {first:?}\n  sqlite: {}\n  postgres: {}", ra.len(), rb.len(), x.sql, y.sql));
                        }
                    },
                    // (a check of YQL's own on both; anything else is a difference)
                    (Err(a), Err(b)) if a.contains("yqlc:") && b.contains("yqlc:") => self.report.both_fail += 1,
                    (Err(a), Err(b)) => self.report.differ.push(format!("{what}: SQLite fails ({a}), PostgreSQL fails ({b})\n  sqlite: {}\n  postgres: {}", x.sql, y.sql)),
                    (Ok(r), Err(e)) => self.report.differ.push(format!("{what}: {} rows on SQLite, PostgreSQL fails: {e}\n  sqlite: {}\n  postgres: {}", r.len(), x.sql, y.sql)),
                    (Err(e), Ok(r)) => self.report.differ.push(format!("{what}: SQLite fails ({e}), {} rows on PostgreSQL\n  sqlite: {}\n  postgres: {}", r.len(), x.sql, y.sql)),
                }
            }
        }
    }

    fn dir(&mut self, dir: &Path, strict: bool) {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "yql")).collect();
        files.sort();
        for f in files {
            let label = f.strip_prefix(root()).unwrap_or(&f).display().to_string();
            self.program(&label, dir, &std::fs::read_to_string(&f).unwrap(), strict);
        }
    }
}

#[test]
fn record_text() {
    assert_eq!(record("(1,\"a b\",t,)"), [Some("1".into()), Some("a b".into()), Some("t".into()), None]);
    assert_eq!(record("(,\"\",\"q\"\"x\\\\\")"), [None, Some(String::new()), Some("q\"x\\".into())]);
    assert_eq!(record("()"), [None]);
}

#[test]
fn sqlite_and_postgres_return_the_same_rows() {
    let Ok(url) = std::env::var("YQLC_PG_URL") else {
        eprintln!("skipped: YQLC_PG_URL is not set");
        return;
    };
    let mut run = Run { url, copies: HashMap::new(), report: Report::default() };
    run.dir(&root().join("examples"), false);
    run.dir(&root().join("docs"), false);
    run.dir(&root().join("tests/pg_diff"), true);
    if let Ok(extra) = std::env::var("YQLC_DIFF_EXTRA") {
        let extra = PathBuf::from(extra);
        let mut sets: Vec<PathBuf> = std::fs::read_dir(extra.join("answers")).unwrap().map(|e| e.unwrap().path()).collect();
        sets.sort();
        for answers in sets {
            let set = extra.join("sets").join(answers.file_name().unwrap());
            let mut files: Vec<PathBuf> = std::fs::read_dir(&answers).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "yql")).collect();
            files.sort();
            for f in files {
                let label = format!("{}/{}", set.file_name().unwrap().to_string_lossy(), f.file_name().unwrap().to_string_lossy());
                run.program(&label, &set, &std::fs::read_to_string(&f).unwrap(), false);
            }
        }
    }
    let r = &run.report;
    eprintln!("{} queries return the same rows; {} fail on both; {} limited where the order leaves a choice; {} programs skipped", r.same, r.both_fail, r.unordered, r.skipped.len());
    if std::env::var("YQLC_DIFF_VERBOSE").is_ok() {
        for s in &r.skipped {
            eprintln!("skipped: {s}");
        }
    }
    assert!(r.differ.is_empty(), "{} differences:\n{}", r.differ.len(), r.differ.join("\n"));
    assert!(r.same > 800, "too few queries ran: {}", r.same);
}
