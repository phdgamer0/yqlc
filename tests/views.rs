//! `let view` and `let temp`: a `let` that lives in the database (VIEW) or on the script's
//! connection (TEMP VIEW) instead of one statement (CTE).
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::PathBuf;
use yqlc::{Compiled, FsLoader, Options, compile};

fn copy(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("views_{name}_{}.sqlite", std::process::id()));
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"), &p).unwrap();
    p.display().to_string()
}

fn comp(db: &str, body: &str) -> Compiled {
    let src = format!("#M = sqlite(\"{db}\");\n{body}\n");
    compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default())
}

fn codes(db: &str, body: &str) -> Vec<String> {
    comp(db, body).diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect()
}

/// Compiles (no errors), runs every statement on `db`, and returns the rows of the last one.
fn run(db: &str, body: &str) -> Vec<Vec<Value>> {
    let src = format!("#M = sqlite(\"{db}\");\n{body}\n");
    let c = comp(db, body);
    assert!(c.diags.iter().all(|d| d.severity == yqlc::diag::Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let conn = Connection::open(db).unwrap();
    let stmts: Vec<&str> = c.outputs[0].sql.split(";\n").map(str::trim).filter(|s| !s.is_empty() && !s.lines().all(|l| l.starts_with("--"))).collect();
    let mut last = Vec::new();
    for s in stmts {
        let s: String = s.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n");
        let mut st = conn.prepare(&s).unwrap_or_else(|e| panic!("{e}\n{s}"));
        let n = st.column_count();
        last = st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap();
    }
    last
}

#[test]
fn views_are_created_and_read_like_tables() {
    let db = copy("create");
    let rows = run(
        &db,
        "let long = M.Track.where(.Milliseconds > 300000).select(.TrackId, .Name);
let view long_tracks = long.where(.TrackId < 100).select(.TrackId, .Name)!;
let temp mine = M.Album.where(.ArtistId == 1).select(.AlbumId, .Title)!;
long_tracks.all_rows().order_by(.TrackId).select(.TrackId)!;
M.long_tracks.where(.TrackId > 0).select(.Name)!;
mine.all_rows().order_by(.AlbumId).all_cols()!;",
    );
    assert_eq!(rows, [vec![Value::Integer(1), Value::Text("For Those About To Rock We Salute You".into())], vec![Value::Integer(4), Value::Text("Let There Be Rock".into())]]);
    // the permanent view is in the database; the temporary one was not kept
    let conn = Connection::open(&db).unwrap();
    let kinds: Vec<String> = conn.prepare("SELECT name FROM sqlite_schema WHERE type = 'view'").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(kinds, ["long_tracks"]);
    // read back from the database, its columns have their YQL types (recorded in the view's SQL),
    // and the values are checked when read
    assert_eq!(codes(&db, "M.long_tracks.where(.TrackId == 1).select(.Name)!;"), Vec::<String>::new());
    let c = comp(&db, "--- x\nfn f(id: i64) = M.long_tracks.where(.TrackId == id).select(.Name)!;");
    let v: serde_json::Value = serde_json::from_str(&c.outputs[0].manifest).unwrap();
    assert_eq!(v["queries"][0]["columns"][0]["type"], "String<200>");
    assert!(c.outputs[0].sql.contains("long_tracks.Name holds a value that is not String<200>"), "{}", c.outputs[0].sql);
}

#[test]
fn view_sql_reads_lets_inside_and_keeps_guards() {
    let db = copy("sql");
    let c = comp(&db, "let long = M.Track.where(.Milliseconds > 300000).select(.TrackId, .Name);\nlet view v = long.all_rows().select(.Name)!;\nv.all_rows().select(.Name)!;");
    let sql = &c.outputs[0].sql;
    // the `let`s go inside the view; its reads are checked, so reading the view needs no check
    assert!(sql.contains("CREATE VIEW \"v\" AS /* yqlc: {\"Name\":\"String<200>\"} */ WITH \"long\" AS ("), "{sql}");
    assert!(sql.contains("json_extract"), "{sql}");
    assert!(sql.contains("SELECT \"v\".\"Name\" FROM \"v\";"), "{sql}");
}

#[test]
fn view_errors() {
    let db = copy("errors");
    for (body, code) in [
        ("let temp t = M.Album.where(.ArtistId < 3).select(.AlbumId)!;\n--- x\nfn f(id: i64) = t.where(.AlbumId == id).select(.AlbumId)!;", "E0349"),
        ("let temp t = M.Album.where(.ArtistId < 3).select(.AlbumId)!;\n--- x\nfn f(id: i64) = M.t.where(.AlbumId == id).select(.AlbumId)!;", "E0349"),
        ("let view v = M.Album.where(.ArtistId < 3).select(.AlbumId);", "E0105"),
        ("let x = M.Album.where(.ArtistId < 3).select(.AlbumId)!;", "E0102"),
        ("let view Album = M.Album.where(.ArtistId < 3).select(.AlbumId)!;", "E0341"),
        ("let rec view r = M.Album.where(.ArtistId < 3).select(.AlbumId)!;", "E0342"),
        ("v.all_rows().select(.AlbumId)!;\nlet view v = M.Album.where(.ArtistId < 3).select(.AlbumId)!;", "E0203"),
        ("let view v = M.Album.where(.ArtistId < 3).select(.AlbumId)!;\nM.v.all_rows().drop()!;", "E0306"),
        ("let view v = M.Album.where(.ArtistId < 3).select(.AlbumId)!;\nM.v.truncate()!;", "E0336"),
    ] {
        let got = codes(&db, &format!("#allow(unenforced_types, \"t\");\n{body}"));
        assert!(got.contains(&code.to_string()), "{body}: {got:?}");
    }
    // a `let` named `view` is still a plain `let`
    assert_eq!(codes(&db, "#allow(unenforced_types, \"t\");\nlet view = M.Album.where(.ArtistId < 3).select(.AlbumId);\nview.all_rows().all_cols()!;"), Vec::<String>::new());
}
