//! The `contradiction` and `unguarded_length` lints: when they fire and, as importantly, when not.
use rusqlite::Connection;
use std::path::PathBuf;
use yqlc::{FsLoader, Options, compile};

fn chinook() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite").to_string()
}

fn codes_on(db: &str, body: &str) -> Vec<String> {
    let src = format!("#M = sqlite(\"{db}\");\n{body}\n");
    compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default()).diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect()
}

fn codes(body: &str) -> Vec<String> {
    codes_on(&chinook(), body)
}

fn temp_db(name: &str, ddl: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("lints_{name}_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(ddl).unwrap();
    p.display().to_string()
}

#[test]
fn contradictions_on_integer_ranges() {
    let lint = "contradiction".to_string();
    for w in [
        ".Milliseconds > 5 && .Milliseconds < 3",
        ".Milliseconds == 1 && .Milliseconds == 2",
        ".Milliseconds >= 10 && .Milliseconds <= 9",
        "5 < .Milliseconds && .Milliseconds < 6",
        ".Milliseconds.between(10, 20) && .Milliseconds > 20",
        ".Milliseconds.between(20, 10)",
        ".TrackId > 1 && (.Milliseconds < 0 && .Milliseconds > 0)",
        "1 > 2 || .Milliseconds < 0 && .Milliseconds > 0",
    ] {
        assert!(codes(&format!("M.Track.where({w}).select(.Name)!;")).contains(&lint), "{w}");
    }
    for w in [
        ".Milliseconds > 5 && .Milliseconds < 7",
        ".Milliseconds == 1 || .Milliseconds == 2",
        ".Milliseconds >= 10 && .Milliseconds <= 10",
        ".Milliseconds > 5 && .Bytes == 3",
        ".Milliseconds.between(10, 10)",
        ".Milliseconds != 1 && .Milliseconds != 2",
        // text comparisons depend on the collation: never judged
        ".Name == \"a\" && .Name == \"b\"",
        // floats are not judged either
        "f64(.Milliseconds) > 2.5 && f64(.Milliseconds) < 2.0",
    ] {
        let got = codes(&format!("M.Track.where({w}).select(.Name)!;"));
        assert!(!got.contains(&lint), "{w}: {got:?}");
    }
}

#[test]
fn unguarded_length_only_where_the_text_can_end_up() {
    let lint = "unguarded_length".to_string();
    // a table made in the file checks its lengths
    let db = temp_db("made", "CREATE TABLE X (id INTEGER PRIMARY KEY);");
    let body = "M.create table Tag { id: i64 @pk @auto, name: String<20> }!;\n--- x\nfn add(n: String<20>) = M.Tag.insert({ name: n })!;\n--- y\nfn rename(id: i64, n: String<10>) = M.Tag.where(.id == id).update({ name: n })!;";
    assert_eq!(codes_on(&db, body), Vec::<String>::new());
    // so does an existing table with such a CHECK, and only it
    let db = temp_db(
        "checked",
        "CREATE TABLE A (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL CHECK (length(name) <= 20) CHECK (instr(CAST(name AS BLOB), x'00') = 0));
         CREATE TABLE A2 (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL CHECK (length(name) <= 20));
         CREATE TABLE B (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL CHECK (length(name) <= 30));
         CREATE TABLE C (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL);",
    );
    assert_eq!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.A.insert({ name: n })!;"), Vec::<String>::new());
    assert!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.B.insert({ name: n })!;").contains(&lint));
    // length() stops at NUL: without refusing NUL, the length is not bounded
    assert!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.A2.insert({ name: n })!;").contains(&lint));
    assert!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.C.insert({ name: n })!;").contains(&lint));
    // returning the stored (checked) column is fine; returning the parameter's own text is not
    assert_eq!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.A.insert({ name: n }).returning(.name)!;"), Vec::<String>::new());
    assert!(codes_on(&db, "--- x\nfn f(n: String<20>) = M.A.where(.id == 1).select(.name, (n ++ \"!\") as tag)!;").contains(&lint));
    // in filters, a longer value only fails to match
    assert_eq!(codes_on(&db, "--- x\nfn f(n: String<20>) = M.C.where(.name == n || .name.starts_with(n)).select(.id)!;"), Vec::<String>::new());
}

// ----- findings of the review ----------------------------------------------------------------------

#[test]
fn unguarded_length_follows_the_value_not_the_mention() {
    let lint = "unguarded_length".to_string();
    let db = temp_db(
        "flows",
        "CREATE TABLE T (id INTEGER PRIMARY KEY, s VARCHAR(10) NOT NULL);
         CREATE TABLE U (id INTEGER PRIMARY KEY, t TEXT NOT NULL, s VARCHAR(10));",
    );
    // the parameter only decides, or is cut to size
    for body in [
        "fn f(p: String<5>) = M.T.where(.id == 1).select((if .s == p { \"match\" } else { \"no\" }) as x)!;",
        "fn f(p: String<5>) = M.T.where(.id == 1).update({ s: if .s == p { \"m\" } else { \"n\" } })!;",
        "fn f(p: String<5>) = M.T.where(.id == 1).select((match p { \"a\" => \"x\", _ => \"y\" }) as x)!;",
        "fn f(p: String<5>) = M.T.where(.id == 1).select(p.truncate(3) as x)!;",
        "fn f(p: String<5>) = M.T.where(.id == 1).select(String(p) as x)!;",
        "fn f(p: String<5>) = M.T.where(.id == 1).select(.s).except(M.T.where(.s == p).select(p as s))!;",
    ] {
        let got = codes_on(&db, &format!("--- x\n{body}"));
        assert!(!got.contains(&lint), "{body}: {got:?}");
    }
    // ... or its text ends up in the value
    for body in [
        "fn f(p: String<5>) = M.T.where(.id == 1).select((if .s == p { p } else { \"no\" }) as x)!;",
        "fn f(p: String<5>) = M.T.where(.id == 1).select((p ++ \"!\").lower() as x)!;",
        "fn f(p: String<5>) = M.U.insert(M.T.where(.id == 1).select(.id, \"a\" as t, .s as s).union_all(M.T.where(.id == 2).select(.id, \"a\" as t, p as s)))!;",
    ] {
        let got = codes_on(&db, &format!("--- x\n{body}"));
        assert!(got.contains(&lint), "{body}: {got:?}");
    }
}

#[test]
fn quoted_text_is_not_a_check() {
    let db = temp_db(
        "quoted",
        "CREATE TABLE D3 (id INTEGER PRIMARY KEY, name VARCHAR(10) NOT NULL, x TEXT DEFAULT \"check(length(name)<=10)\");
         CREATE TABLE D6 (id INTEGER PRIMARY KEY, name VARCHAR(10) NOT NULL, \"weird check(length(name)<=10)\" INTEGER);",
    );
    for t in ["D3", "D6"] {
        let got = codes_on(&db, &format!("--- x\nfn f(p: String<5>) = M.{t}.insert({{ name: p }})!;"));
        assert!(got.contains(&"unguarded_length".to_string()), "{t}: {got:?}");
    }
}

#[test]
fn integer_ranges_never_make_an_error() {
    // a non-STRICT table can hold 5.5 in an integer column, so this may match: no hard error
    assert_eq!(codes("M.Track.where(!(.Milliseconds > 5 && .Milliseconds < 6)).select(.Name)!;"), Vec::<String>::new());
    // the lint still says so, and can be allowed
    assert!(codes("M.Track.where(.Milliseconds > 5 && .Milliseconds < 6).select(.Name)!;").contains(&"contradiction".to_string()));
}

#[test]
fn created_text_columns_refuse_nul() {
    let db = temp_db("nul", "CREATE TABLE X (id INTEGER PRIMARY KEY);");
    let src = format!("#M = sqlite(\"{db}\");\nM.create table Tag {{ id: i64 @pk @auto, name: String<5>, note: String }}!;\n");
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(&c.outputs[0].sql).unwrap();
    // 1 character before the NUL, 8 after: length() would say 1
    assert!(conn.execute("INSERT INTO Tag (name, note) VALUES (?1, 'x')", ["a\0bcdefgh"]).is_err());
    assert!(conn.execute("INSERT INTO Tag (name, note) VALUES ('ok', ?1)", ["a\0b"]).is_err());
    conn.execute("INSERT INTO Tag (name, note) VALUES ('héllo', 'fine')", []).unwrap();
    // read back, the table counts as length-checked: no lint for writing a parameter into it
    assert_eq!(codes_on(&db, "--- x\nfn add(n: String<5>) = M.Tag.insert({ name: n, note: \"\" })!;"), Vec::<String>::new());
}
