//! Runtime guards (docs/SPEC.md §22): a statement either returns values that are exactly what their
//! YQL types say, or fails with `yqlc: …`. Parameters are always checked; columns whose type
//! nothing in the database enforces are checked when read, unless the file allows
//! `unenforced_types`.
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use std::path::PathBuf;
use yqlc::{Compiled, FsLoader, Options, compile};

fn temp_db(name: &str, ddl: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("guards_{name}_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(ddl).unwrap();
    p.display().to_string()
}

fn comp_on(db: &str, body: &str) -> Compiled {
    let src = format!("#M = sqlite(\"{db}\"); #allow(unused_join, \"not what these tests are about\"); #allow(unused_let_column, \"not what these tests are about\"); #allow(useless_outer_join, \"not what these tests are about\");\n{body}\n");
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    let bad: Vec<_> = c.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).collect();
    assert!(bad.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    c
}

/// The last statement of the compiled file.
fn last_sql(c: &Compiled) -> String {
    let mut stmts = Vec::new();
    let mut cur = String::new();
    for line in c.outputs[0].sql.lines() {
        if line.starts_with("--") || line.is_empty() {
            continue;
        }
        cur.push_str(line);
        cur.push('\n');
        if line.ends_with(';') {
            stmts.push(std::mem::take(&mut cur));
        }
    }
    stmts.pop().unwrap()
}

/// Runs the last statement of `body`: its rows, or SQLite's error message.
fn run(db: &str, body: &str, params: &[Value]) -> Result<Vec<Vec<Value>>, String> {
    let sql = last_sql(&comp_on(db, body));
    let conn = Connection::open(db).unwrap();
    let mut st = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let n = st.column_count();
    st.query_map(params_from_iter(params.iter()), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).and_then(|it| it.collect::<Result<Vec<Vec<Value>>, _>>()).map_err(|e| e.to_string())
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

#[test]
fn parameters_are_checked_when_the_statement_runs() {
    let db = temp_db("params", "CREATE TABLE T (id INTEGER PRIMARY KEY);\nINSERT INTO T VALUES (1);");
    let body = "fn f(s: String<5>, d: Date, b: bool, x: f64, u: Uuid, j: Json, n: i64) = M.T.where(.id == 1).select(s as s, d as d, b as b, x / 2.0 as half, u as u, j as j, n + 1 as m)!;";
    let ok = [text("hello"), text("2024-02-29"), Value::Integer(1), Value::Real(5.0), text("0f8fad5b-d9cb-469f-a165-70867728950e"), text("[1]"), Value::Integer(41)];
    assert_eq!(run(&db, body, &ok).unwrap()[0], [text("hello"), text("2024-02-29"), Value::Integer(1), Value::Real(2.5), text("0f8fad5b-d9cb-469f-a165-70867728950e"), text("[1]"), Value::Integer(42)]);
    // an integer bound for an f64 is converted: 5 / 2.0 stays real arithmetic
    let mut int_for_f64 = ok.clone();
    int_for_f64[3] = Value::Integer(5);
    assert_eq!(run(&db, body, &int_for_f64).unwrap()[0][3], Value::Real(2.5));
    for (k, bad, what) in [
        (0, text("toolong"), "parameter s is not a valid String<5>"),
        (0, text("a\0b"), "parameter s is not a valid String<5>"),
        (0, Value::Integer(5), "parameter s is not a valid String<5>"),
        (1, text("2024-02-30"), "parameter d is not a valid Date"),
        (1, text("2024/02/29"), "parameter d is not a valid Date"),
        (2, Value::Integer(2), "parameter b is not a valid bool"),
        (3, text("1.5"), "parameter x is not a valid f64"),
        (4, text("0F8FAD5B-D9CB-469F-A165-70867728950E"), "parameter u is not a valid Uuid"),
        (5, text("{nope"), "parameter j is not a valid Json"),
        (6, Value::Real(5.5), "parameter n is not a valid i64"),
    ] {
        let mut p = ok.clone();
        p[k] = bad;
        let err = run(&db, body, &p).unwrap_err();
        assert!(err.contains(&format!("yqlc: {what}")), "{what}: {err}");
    }
}

#[test]
fn shifting_a_date_out_of_range_fails_instead_of_giving_null() {
    let db = temp_db("shift", "CREATE TABLE T (id INTEGER PRIMARY KEY);\nINSERT INTO T VALUES (1);");
    let body = "fn f(d: Date, n: i64) = M.T.where(.id == 1).select((d + years(n)) as later)!;";
    assert_eq!(run(&db, body, &[text("2024-01-01"), Value::Integer(1)]).unwrap()[0], [text("2025-01-01")]);
    let err = run(&db, body, &[text("9000-01-01"), Value::Integer(9000)]).unwrap_err();
    assert!(err.contains("yqlc: a date shifted outside the years 0000-9999"), "{err}");
    // the manifest still gives the range of the count
    let c = comp_on(&db, body);
    let v: serde_json::Value = serde_json::from_str(&c.outputs[0].manifest).unwrap();
    assert_eq!(v["queries"][0]["params"][1]["max"].as_i64(), Some(9999));
    assert_eq!(v["queries"][0]["columns"][0]["nullable"], false);
}

const LOOSE: &str = "CREATE TABLE L (id INTEGER PRIMARY KEY, n INTEGER NOT NULL, name VARCHAR(5) NOT NULL, d DATE NOT NULL);
INSERT INTO L VALUES (1, 7, 'ok', '2024-01-31');
INSERT INTO L VALUES (2, 7.5, 'ok', '2024-01-31');
INSERT INTO L VALUES (3, 7, 'too long', '2024-01-31');
INSERT INTO L VALUES (4, 7, 'ok', '2024/01/31');";

#[test]
fn columns_nothing_enforces_are_checked_when_read() {
    let db = temp_db("loose", LOOSE);
    // the good row reads fine
    assert_eq!(run(&db, "M.L.where(.id == 1).select(.n, .name, .d.year() as y)!;", &[]).unwrap(), [vec![Value::Integer(7), text("ok"), Value::Integer(2024)]]);
    for (id, msg) in [(2, "L.n holds a value that is not i64"), (3, "L.name holds a value that is not String<5>"), (4, "L.d holds a value that is not Date")] {
        let err = run(&db, &format!("M.L.where(.id == {id}).select(.n, .name, .d.year() as y)!;"), &[]).unwrap_err();
        assert!(err.contains(&format!("yqlc: {msg}")), "{msg}: {err}");
    }
    // also in filters, through lets and set operations, and in `.all_cols()`
    assert!(run(&db, "M.L.where(.n > 7).select(.id)!;", &[]).unwrap_err().contains("yqlc: L.n"));
    assert!(run(&db, "let x = M.L.where(.id > 1).select(.id, .n);\nx.all_rows().select(.n)!;", &[]).unwrap_err().contains("yqlc: L.n"));
    assert!(run(&db, "M.L.where(.id == 4).all_cols()!;", &[]).unwrap_err().contains("yqlc: L.d"));
    // a file that trusts its data reads the values as they are
    let rows = run(&db, "#allow(unenforced_types, \"test\");\nM.L.where(.id == 2).select(.n)!;", &[]).unwrap();
    assert_eq!(rows, [vec![Value::Real(7.5)]]);
}

#[test]
fn enforced_columns_need_no_check() {
    let db = temp_db(
        "enforced",
        "CREATE TABLE S (id INTEGER PRIMARY KEY, n INTEGER NOT NULL, t TEXT NOT NULL CHECK (instr(CAST(t AS BLOB), x'00') = 0)) STRICT;
         CREATE TABLE C (id INTEGER PRIMARY KEY, n INTEGER NOT NULL CHECK (typeof(n) = 'integer'), x REAL CHECK (typeof(x) IN ('real', 'null')));",
    );
    for body in ["M.S.all_rows().select(.n, .t)!;", "M.C.all_rows().select(.n, .x)!;"] {
        let sql = last_sql(&comp_on(&db, body));
        assert!(!sql.contains("json_extract"), "{body}\n{sql}");
    }
    // a table made by `create table` gets every check, so reading it needs none
    let db = temp_db("made", "CREATE TABLE X (id INTEGER PRIMARY KEY);");
    let c = comp_on(&db, "M.create table Ev { id: i64 @pk @auto, n: i64, f: f64?, p: Decimal, ok: bool, name: String<5>, note: String?, d: Date, u: Uuid?, j: Json?, b: Bytes? }!;");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(&c.outputs[0].sql).unwrap();
    let sql = last_sql(&comp_on(&db, "M.Ev.all_rows().all_cols()!;"));
    assert!(!sql.contains("json_extract"), "{sql}");
    // and SQLite refuses whatever does not fit
    for bad in [
        "INSERT INTO Ev (n, p, ok, name, d) VALUES ('x', 1, 1, 'a', '2024-01-01')",
        "INSERT INTO Ev (n, p, ok, name, d) VALUES (1.5, 1, 1, 'a', '2024-01-01')",
        "INSERT INTO Ev (n, f, p, ok, name, d) VALUES (1, 'x', 1, 1, 'a', '2024-01-01')",
        "INSERT INTO Ev (n, p, ok, name, d) VALUES (1, 'x', 1, 'a', '2024-01-01')",
        "INSERT INTO Ev (n, p, ok, name, d) VALUES (1, 1, 2, 'a', '2024-01-01')",
        "INSERT INTO Ev (n, p, ok, name, d) VALUES (1, 1, 1, x'61', '2024-01-01')",
        "INSERT INTO Ev (n, p, ok, name, d, u) VALUES (1, 1, 1, 'a', '2024-01-01', 'nope')",
        "INSERT INTO Ev (n, p, ok, name, d, j) VALUES (1, 1, 1, 'a', '2024-01-01', '{x')",
        "INSERT INTO Ev (n, p, ok, name, d, b) VALUES (1, 1, 1, 'a', '2024-01-01', 'text')",
    ] {
        assert!(conn.execute_batch(bad).is_err(), "{bad}");
    }
    conn.execute_batch("INSERT INTO Ev (n, f, p, ok, name, note, d, u, j, b) VALUES (1, 2, 1.5, 1, 'héllo', NULL, '2024-01-01', '0f8fad5b-d9cb-469f-a165-70867728950e', '{\"a\":1}', x'00')").unwrap();
}

// ----- findings of the review ----------------------------------------------------------------------

fn fails(r: Result<Vec<Vec<Value>>, String>, msg: &str) {
    match r {
        Err(e) => assert!(e.contains(&format!("yqlc: {msg}")), "expected `{msg}`, got: {e}"),
        Ok(rows) => panic!("expected `{msg}`, got rows {rows:?}"),
    }
}

#[test]
fn dates_are_text_in_the_years_0000_to_9999_written_one_way() {
    let db = temp_db("dates", "CREATE TABLE T (id INTEGER PRIMARY KEY);\nINSERT INTO T VALUES (1);");
    let body = "fn f(d: Date, t: Time, x: DateTime) = M.T.where(.id == 1).select(d as d, t as t, x as x)!;";
    let ok = [text("2024-01-01"), text("12:00:00.250"), text("2024-01-01 10:00:00")];
    assert!(run(&db, body, &ok).is_ok());
    for (k, bad, name) in [
        (0, Value::Null, "d Date"),
        (1, Value::Null, "t Time"),
        (2, Value::Null, "x DateTime"),
        (0, text("-0001-01-01"), "d Date"),
        (2, text("-0005-12-03 06:13:20"), "x DateTime"),
        (2, text("2024-01-01 10:00:00.000"), "x DateTime"),
        (1, text("12:00:00.000"), "t Time"),
    ] {
        let mut p = ok.clone();
        p[k] = bad;
        let (n, ty) = name.split_once(' ').unwrap();
        fails(run(&db, body, &p), &format!("parameter {n} is not a valid {ty}"));
    }
    // shifting into negative years fails too
    fails(run(&db, "fn f(d: Date, n: i64) = M.T.where(.id == 1).select((d - years(n)) as v)!;", &[text("2024-01-01"), Value::Integer(2025)]), "a date shifted outside the years 0000-9999");
    fails(run(&db, "fn f(d: DateTime, n: i64) = M.T.where(.id == 1).select((d + seconds(n)) as v)!;", &[text("2024-01-01 00:00:00"), Value::Integer(-64_000_000_000)]), "a date shifted outside the years 0000-9999");
}

#[test]
fn uuid_and_json_stop_at_nothing() {
    let db = temp_db("nul", "CREATE TABLE T (id INTEGER PRIMARY KEY);\nINSERT INTO T VALUES (1);");
    let body = "fn f(u: Uuid, j: Json) = M.T.where(.id == 1).select(u as u, j as j)!;";
    let (u, j) = (text("0f8fad5b-d9cb-469f-a165-70867728950e"), text("[1]"));
    fails(run(&db, body, &[text("0f8fad5b-d9cb-469f-a165-70867728950e\0x"), j.clone()]), "parameter u is not a valid Uuid");
    fails(run(&db, body, &[u.clone(), text("[1]\0}{not json")]), "parameter j is not a valid Json");
    // a JSON number is a JSON document
    assert_eq!(run(&db, body, &[u, text("123")]).unwrap()[0][1], text("123"));
    // a created Json column keeps numbers as text, and refuses NUL
    let db = temp_db("json", "CREATE TABLE X (id INTEGER PRIMARY KEY);");
    let c = comp_on(&db, "M.create table J { id: i64 @pk @auto, j: Json, u: Uuid? }!;");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(&c.outputs[0].sql).unwrap();
    conn.execute("INSERT INTO J (j) VALUES (?1)", ["123"]).unwrap();
    assert!(conn.execute("INSERT INTO J (j) VALUES (?1)", ["[1]\0}{"]).is_err());
    assert!(conn.execute("INSERT INTO J (j, u) VALUES ('1', ?1)", ["0f8fad5b-d9cb-469f-a165-70867728950e\0x"]).is_err());
    assert!(!last_sql(&comp_on(&db, "M.J.all_rows().all_cols()!;")).contains("json_extract"));
}

#[test]
fn only_exact_checks_count_as_enforcement() {
    let db = temp_db(
        "weak",
        "CREATE TABLE U (id INTEGER PRIMARY KEY, u UUID NOT NULL CHECK (typeof(u) = 'text') CHECK (instr(CAST(u AS BLOB), x'00') = 0) CHECK (u GLOB '*'));
         INSERT INTO U VALUES (1, 'NOT-A-UUID');
         CREATE TABLE Q (id INTEGER PRIMARY KEY, ab INTEGER, \"a b\" INTEGER CHECK (typeof(\"a b\") = 'integer'));
         INSERT INTO Q VALUES (1, 'oops', 2);
         CREATE TABLE D (id INTEGER PRIMARY KEY, d DATE NOT NULL CHECK (d IS date(d)));
         INSERT INTO D VALUES (1, '-0001-01-01');",
    );
    fails(run(&db, "M.U.all_rows().select(.u)!;", &[]), "U.u holds a value that is not Uuid");
    fails(run(&db, "M.Q.all_rows().select(.ab)!;", &[]), "Q.ab holds a value that is not i64");
    fails(run(&db, "M.D.all_rows().select(.d)!;", &[]), "D.d holds a value that is not Date");
}

#[test]
fn joins_from_foreign_keys_read_checked_columns() {
    let db = temp_db(
        "fk",
        "PRAGMA foreign_keys = OFF;
         CREATE TABLE P (id INTEGER PRIMARY KEY);
         CREATE TABLE C (cid INTEGER PRIMARY KEY, pid INTEGER NOT NULL REFERENCES P(id));
         INSERT INTO P VALUES (1);
         INSERT INTO C VALUES (1, 1), (2, 'abc');",
    );
    fails(run(&db, "M.C.all_rows().join(M.P).select(.C.cid, .P.id)!;", &[]), "C.pid holds a value that is not i64");
}

#[test]
fn arithmetic_never_changes_type() {
    let db = temp_db("arith", "CREATE TABLE T (id INTEGER PRIMARY KEY);\nINSERT INTO T VALUES (1);");
    let max = Value::Integer(i64::MAX);
    let min = Value::Integer(i64::MIN);
    fails(run(&db, "fn f(a: i64) = M.T.where(.id == 1).select((a + 1) as v)!;", std::slice::from_ref(&max)), "integer overflow");
    fails(run(&db, "fn f(a: i64) = M.T.where(.id == 1).select(-a as v)!;", std::slice::from_ref(&min)), "integer overflow");
    fails(run(&db, "fn f(a: i64) = M.T.where(.id == 1).select((a // -1) as v)!;", std::slice::from_ref(&min)), "integer overflow");
    fails(run(&db, "fn f(a: i64) = M.T.where(.id == 1).select((a * 2 + 1 - 3) as v)!;", std::slice::from_ref(&max)), "integer overflow");
    // a chain is checked once, at its top
    assert_eq!(run(&db, "fn f(a: i64) = M.T.where(.id == 1).select((a * 2 + 1 - 3) as v)!;", &[Value::Integer(5)]).unwrap()[0][0], Value::Integer(8));
    fails(run(&db, "fn f(a: i32) = M.T.where(.id == 1).select((a * 4i32) as v)!;", &[Value::Integer(2_000_000_000)]), "integer overflow (i32)");
    fails(run(&db, "fn f(x: f64) = M.T.where(.id == 1).select((x - x) as z)!;", &[Value::Real(f64::INFINITY)]), "arithmetic gave no number (NaN)");
    fails(run(&db, "fn f(x: f64) = M.T.where(.id == 1).select(i64(x) as v)!;", &[Value::Real(1e300)]), "a number outside the range of i64");
    assert_eq!(run(&db, "fn f(x: f64) = M.T.where(.id == 1).select(i64(x) as v)!;", &[Value::Real(-2.5)]).unwrap()[0][0], Value::Integer(-2));
    // overflow inside a filter fails instead of silently comparing a real
    fails(run(&db, "#allow(non_sargable, \"the test needs the sum\")\nfn f(a: i64) = M.T.where(.id + a > 0).select(.id)!;", &[max]), "integer overflow");
}

#[test]
fn guarded_equality_still_uses_the_index() {
    let db = temp_db("index", "CREATE TABLE T (id INTEGER PRIMARY KEY, k INTEGER NOT NULL);\nCREATE INDEX T_k ON T (k);\nINSERT INTO T VALUES (1, 5), (2, 'x');");
    let sql = last_sql(&comp_on(&db, "fn f(k: i64) = M.T.where(.k == k).select(.id)!;"));
    let conn = Connection::open(&db).unwrap();
    let plan: Vec<String> = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap().query_map([5], |r| r.get::<_, String>(3)).unwrap().map(Result::unwrap).collect();
    assert!(plan.iter().any(|p| p.contains("USING COVERING INDEX T_k") || p.contains("USING INDEX T_k")), "{plan:?}\n{sql}");
    assert_eq!(run(&db, "fn f(k: i64) = M.T.where(.k == k).select(.id)!;", &[Value::Integer(5)]).unwrap(), [vec![Value::Integer(1)]]);
}

#[test]
fn collations_survive_the_checks() {
    let db = temp_db(
        "collate",
        "CREATE TABLE A (id INTEGER PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE);
         INSERT INTO A VALUES (1, 'abc'), (2, 'ABC'), (3, 'b');
         CREATE TABLE B (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         INSERT INTO B VALUES (1, 'ABC');",
    );
    // guarded or trusted, the same rows
    for allow in ["", "#allow(unenforced_types, \"test\");\n"] {
        let rows = |b: &str| run(&db, &format!("{allow}{b}"), &[]).unwrap();
        assert_eq!(rows("M.A.where(.name == \"ABC\").order_by(.id).select(.id)!;"), [vec![Value::Integer(1)], vec![Value::Integer(2)]], "{allow}");
        assert_eq!(rows("M.A.all_rows().group_by(.name).select(count() as n)!;").len(), 2, "{allow}");
        assert_eq!(rows("M.A.all_rows().order_by(.name, .id).select(.id)!;"), [vec![Value::Integer(1)], vec![Value::Integer(2)], vec![Value::Integer(3)]], "{allow}");
        // the left column's collation decides: NOCASE, then BINARY
        assert_eq!(rows("M.A.all_rows().join(M.B, (a, b) => a.name == b.name).select((a, b) => a.id)!;").len(), 2, "{allow}");
        assert_eq!(rows("M.B.all_rows().join(M.A, (b, a) => b.name == a.name).select((b, a) => a.id)!;").len(), 1, "{allow}");
    }
}
