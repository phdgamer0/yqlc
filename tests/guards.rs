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
    let src = format!("#M = sqlite(\"{db}\");\n{body}\n");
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
