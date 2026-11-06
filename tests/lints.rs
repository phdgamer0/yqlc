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
        "CREATE TABLE A (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL CHECK (length(name) <= 20));
         CREATE TABLE B (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL CHECK (length(name) <= 30));
         CREATE TABLE C (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL);",
    );
    assert_eq!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.A.insert({ name: n })!;"), Vec::<String>::new());
    assert!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.B.insert({ name: n })!;").contains(&lint));
    assert!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.C.insert({ name: n })!;").contains(&lint));
    // returning the stored (checked) column is fine; returning the parameter's own text is not
    assert_eq!(codes_on(&db, "--- x\nfn add(n: String<20>) = M.A.insert({ name: n }).returning(.name)!;"), Vec::<String>::new());
    assert!(codes_on(&db, "--- x\nfn f(n: String<20>) = M.A.where(.id == 1).select(.name, (n ++ \"!\") as tag)!;").contains(&lint));
    // in filters, a longer value only fails to match
    assert_eq!(codes_on(&db, "--- x\nfn f(n: String<20>) = M.C.where(.name == n || .name.starts_with(n)).select(.id)!;"), Vec::<String>::new());
}
