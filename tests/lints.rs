//! The `contradiction` lint: when it fires and, as importantly, when not; and the CHECKs that
//! `create table` writes for text.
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

// ----- findings of the review ----------------------------------------------------------------------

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
}
