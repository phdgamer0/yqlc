//! Compiles every program in `examples/` and runs the SQL it produces on Chinook.
//!
//! - every example must compile without errors or warnings (`info` impact notes are fine);
//! - every emitted statement is executed with rusqlite: read-only programs on the real database,
//!   opened read-only, and programs that write on a private copy, with foreign keys enforced;
//! - parameters of exported functions are bound with plausible values for their declared type;
//! - every program is also compiled at `-O0` and `-O2`, and all levels must return the same rows
//!   (programs that write run each level on its own copy).
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use yqlc::{FsLoader, Options, compile, render_human};

static COPY: AtomicUsize = AtomicUsize::new(0);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn chinook() -> PathBuf {
    root().join("test_db/Chinook_Sqlite.sqlite")
}

/// One emitted SQL statement, with the declared parameter types of its exported function.
struct Stmt {
    sql: String,
    params: Vec<String>,
}

/// Splits a generated `.sql` file into statements. A statement ends with the line that ends in
/// `;` (`CREATE TABLE` spans several lines); an exported function's statement is preceded by
/// `-- name:` and, if it has parameters, `-- params:`.
fn statements(sql: &str) -> Vec<Stmt> {
    let mut out = Vec::new();
    let mut params = Vec::new();
    let mut cur = String::new();
    for line in sql.lines() {
        if let Some(p) = line.strip_prefix("-- params: ") {
            // `?1 id i64, ?2 name String<120>?`: keep the type of each placeholder, in order
            params = p.split(", ").map(|one| one.split_whitespace().nth(2).expect("malformed params line").to_string()).collect();
        } else if !line.starts_with("--") && !line.trim().is_empty() {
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

/// A plausible argument for a parameter of type `ty` (nullable parameters get a non-null value).
fn arg(ty: &str) -> Value {
    let base = ty.trim_end_matches('?');
    let base = if base.starts_with("enum:") { base } else { base.split('<').next().unwrap() };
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
        other if other.starts_with("enum:") => Value::Text(other["enum:".len()..].to_string()),
        other => panic!("no test value for parameter type `{other}`"),
    }
}

fn run_all(conn: &Connection, stmts: &[Stmt], file: &str) -> Vec<Vec<Vec<Value>>> {
    let mut results = Vec::new();
    for s in stmts {
        let mut st = conn.prepare(&s.sql).unwrap_or_else(|e| panic!("{file}: bad SQL: {e}\n{}", s.sql));
        let args: Vec<Value> = s.params.iter().map(|t| arg(t)).collect();
        let n = st.column_count();
        let rows = st
            .query_map(rusqlite::params_from_iter(args), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())
            .and_then(|it| it.collect::<Result<Vec<Vec<Value>>, _>>())
            .unwrap_or_else(|e| panic!("{file}: SQL failed: {e}\n{}", s.sql));
        results.push(rows);
    }
    results
}

fn compile_example(path: &Path, opt_level: u8) -> Result<Vec<Stmt>, String> {
    let src = std::fs::read_to_string(path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy().to_string();
    let c = compile(&src, &name, &FsLoader { base_dir: path.parent().unwrap().to_path_buf() }, &Options { opt_level, ..Options::default() });
    if c.diags.iter().any(|d| d.severity != yqlc::diag::Severity::Info) {
        return Err(render_human(&c, &name, &src, false, false));
    }
    assert_eq!(c.outputs.len(), 1, "{name}: expected exactly one database");
    let mut stmts = statements(&c.outputs[0].sql);
    // an enum parameter gets its first value, from the manifest
    let manifest: serde_json::Value = serde_json::from_str(&c.outputs[0].manifest).unwrap();
    let enum_values: Vec<String> = manifest["queries"].as_array().unwrap().iter().flat_map(|q| q["params"].as_array().unwrap().iter()).filter_map(|p| p["values"].as_array().map(|v| v[0].as_str().unwrap().to_string())).collect();
    let mut next = enum_values.into_iter();
    for s in &mut stmts {
        for p in &mut s.params {
            if p.trim_end_matches('?') == "enum" {
                *p = format!("enum:{}", next.next().expect("an enum parameter is in the manifest"));
            }
        }
    }
    assert!(!stmts.is_empty(), "{name}: produced no SQL");
    Ok(stmts)
}

fn example_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("examples"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "yql"))
        .collect();
    files.sort();
    files
}

#[test]
fn examples_compile_and_run() {
    let files = example_files();
    assert!(files.len() >= 30, "found only {} examples", files.len());
    let mut failures = Vec::new();
    for path in &files {
        let file = path.file_name().unwrap().to_string_lossy().to_string();
        let stmts = match compile_example(path, 1) {
            Ok(s) => s,
            Err(diags) => {
                failures.push(format!("examples/{file} does not compile cleanly:\n{diags}"));
                continue;
            }
        };
        let ro = Connection::open_with_flags(chinook(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        // a statement that cannot be prepared yet uses a table the file creates: it writes
        let writes = stmts.iter().any(|s| ro.prepare(&s.sql).map(|st| !st.readonly()).unwrap_or(true));
        let run = |stmts: &[Stmt]| {
            if !writes {
                return run_all(&ro, stmts, &file);
            }
            let n = COPY.fetch_add(1, Ordering::SeqCst);
            let copy = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("examples_{}_{n}.sqlite", std::process::id()));
            std::fs::copy(chinook(), &copy).unwrap();
            let conn = Connection::open(&copy).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
            let out = run_all(&conn, stmts, &file);
            drop(conn);
            let _ = std::fs::remove_file(copy);
            out
        };
        let o1 = run(&stmts);
        for level in [0, 2] {
            let other = compile_example(path, level).unwrap_or_else(|d| panic!("{file} fails at -O{level}:\n{d}"));
            // `now()` differs between runs; compare only programs that don't read the clock
            if run(&other) != o1 && !stmts.iter().any(|s| s.sql.contains("'now'")) {
                failures.push(format!("examples/{file}: -O{level} and -O1 return different rows"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn readme_lists_every_example() {
    let readme = std::fs::read_to_string(root().join("examples/README.md")).unwrap();
    for path in example_files() {
        let file = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(readme.contains(&format!("({file})")), "examples/README.md does not link {file}");
    }
}
