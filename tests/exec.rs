//! End-to-end tests: compile YQL, run the generated SQL on real SQLite databases, and compare the
//! results with independently computed expectations.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::{Path, PathBuf};
use yqlc::{FsLoader, Options, compile};

fn chinook() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"))
}

/// Compiles `body` against `db` and returns the SQL statements (one per fired statement).
fn sql_for(db: &Path, body: &str, opt: u8) -> Vec<String> {
    let src = format!("#DB = sqlite(\"{}\");\n{body}\n", db.display());
    let c = compile(&src, "test.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { opt_level: opt, ..Options::default() });
    let rendered = yqlc::render_human(&c, "test.yql", &src, false, false);
    assert!(c.diags.is_empty(), "unexpected diagnostics:\n{rendered}");
    let sql = &c.outputs[0].sql;
    sql.lines().filter(|l| !l.starts_with("--") && !l.trim().is_empty()).map(str::to_string).collect()
}

fn rows(conn: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut st = conn.prepare(sql).unwrap_or_else(|e| panic!("invalid SQL generated: {e}\n{sql}"));
    let n = st.column_count();
    st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Runs one fired statement at every optimizer level and checks they agree.
fn run_on(db: &Path, body: &str) -> Vec<Vec<Value>> {
    let conn = Connection::open(db).unwrap();
    let mut results = Vec::new();
    for opt in [0, 1, 2] {
        let stmts = sql_for(db, body, opt);
        assert_eq!(stmts.len(), 1, "expected one statement: {stmts:?}");
        results.push(rows(&conn, &stmts[0]));
    }
    assert_eq!(results[0], results[1], "-O0 and -O1 disagree for {body}");
    assert_eq!(results[1], results[2], "-O1 and -O2 disagree for {body}");
    results.pop().unwrap()
}

fn run(body: &str) -> Vec<Vec<Value>> {
    run_on(&chinook(), body)
}

fn reference(sql: &str) -> Vec<Vec<Value>> {
    rows(&Connection::open(chinook()).unwrap(), sql)
}

fn text(v: &Value) -> String {
    match v {
        Value::Text(s) => s.clone(),
        other => panic!("expected text, got {other:?}"),
    }
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Integer(i) => *i,
        other => panic!("expected integer, got {other:?}"),
    }
}

fn all_names() -> Vec<String> {
    reference("SELECT Name FROM Track ORDER BY TrackId").iter().map(|r| text(&r[0])).collect()
}

#[test]
fn where_select_order_limit() {
    let got = run("DB.Track.where(.Milliseconds > 300000 && .GenreId.is_some()).order_by(.Milliseconds.desc(), .TrackId).limit(5).offset(2).select(.TrackId, .Name)!;");
    let want = reference("SELECT TrackId, Name FROM Track WHERE Milliseconds > 300000 AND GenreId IS NOT NULL ORDER BY Milliseconds DESC, TrackId LIMIT 5 OFFSET 2");
    assert_eq!(got, want);
}

#[test]
fn all_rows_all_cols_returns_whole_table() {
    let got = run("DB.Genre.all_rows().all_cols()!;");
    assert_eq!(got, reference("SELECT GenreId, Name FROM Genre"));
}

#[test]
fn offset_without_limit() {
    let got = run("DB.Genre.all_rows().order_by(.GenreId).offset(20).select(.GenreId)!;");
    assert_eq!(got, reference("SELECT GenreId FROM Genre ORDER BY GenreId LIMIT -1 OFFSET 20"));
    assert!(!got.is_empty());
}

#[test]
fn first_returns_one_row() {
    let got = run("DB.Track.where(.TrackId == 42).all_cols().first()!;");
    assert_eq!(got.len(), 1);
    assert_eq!(int(&got[0][0]), 42);
}

#[test]
fn string_matching_is_case_sensitive_and_literal() {
    let names = all_names();
    for (method, needle) in [("contains", "Night"), ("contains", "night"), ("starts_with", "The"), ("starts_with", "the"), ("ends_with", "Blues"), ("contains", "%"), ("contains", "_")] {
        let got: Vec<String> = run(&format!("DB.Track.where(.Name.{method}(\"{needle}\")).order_by(.TrackId).select(.Name)!;")).iter().map(|r| text(&r[0])).collect();
        let want: Vec<String> = names
            .iter()
            .filter(|n| match method {
                "contains" => n.contains(needle),
                "starts_with" => n.starts_with(needle),
                _ => n.ends_with(needle),
            })
            .cloned()
            .collect();
        assert_eq!(got, want, ".{method}(\"{needle}\")");
    }
}

#[test]
fn string_matching_with_column_argument() {
    // every name contains, starts with and ends with itself
    let n = all_names().len();
    for m in ["contains", "starts_with", "ends_with"] {
        assert_eq!(run(&format!("DB.Track.where(.Name.{m}(.Name)).select(.TrackId)!;")).len(), n, "{m}");
    }
}

#[test]
fn like_is_case_sensitive() {
    let names = all_names();
    let got: Vec<String> = run("DB.Track.where(.Name.like(\"Love%\")).order_by(.TrackId).select(.Name)!;").iter().map(|r| text(&r[0])).collect();
    let want: Vec<String> = names.iter().filter(|n| n.starts_with("Love")).cloned().collect();
    assert_eq!(got, want);
    let got = run("DB.Track.where(.Name.like(\"love%\")).select(.Name)!;");
    assert_eq!(got.len(), names.iter().filter(|n| n.starts_with("love")).count());
    // `_` matches exactly one character
    let got: Vec<String> = run("DB.Track.where(.Name.like(\"_ove\")).select(.Name)!;").iter().map(|r| text(&r[0])).collect();
    assert!(got.iter().all(|n| n.chars().count() == 4 && n.ends_with("ove")));
}

#[test]
fn floor_division_matches_math() {
    let got = run("DB.Track.where(.TrackId < 50).order_by(.TrackId).select(.Milliseconds, (0 - .Milliseconds) // 1000 as neg, .Milliseconds // 1000 as pos, .Milliseconds // -7 as negdiv)!;");
    assert!(!got.is_empty());
    for r in got {
        let ms = int(&r[0]);
        assert_eq!(int(&r[1]), (-ms).div_euclid(1000), "-{ms} // 1000");
        assert_eq!(int(&r[2]), ms.div_euclid(1000));
        assert_eq!(int(&r[3]), (ms as f64 / -7.0).floor() as i64, "{ms} // -7");
    }
}

#[test]
fn constant_folding_agrees_with_sqlite() {
    for (expr, want) in [("-7 // 2", -4), ("7 // -2", -4), ("-7 / 2", -3), ("-7 % 2", -1), ("1000 * 60 + 5", 60005), ("-(3 - 10)", 7)] {
        let got = run(&format!("DB.Genre.where(.GenreId == 1).select({expr} as v)!;"));
        assert_eq!(int(&got[0][0]), want, "{expr}");
    }
}

#[test]
fn nulls_sort_last_in_both_directions() {
    for dir in ["", ".desc()"] {
        let got = run(&format!("DB.Track.all_rows().order_by(.Composer{dir}, .TrackId).select(.Composer)!;"));
        let first_null = got.iter().position(|r| r[0] == Value::Null).expect("Chinook has NULL composers");
        assert!(got[first_null..].iter().all(|r| r[0] == Value::Null), "NULLs not last for order {dir}");
    }
}

#[test]
fn coalesce_and_null_checks() {
    let got = run("DB.Track.where((.Composer ?? \"\") == \"AC/DC\").select(.TrackId)!;");
    assert_eq!(got, reference("SELECT TrackId FROM Track WHERE Composer = 'AC/DC'"));
    let got = run("DB.Track.where(.Composer.is_null()).select(.TrackId)!;");
    assert_eq!(got, reference("SELECT TrackId FROM Track WHERE Composer IS NULL"));
}

#[test]
fn in_between_distinct() {
    assert_eq!(run("DB.Track.where(.TrackId.in([3, 1, 2])).select(.TrackId)!;"), reference("SELECT TrackId FROM Track WHERE TrackId IN (1,2,3)"));
    assert_eq!(run("DB.Track.where(.TrackId.between(10, 12)).select(.TrackId)!;").len(), 3);
    let got = run("DB.Track.where(.TrackId < 100).distinct().select(.AlbumId)!;");
    assert_eq!(got.len(), reference("SELECT DISTINCT AlbumId FROM Track WHERE TrackId < 100").len());
}

#[test]
fn literals_are_escaped() {
    let got = run("DB.Track.where(.Name == \"it's \\\"quoted\\\" -- not a comment\").select(.TrackId)!;");
    assert!(got.is_empty());
    let got = run("DB.Genre.where(.GenreId == 1).select(\"a'b\" ++ \"c\" as s, .GenreId)!;");
    assert_eq!(text(&got[0][0]), "a'bc");
}

#[test]
fn decimal_and_string_conversions() {
    let got = run("#allow(inexact_decimal, \"exact enough for this test\")\nDB.Track.where(.TrackId == 1).select(.UnitPrice * 2d as twice, String(.TrackId) as s, f64(.Milliseconds) / 1000.0 as secs)!;");
    assert_eq!(got[0][0], Value::Real(1.98));
    assert_eq!(text(&got[0][1]), "1");
    assert_eq!(got[0][2], Value::Real(343.719));
}

#[test]
fn datetime_literals_compare_with_sqlite_storage() {
    let got = run("DB.Invoice.where(.InvoiceDate >= datetime\"2013-12-01T00:00:00\").select(.InvoiceId)!;");
    assert_eq!(got, reference("SELECT InvoiceId FROM Invoice WHERE InvoiceDate >= '2013-12-01 00:00:00'"));
    assert!(!got.is_empty());
}

fn temp_db(name: &str, ddl: &str) -> PathBuf {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.sqlite"));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(ddl).unwrap();
    p
}

#[test]
fn decimal_division_does_not_truncate() {
    let db = temp_db("dec", "CREATE TABLE M (id INTEGER PRIMARY KEY, amount NUMERIC(10,2) NOT NULL); INSERT INTO M VALUES (1, 1), (2, 3);");
    let got = run_on(&db, "#allow(inexact_decimal, \"halves are exact in binary\")\nDB.M.all_rows().order_by(.id).select(.amount / 2d as half)!;");
    assert_eq!(got, vec![vec![Value::Real(0.5)], vec![Value::Real(1.5)]]);
}

#[test]
fn division_by_zero_column_is_nullable() {
    let db = temp_db("divz", "CREATE TABLE D (id INTEGER PRIMARY KEY, a INTEGER NOT NULL, b INTEGER NOT NULL); INSERT INTO D VALUES (1, 7, 0), (2, 7, 2);");
    let got = run_on(&db, "DB.D.all_rows().order_by(.id).select((.a / .b) ?? -1 as q, (.a // .b) ?? -1 as f)!;");
    assert_eq!(got, vec![vec![Value::Integer(-1), Value::Integer(-1)], vec![Value::Integer(3), Value::Integer(3)]]);
}

#[test]
fn keyword_named_columns_and_tables() {
    let db = temp_db("kw", "CREATE TABLE \"match\" (\"type\" TEXT NOT NULL, \"select\" INTEGER NOT NULL, \"order\" INTEGER NOT NULL); INSERT INTO \"match\" VALUES ('a', 1, 2);");
    let got = run_on(&db, "DB.match.where(.type == \"a\").select(.select, .order)!;");
    assert_eq!(got, vec![vec![Value::Integer(1), Value::Integer(2)]]);
}

#[test]
fn unmappable_columns_only_fail_when_used() {
    let db = temp_db("unmap", "CREATE TABLE U (id INTEGER PRIMARY KEY, g GEOMETRY, untyped); INSERT INTO U (id) VALUES (1);");
    assert_eq!(run_on(&db, "DB.U.where(.id == 1).select(.id)!;").len(), 1);
    let src = format!("#DB = sqlite(\"{}\");\nDB.U.where(.id == 1).all_cols()!;", db.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert_eq!(c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>(), vec!["E0502"]);
}

#[test]
fn database_file_is_never_modified() {
    let before = std::fs::metadata(chinook()).unwrap().modified().unwrap();
    let _ = run("DB.Genre.all_rows().all_cols()!;");
    assert_eq!(std::fs::metadata(chinook()).unwrap().modified().unwrap(), before);
}
