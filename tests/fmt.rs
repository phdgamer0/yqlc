//! `yqlc fmt` (docs/SPEC.md §30): formatting keeps the code, settles in one pass, and its SQL
//! still runs and returns the same rows.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use yqlc::fmt::{Config, KeywordCase, Lang, format};
use yqlc::{FsLoader, Options, compile};

static COPY: AtomicUsize = AtomicUsize::new(0);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn yql_files() -> Vec<PathBuf> {
    let mut v = Vec::new();
    for dir in ["examples", "examples/lib", "docs"] {
        for e in std::fs::read_dir(root().join(dir)).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "yql") {
                v.push(p);
            }
        }
    }
    v.sort();
    v
}

fn sql_of(src: &str, path: &Path) -> Vec<String> {
    let c = compile(src, "x.yql", &FsLoader { base_dir: path.parent().unwrap().to_path_buf() }, &Options::default());
    c.outputs.iter().map(|o| o.sql.clone()).collect()
}

#[test]
fn yql_files_format_stably_and_compile_the_same() {
    let cfg = Config::default();
    let files = yql_files();
    assert!(files.len() > 50);
    for p in files {
        let src = std::fs::read_to_string(&p).unwrap();
        let once = format(&src, Lang::Yql, &cfg).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        let twice = format(&once, Lang::Yql, &cfg).unwrap();
        assert_eq!(once, twice, "{} is not stable", p.display());
        assert_eq!(sql_of(&src, &p), sql_of(&once, &p), "{} compiles differently once formatted", p.display());
        // narrow and wide layouts keep the code too
        for (w, i) in [(40, 2), (200, 8)] {
            let c = Config { max_width: w, indent_width: i, ..cfg.clone() };
            let f = format(&src, Lang::Yql, &c).unwrap_or_else(|e| panic!("{} at width {w}: {e}", p.display()));
            assert_eq!(f, format(&f, Lang::Yql, &c).unwrap(), "{} is not stable at width {w}", p.display());
        }
    }
}

#[test]
fn book_examples_format_stably() {
    let book = std::fs::read_to_string(root().join("docs/BOOK.md")).unwrap();
    let mut n = 0;
    let mut lines = book.lines();
    while let Some(l) = lines.next() {
        if !l.starts_with("```yql") {
            continue;
        }
        let code: String = lines.by_ref().take_while(|l| !l.starts_with("```")).map(|l| format!("{l}\n")).collect();
        // examples of syntax errors may not have balanced brackets
        let Ok(once) = format(&code, Lang::Yql, &Config::default()) else { continue };
        assert_eq!(once, format(&once, Lang::Yql, &Config::default()).unwrap(), "not stable:\n{code}");
        n += 1;
    }
    assert!(n > 100, "only {n} book examples");
}

/// The statements of a SQL file: a statement ends with a line that ends with `;`.
fn statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in sql.lines() {
        if line.trim_start().starts_with("--") && cur.is_empty() || line.trim().is_empty() {
            continue;
        }
        cur.push_str(line);
        cur.push('\n');
        if line.trim_end().ends_with(';') && !line.trim_start().starts_with("--") {
            out.push(std::mem::take(&mut cur));
        }
    }
    out
}

/// Runs the statements on a fresh copy of Chinook; statements with parameters are only prepared.
fn run(sql: &str, name: &str) -> Vec<Vec<Vec<Value>>> {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let db = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fmt_{}_{n}.sqlite", std::process::id()));
    std::fs::copy(root().join("test_db/Chinook_Sqlite.sqlite"), &db).unwrap();
    let conn = Connection::open(&db).unwrap();
    let mut out = Vec::new();
    for s in statements(sql) {
        let mut st = conn.prepare(&s).unwrap_or_else(|e| panic!("{name}: {e}\n{s}"));
        if st.parameter_count() > 0 {
            continue;
        }
        let cols = st.column_count();
        let rows: Vec<Vec<Value>> = st.query_map([], |r| (0..cols).map(|i| r.get(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap_or_default();
        // `now()` differs between runs
        if !s.contains("'now'") {
            out.push(rows);
        }
    }
    drop(conn);
    let _ = std::fs::remove_file(db);
    out
}

#[test]
fn generated_sql_formats_stably_and_runs_the_same() {
    let mut checked = 0;
    for p in yql_files().into_iter().filter(|p| p.parent().is_some_and(|d| d.ends_with("examples"))) {
        let src = std::fs::read_to_string(&p).unwrap();
        for sql in sql_of(&src, &p) {
            let name = p.display().to_string();
            for case in [KeywordCase::Upper, KeywordCase::Lower] {
                let cfg = Config { sql_keyword_case: case, ..Config::default() };
                let once = format(&sql, Lang::Sql, &cfg).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(once, format(&once, Lang::Sql, &cfg).unwrap(), "{name}: the SQL is not stable");
                if case == KeywordCase::Upper {
                    assert_eq!(run(&sql, &name), run(&once, &name), "{name}: the formatted SQL returns other rows");
                }
            }
            checked += 1;
        }
    }
    assert!(checked >= 45, "{checked}");
}

#[test]
fn what_cannot_be_formatted_is_left_alone() {
    let cfg = Config::default();
    for bad in ["M.T.where(.a == 1!;", "M.T.where(.a == \"x)!;", "fn f() = { ];"] {
        assert!(format(bad, Lang::Yql, &cfg).is_err(), "{bad}");
    }
    for bad in ["select (1;", "select 'x;", "select 1 /* x"] {
        assert!(format(bad, Lang::Sql, &cfg).is_err(), "{bad}");
    }
    // empty files and files of comments only
    assert_eq!(format("", Lang::Yql, &cfg).unwrap(), "");
    assert_eq!(format("-- only\n\n\n-- comments", Lang::Yql, &cfg).unwrap(), "-- only\n\n-- comments\n");
    assert_eq!(format("  ", Lang::Sql, &cfg).unwrap(), "");
}

#[test]
fn the_command_line() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fmt_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub/.hidden")).unwrap();
    std::fs::write(dir.join("a.yql"), "M.T.where( .a==1 ).select(.b)!;\n").unwrap();
    std::fs::write(dir.join("sub/b.sql"), "select a,b from t where x=1;\n").unwrap();
    std::fs::write(dir.join("sub/.hidden/c.yql"), "M.T.where( .a==1 )!;\n").unwrap();
    std::fs::write(dir.join("sub/yqlfmt.toml"), "sql_keyword_case = \"lower\"\n").unwrap();
    let yqlc = |args: &[&str]| std::process::Command::new(env!("CARGO_BIN_EXE_yqlc")).args(["fmt"]).args(args).arg(&dir).output().unwrap();
    let check = yqlc(&["--check"]);
    assert_eq!(check.status.code(), Some(1));
    let listed = String::from_utf8(check.stdout).unwrap();
    assert!(listed.contains("a.yql") && listed.contains("b.sql") && !listed.contains("c.yql"), "{listed}");
    assert_eq!(yqlc(&[]).status.code(), Some(0));
    assert_eq!(std::fs::read_to_string(dir.join("a.yql")).unwrap(), "M.T.where(.a == 1).select(.b)!;\n");
    assert_eq!(std::fs::read_to_string(dir.join("sub/b.sql")).unwrap(), "select a, b from t where x = 1;\n");
    assert_eq!(yqlc(&["--check"]).status.code(), Some(0));
    // a broken file is reported and left as it is
    std::fs::write(dir.join("a.yql"), "M.T.where(.a == 1!;\n").unwrap();
    assert_eq!(yqlc(&[]).status.code(), Some(2));
    assert_eq!(std::fs::read_to_string(dir.join("a.yql")).unwrap(), "M.T.where(.a == 1!;\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_repository_is_formatted() {
    // CI runs `yqlc fmt --check examples docs`; this says so before pushing
    for p in yql_files() {
        let src = std::fs::read_to_string(&p).unwrap();
        let cfg = yqlc::fmt::Config::find(&p).map(|c| Config::parse(&std::fs::read_to_string(c).unwrap()).unwrap()).unwrap_or_default();
        assert_eq!(format(&src, Lang::Yql, &cfg).unwrap(), src, "{} is not formatted: run `cargo run -- fmt {}`", p.display(), p.display());
    }
}

#[test]
fn minus_minus_and_slash_star_are_not_glued_into_comments() {
    let cfg = Config::default();
    assert!(format("alias a = - -5;\n", Lang::Yql, &cfg).is_ok());
    assert!(format("SELECT - -1;\n", Lang::Sql, &cfg).is_ok());
    assert!(format("SELECT 4 / (*);\n", Lang::Sql, &cfg).is_ok());
}

#[test]
fn deeply_nested_sql_is_refused_quickly() {
    let src = format!("SELECT {}1{};\n", "(".repeat(8000), ")".repeat(8000));
    let t = std::time::Instant::now();
    assert!(format(&src, Lang::Sql, &Config::default()).is_err());
    assert!(t.elapsed().as_secs() < 5);
}
