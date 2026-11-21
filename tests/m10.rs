//! Milestone 10: CHECK constraints as facts (docs/SPEC.md §29): `@check(...)`, enums, constant
//! writes that a constraint rejects, duplicate keys in one insert, and integer arithmetic that
//! needs no overflow check because the ranges of its operands are known.
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use yqlc::diag::Severity;
use yqlc::{Compiled, FsLoader, Options, compile};

static COPY: AtomicUsize = AtomicUsize::new(0);

fn fresh_db() -> PathBuf {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m10_{}_{n}.sqlite", std::process::id()));
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"), &p).unwrap();
    p
}

/// A database with only the given schema.
fn custom_db(sql: &str) -> PathBuf {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m10c_{}_{n}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(sql).unwrap();
    p
}

fn comp_on(db: &Path, body: &str) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\");\n#allow(unenforced_types, \"the data is trusted in these tests\");\n{body}\n", db.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    (c, src)
}

fn codes_on(db: &Path, body: &str) -> Vec<String> {
    comp_on(db, body).0.diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect()
}

fn codes(body: &str) -> Vec<String> {
    let db = fresh_db();
    let c = codes_on(&db, body);
    let _ = std::fs::remove_file(db);
    c
}

/// The SQL of a file that must compile without warnings.
fn sql_on(db: &Path, body: &str) -> Compiled {
    let (c, src) = comp_on(db, body);
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    c
}

/// The statements of a compiled file, without comments.
fn statements(c: &Compiled) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in c.outputs[0].sql.lines() {
        if line.starts_with("--") || line.is_empty() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The compiler's model after `ddl` must equal what introspection reads from the database SQLite
/// built: `after` compiles to the same SQL in the same file as on the changed database.
fn model_matches(ddl: &str, after: &str) {
    let db = fresh_db();
    let together = sql_on(&db, &format!("{ddl}\n{after}"));
    let only_ddl = sql_on(&db, ddl);
    let n = statements(&only_ddl).len();
    let conn = Connection::open(&db).unwrap();
    for s in statements(&only_ddl) {
        conn.execute_batch(&s).unwrap_or_else(|e| panic!("SQLite failed: {e}\n{s}"));
    }
    drop(conn);
    let separate = sql_on(&db, after);
    assert_eq!(statements(&together)[n..], statements(&separate)[..], "the model differs from the database");
    let _ = std::fs::remove_file(db);
}

const TICKET: &str = "type Status = enum(\"open\", \"closed\", \"on hold\");
M.create table Ticket {
    id: i64 @pk @auto,
    status: Status = \"open\",
    qty: i64 @check(.qty >= 0 && .qty <= 1000),
    level: i64? @check(.level.between(1, 5)),
    note: String? @check(.note.len() > 0),
    lo: i64,
    hi: i64,
    @check(.lo <= .hi),
}!;";

#[test]
fn checks_and_enums_read_back_from_the_database() {
    // the model after `create table` (ranges, the enum, the checks) is what introspection reads
    let after = "M.Ticket.where(.status == \"open\").select(.qty * 1000 as a, (.level ?? 0) * 10 as b, .qty + .lo as c)!;
        M.Ticket.where(.id == 1).select(match .status { \"open\" => 1, \"closed\" => 2, \"on hold\" => 3 } as n)!;";
    model_matches(TICKET, after);
    // and after changes to the table
    model_matches(
        &format!("{TICKET}\nM.Ticket.add_column(prio: i64 @check(.prio.in([1, 2, 3])) = 2)!;\nM.Ticket.rename_column(.qty, \"amount\")!;\n#allow(drop_in_script, \"a test\")\nM.Ticket.drop_column(.note)!;"),
        "M.Ticket.where(.prio == 1).select(.prio * .amount as x)!;",
    );
}

#[test]
fn proven_arithmetic_has_no_overflow_check() {
    let db = fresh_db();
    let c = sql_on(&db, &format!("{TICKET}\nM.Ticket.where(.id == 1).select(.qty * 1000 as a, -.qty as b, .qty // 7 as c, .qty + .lo as d, i32(.qty) as e)!;"));
    let sel = statements(&c).pop().unwrap();
    // only `.qty + .lo` (lo is unbounded) keeps its check
    assert_eq!(sel.matches("integer overflow").count(), 1, "{sel}");
    assert!(!sel.contains("range of i32"), "{sel}");
    let _ = std::fs::remove_file(db);
}

#[test]
fn created_tables_enforce_checks_and_enums() {
    let db = fresh_db();
    let c = sql_on(&db, &format!("{TICKET}\nM.Ticket.insert({{ qty: 5, lo: 1, hi: 2 }})!;"));
    let conn = Connection::open(&db).unwrap();
    for s in statements(&c) {
        conn.execute_batch(&s).unwrap();
    }
    for bad in [
        "INSERT INTO Ticket (qty, lo, hi) VALUES (-1, 1, 2)",
        "INSERT INTO Ticket (qty, lo, hi) VALUES (1, 3, 2)",
        "INSERT INTO Ticket (status, qty, lo, hi) VALUES ('opne', 1, 1, 2)",
        "INSERT INTO Ticket (level, qty, lo, hi) VALUES (9, 1, 1, 2)",
        "INSERT INTO Ticket (note, qty, lo, hi) VALUES ('', 1, 1, 2)",
    ] {
        assert!(conn.execute_batch(bad).is_err(), "{bad} was accepted");
    }
    // a NULL passes a column's check
    conn.execute_batch("INSERT INTO Ticket (level, note, qty, lo, hi) VALUES (NULL, NULL, 1, 1, 2)").unwrap();
    let _ = std::fs::remove_file(db);
}

#[test]
fn enum_parameters_and_conversions_at_run_time() {
    let db = fresh_db();
    let setup = sql_on(&db, &format!("{TICKET}\nM.Ticket.insert({{ qty: 5, lo: 1, hi: 2 }})!;"));
    let conn = Connection::open(&db).unwrap();
    for s in statements(&setup) {
        conn.execute_batch(&s).unwrap();
    }
    drop(conn);
    let c = sql_on(&db, "type Status = enum(\"open\", \"closed\", \"on hold\");\n--- by status\nfn by_status(s: Status) = M.Ticket.where(.status == s).select(.id)!;
        --- set from text\nfn set(s: String) = M.Ticket.where(.id == 1).update({ status: Status(s) ?? \"closed\" })!;");
    let sql = &c.outputs[0].sql;
    let stmt = |name: &str| sql.split(&format!("-- name: {name} ")).nth(1).unwrap().lines().skip(1).find(|l| !l.starts_with("--")).unwrap().to_string();
    let conn = Connection::open(&db).unwrap();
    let ids: Vec<i64> = conn.prepare(&stmt("by_status")).unwrap().query_map(["open"], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(ids, [1]);
    let err = conn.prepare(&stmt("by_status")).unwrap().query_map(["nope"], |r| r.get::<_, i64>(0)).unwrap().next().unwrap().unwrap_err();
    assert!(err.to_string().contains("yqlc: parameter s is not a valid enum"), "{err}");
    conn.execute(&stmt("set"), ["on hold"]).unwrap();
    assert_eq!(conn.query_row("SELECT status FROM Ticket", [], |r| r.get::<_, String>(0)).unwrap(), "on hold");
    conn.execute(&stmt("set"), ["whatever"]).unwrap();
    assert_eq!(conn.query_row("SELECT status FROM Ticket", [], |r| r.get::<_, String>(0)).unwrap(), "closed");
    // the manifest lists the values
    assert!(c.outputs[0].manifest.contains("\"values\": [\n            \"closed\",\n            \"on hold\",\n            \"open\""), "{}", c.outputs[0].manifest);
    let _ = std::fs::remove_file(db);
}

#[test]
fn introspected_checks_become_enums_and_ranges() {
    let db = custom_db(
        "CREATE TABLE t (id INTEGER PRIMARY KEY, kind TEXT NOT NULL CHECK (kind IN ('a', 'b')), n INTEGER NOT NULL CHECK (typeof(n) = 'integer') CHECK (n BETWEEN 0 AND 100),
                         m INTEGER NOT NULL CHECK (typeof(m) = 'integer') CHECK (m > 0 OR n > 0), ci TEXT COLLATE NOCASE CHECK (ci IN ('x', 'y')));",
    );
    assert_eq!(codes_on(&db, "M.t.where(.kind == \"c\").all_cols()!;"), ["E0359"]);
    assert_eq!(codes_on(&db, "M.t.insert({ kind: \"c\", n: 1, m: 1 })!;"), ["E0359"]);
    assert_eq!(codes_on(&db, "M.t.insert({ kind: \"a\", n: 101, m: 1 })!;"), ["E0360"]);
    let c = sql_on(&db, "M.t.where(.kind == \"a\").select(.n * .n as a, .m * 2 as b, .ci)!;");
    let sel = statements(&c).pop().unwrap();
    // n is 0..100; m is not bounded (the OR may hold through n)
    assert_eq!(sel.matches("integer overflow").count(), 1, "{sel}");
    // a NOCASE column is no enum: 'X' passes its check
    assert!(codes_on(&db, "M.t.where((.ci ?? \"\") == \"X\").all_cols()!;").is_empty());
    let _ = std::fs::remove_file(db);
}

#[test]
fn mistakes_are_compile_errors() {
    let t = "type Status = enum(\"open\", \"closed\");\nM.create table T { id: i64 @pk, status: Status, qty: i64 @check(.qty >= 0), lo: i64 = 0, hi: i64 = 0, @check(.lo <= .hi) }!;\n";
    let cases: &[(&str, &[&str])] = &[
        // enums
        ("M.T.insert({ id: 1, status: \"opne\", qty: 1 })!;", &["E0359"]),
        ("M.T.where(.status == \"closd\").all_cols()!;", &["E0359"]),
        ("M.T.where(.status.in([\"open\", \"x\"])).all_cols()!;", &["E0359"]),
        ("fn f(s: String) = M.T.where(.id == 1).update({ status: s })!;", &["E0359"]),
        ("M.T.where(.id == 1).select(match .status { \"open\" => 1 } as n)!;", &["E0340"]),
        ("M.T.where(.id == 1).select(match .status { \"open\" => 1, \"closed\" => 2, _ => 3 } as n)!;", &["E0339"]),
        ("M.T.where(.id == 1).select(match .status { \"open\" => 1, \"x\" => 2, _ => 3 } as n)!;", &["E0359"]),
        ("M.T.where(.id == Status(\"open\").len()).all_cols()!;", &["E0319"]),
        // constant writes that a check rejects
        ("M.T.insert({ id: 1, status: \"open\", qty: -1 })!;", &["E0360"]),
        ("M.T.insert({ id: 1, status: \"open\", qty: 1, lo: 5, hi: 4 })!;", &["E0360"]),
        ("M.T.where(.id == 1).update({ qty: -3 })!;", &["E0360"]),
        ("M.T.insert([{ id: 1, status: \"open\", qty: 1 }, { id: 1, status: \"closed\", qty: 2 }])!;", &["E0361"]),
        // the database decides what it can only know when the statement runs
        ("fn f(q: i64) = M.T.where(.id == 1).update({ qty: q })!;", &[]),
        ("M.T.where(.id == 1).update({ hi: -1 })!;", &[]),
        ("M.T.insert([{ id: 1, status: \"open\", qty: 1 }, { id: 1, status: \"closed\", qty: 2 }]).on_conflict(.id).ignore()!;", &[]),
        // a column used by another column's or the table's check
        ("M.T.drop_column(.lo)!;", &["E0348"]),
    ];
    for (body, want) in cases {
        assert_eq!(codes(&format!("{t}{body}")), *want, "{body}");
    }
    // bad checks
    let bad: &[(&str, &str)] = &[
        ("M.create table U { a: i64 @check(.b > 0), b: i64 }!;", "E0347"),
        ("M.create table U { a: i64 @check(.a > 0 && false) }!;", "E0347"),
        ("M.create table U { a: i64 @check(.a == .a) }!;", "E0347"),
        ("M.create table U { a: DateTime @check(.a < now()) }!;", "E0347"),
        ("M.create table U { a: i64 @check(.a) }!;", "E0301"),
        ("M.create table U { a: i64 @check(.a.in(M.Track.all_rows().select(.TrackId))) }!;", "E0347"),
        ("M.create table U { a: i64 @check(.a > 0, .a < 9) }!;", "E0308"),
        ("M.create table U { a: i64 @check(.a >= 1) = 0 }!;", "E0360"),
        ("M.create table U { a: i64, b: i64 = 0, @check(.b > .a), @check(.b > 0) }!;", "E0360"),
        ("type S = enum(\"a\", \"a\");", "E0205"),
        ("type S = enum();", "E0208"),
        ("M.create table U { s: i64 = 0 }!;\nM.U.add_column(t: i64 @check(.t > 0) = 0)!;", "E0360"),
    ];
    for (body, want) in bad {
        let got = codes(body);
        assert!(got.contains(&want.to_string()), "{body}: {got:?}");
    }
}

#[test]
fn enum_values_fit_strings_and_join_with_literals() {
    let t = "type Status = enum(\"open\", \"closed\");\nM.create table T { id: i64 @pk, status: Status, label: String<10>, short: String<4> }!;\n";
    // an enum value is text: it fits a string long enough for every value
    assert!(codes(&format!("{t}M.T.where(.id == 1).update({{ label: .status }})!;")).is_empty());
    assert_eq!(codes(&format!("{t}M.T.where(.id == 1).update({{ short: .status }})!;")), ["E0303"]);
    // literals that are values join an enum; branches of literals can be written to it
    assert!(codes(&format!("{t}M.T.where(.id == 1).update({{ status: if .id > 0 {{ \"open\" }} else {{ \"closed\" }} }})!;")).is_empty());
    assert_eq!(codes(&format!("{t}M.T.where(.id == 1).update({{ status: if .id > 0 {{ .status }} else {{ \"gone\" }} }})!;")), ["E0359"]);
    // string methods give text, not enum values
    assert_eq!(codes(&format!("{t}M.T.where(.id == 1).update({{ status: .status.upper() }})!;")), ["E0359", "ascii_case_mapping"]);
}

const STRICT: &str = "type Kind = enum(\"a\", \"b\");
M.create table S {
    id: i64 @pk,
    flag: bool,
    price: Decimal,
    name: String<20>,
    note: String?,
    kind: Kind,
    day: Date,
    at: DateTime?,
    t: Time?,
    u: Uuid?,
    j: Json?,
    b: Bytes?,
    x: f64,
    @strict,
}!;";

#[test]
fn strict_tables_read_back_from_the_database() {
    // every YQL type survives the STRICT declared types (through `/* yqlc: T */` comments), and
    // SQLite's own type checks make the values trusted: no run-time checks when they are read
    let after = "M.S.where(.flag && .day.year() > 2000i32 && .name.len() < 10 && .kind == \"a\").select(.id, .price, .note ?? \"\" as n, .at, .t, .u, .j, .b, .x * 2.0 as y)!;
        M.S.insert({ id: 1, flag: true, price: 1.50d, name: \"n\", kind: \"b\", day: date\"2024-01-01\", x: 1.0 })!;";
    model_matches(STRICT, after);
    // and an added column
    model_matches(&format!("{STRICT}\nM.S.add_column(seen: Date? = null)!;"), "M.S.where(.seen.is_some()).select(.id, .seen)!;");
    let db = fresh_db();
    let c = sql_on(&db, STRICT);
    let s = &c.outputs[0].sql;
    assert!(s.contains(") STRICT;") && s.contains("\"day\" TEXT /* yqlc: Date */") && s.contains("\"id\" INT NOT NULL PRIMARY KEY") && s.contains("\"price\" ANY /* yqlc: Decimal */"), "{s}");
    let _ = std::fs::remove_file(db);
}

#[test]
fn a_strict_bool_key_is_not_the_rowid() {
    // `INTEGER PRIMARY KEY` would be the rowid alias: the key is `INT`, as for an i64 key
    let ddl = "M.create table B { f: bool @pk, v: String, @strict, }!;";
    model_matches(ddl, "M.B.insert({ f: true, v: \"x\" })!;");
    let db = fresh_db();
    let c = sql_on(&db, ddl);
    assert!(c.outputs[0].sql.contains("\"f\" INT /* yqlc: bool */"), "{}", c.outputs[0].sql);
    let _ = std::fs::remove_file(db);
}

#[test]
fn a_strict_comment_after_a_quoted_name_with_quotes() {
    let db = custom_db("CREATE TABLE Q (id INTEGER PRIMARY KEY, \"a\"\"b\" TEXT /* yqlc: Date */ CHECK (\"a\"\"b\" IS date(\"a\"\"b\")) CHECK (\"a\"\"b\" GLOB '[0-9][0-9][0-9][0-9]-*'), b TEXT) STRICT;");
    // `a"b` is the Date column; `b` stays a String
    assert!(codes_on(&db, "M.Q.where(.id == 1).select((.b ?? \"\").len() as n)!;").is_empty());
    let _ = std::fs::remove_file(db);
}
