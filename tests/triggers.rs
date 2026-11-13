//! Triggers (`let trigger … = Db.T.after_insert().run(…)!;`, `name.drop()!;`), writes to views through `instead of`
//! triggers, and the `set_default` foreign key action. Everything runs on copies of Chinook.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use yqlc::diag::Severity;
use yqlc::{Compiled, FsLoader, Options, compile};

static COPY: AtomicUsize = AtomicUsize::new(0);

fn fresh_db() -> PathBuf {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("triggers_{}_{n}.sqlite", std::process::id()));
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"), &p).unwrap();
    p
}

fn comp_at(db: &Path, body: &str, opt: u8) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\"); #allow(unenforced_types, \"Chinook matches its types\");\n{body}\n", db.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { opt_level: opt, ..Options::default() });
    (c, src)
}

fn codes(body: &str) -> Vec<String> {
    let db = fresh_db();
    let c: Vec<String> = comp_at(&db, body, 1).0.diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect();
    let _ = std::fs::remove_file(db);
    c
}

/// The statements of a compiled file, without comments (a trigger is one line).
fn statements(c: &Compiled) -> Vec<String> {
    c.outputs[0].sql.split("\n\n").map(|b| b.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n")).filter(|s| !s.trim().is_empty()).collect()
}

/// Compiles `body` without errors or warnings and runs it on `db` with foreign keys on.
/// Returns the rows of each statement.
fn run_on(db: &Path, body: &str, opt: u8) -> Vec<Vec<Vec<Value>>> {
    let (c, src) = comp_at(db, body, opt);
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let conn = Connection::open(db).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    let mut out = Vec::new();
    for s in statements(&c) {
        // a `create table` with indexes is several statements
        if s.starts_with("CREATE") || s.starts_with("ALTER") || s.starts_with("DROP") {
            conn.execute_batch(&s).unwrap_or_else(|e| panic!("SQLite failed: {e}\n{s}"));
            out.push(Vec::new());
            continue;
        }
        let mut st = conn.prepare(&s).unwrap_or_else(|e| panic!("SQLite failed: {e}\n{s}"));
        let n = st.column_count();
        out.push(st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap_or_else(|e| panic!("SQLite failed: {e}\n{s}")));
    }
    out
}

fn text(v: &Value) -> &str {
    if let Value::Text(s) = v { s } else { panic!("{v:?}") }
}

fn int(v: &Value) -> i64 {
    if let Value::Integer(i) = v { *i } else { panic!("{v:?}") }
}

const SOFT_DELETE: &str = "M.create table Audit { id: i64 @pk @auto, what: String<40>, track: i64 }!;
M.Track.add_column(deleted_at: DateTime? = null)!;
let view live_tracks = M.Track.where(.deleted_at.is_null()).select(.TrackId, .Name, .AlbumId)!;
let trigger hide_track = M.live_tracks.instead_of_delete().run(old => {
  M.Track.where(.TrackId == old.TrackId).update({ deleted_at: now() })!;
  M.Audit.insert({ what: \"hidden\", track: old.TrackId })!;
})!;
let trigger rename_track = M.live_tracks.instead_of_update(.Name).run((old, new) => {
  M.Track.where(.TrackId == old.TrackId).update({ Name: new.Name })!;
})!;
let trigger keep_tracks = M.Track.before_delete().when(old => old.TrackId > 0).run(old => {
  fail(\"tracks are hidden, not deleted\")!;
})!;
let trigger log_insert = M.Track.after_insert().run(new => {
  M.Audit.insert({ what: \"added\", track: new.TrackId })!;
})!;";

#[test]
fn hiding_rows_instead_of_deleting_them() {
    for opt in 0..=2 {
        let db = fresh_db();
        let body = format!(
            "{SOFT_DELETE}
live_tracks.where(.TrackId == 2).delete()!;
live_tracks.where(.TrackId == 3).update({{ Name: \"renamed\" }})!;
M.Track.insert({{ TrackId: 9000, Name: \"new\", MediaTypeId: 1, Milliseconds: 1, UnitPrice: 0.99d }})!;
live_tracks.where(.TrackId < 5).order_by(.TrackId).select(.TrackId, .Name)!;
M.Audit.all_rows().order_by(.id).select(.what, .track)!;
M.Track.where(.TrackId == 2).select(.deleted_at.is_some() as hidden)!;"
        );
        let rows = run_on(&db, &body, opt);
        let n = rows.len();
        // track 2 is hidden from the view, not gone from the table; track 3 was renamed through it
        let live: Vec<(i64, &str)> = rows[n - 3].iter().map(|r| (int(&r[0]), text(&r[1]))).collect();
        assert_eq!(live, [(1, "For Those About To Rock (We Salute You)"), (3, "renamed"), (4, "Restless and Wild")], "-O{opt}");
        let audit: Vec<(&str, i64)> = rows[n - 2].iter().map(|r| (text(&r[0]), int(&r[1]))).collect();
        assert_eq!(audit, [("hidden", 2), ("added", 9000)], "-O{opt}");
        assert_eq!(int(&rows[n - 1][0][0]), 1);
        // a real delete on the table is stopped by the `before delete` trigger
        let conn = Connection::open(&db).unwrap();
        let err = conn.execute("DELETE FROM Track WHERE TrackId = 5", []).unwrap_err().to_string();
        assert!(err.contains("yqlc: tracks are hidden, not deleted"), "{err}");
        let _ = std::fs::remove_file(db);
    }
}

#[test]
fn trigger_sql() {
    let db = fresh_db();
    let (c, src) = comp_at(&db, SOFT_DELETE, 1);
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let sql = &c.outputs[0].sql;
    for want in [
        "CREATE TRIGGER \"hide_track\" INSTEAD OF DELETE ON \"live_tracks\" FOR EACH ROW BEGIN UPDATE \"Track\" SET \"deleted_at\" = datetime('now') WHERE \"Track\".\"TrackId\" = \"OLD\".\"TrackId\"; INSERT INTO \"Audit\" (\"what\", \"track\") VALUES ('hidden', \"OLD\".\"TrackId\"); END;",
        "CREATE TRIGGER \"rename_track\" INSTEAD OF UPDATE OF \"Name\" ON \"live_tracks\" FOR EACH ROW BEGIN",
        "CREATE TRIGGER \"keep_tracks\" BEFORE DELETE ON \"Track\" FOR EACH ROW WHEN \"OLD\".\"TrackId\" > 0 BEGIN SELECT RAISE(ABORT, 'yqlc: tracks are hidden, not deleted'); END;",
        "CREATE TRIGGER \"log_insert\" AFTER INSERT ON \"Track\" FOR EACH ROW BEGIN",
    ] {
        assert!(sql.contains(want), "missing:\n{want}\nin:\n{sql}");
    }
    let _ = std::fs::remove_file(db);
}

#[test]
fn triggers_of_the_database_are_read_back() {
    let db = fresh_db();
    run_on(&db, SOFT_DELETE, 1);
    // a later file sees the view's triggers: exported fns can write through it
    let body = "--- Hides a track.
fn hide(id: i64) = M.live_tracks.where(.TrackId == id).delete()!;
--- Renames a track.
fn rename(id: i64, name: String<200>) = M.live_tracks.where(.TrackId == id).update({ Name: name })!;";
    let (c, src) = comp_at(&db, body, 1);
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let conn = Connection::open(&db).unwrap();
    let stmts = statements(&c);
    conn.execute(&stmts[0], [7]).unwrap();
    conn.execute(&stmts[1], rusqlite::params![8, "eight"]).unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM live_tracks WHERE TrackId IN (7, 8)", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(conn.query_row("SELECT Name FROM Track WHERE TrackId = 8", [], |r| r.get::<_, String>(0)).unwrap(), "eight");
    drop(conn);
    // what the triggers do not cover stays an error
    for (stmt, code) in [
        ("M.live_tracks.insert({ TrackId: 9001, Name: \"x\", AlbumId: 1 })!;", "E0336"),
        ("M.live_tracks.where(.TrackId == 1).update({ AlbumId: 2 })!;", "E0336"),
        ("M.live_tracks.where(.TrackId == 1).update({ Name: \"x\", AlbumId: 2 })!;", "E0336"),
        ("let trigger hide_track = M.live_tracks.instead_of_delete().run(old => { fail(\"x\")!; })!;", "E0346"),
        ("let trigger HIDE_TRACK = M.Track.after_delete().run(old => { fail(\"x\")!; })!;", "E0346"),
        // SQLite would return the values given to the view, not what the trigger stored
        ("M.live_tracks.where(.TrackId == 1).update({ Name: \"x\" }).returning(.Name)!;", "E0336"),
        ("nope.drop()!;", "E0203"),
    ] {
        let got: Vec<String> = comp_at(&db, stmt, 1).0.diags.iter().filter(|d| d.severity != Severity::Info && d.code_str() != "unused_db").map(|d| d.code_str()).collect();
        assert_eq!(got, [code], "{stmt}");
    }
    // after dropping the trigger, the view is read-only again, also for exported fns (which are
    // checked against the schema the script leaves)
    let dropped = "hide_track.drop()!;\nM.live_tracks.where(.TrackId == 1).delete()!;";
    let got: Vec<String> = comp_at(&db, dropped, 1).0.diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect();
    assert_eq!(got, ["E0336"]);
    let (c, _) = comp_at(&db, "hide_track.drop()!;", 1);
    assert!(c.outputs[0].sql.contains("DROP TRIGGER \"hide_track\";"));
    let _ = std::fs::remove_file(db);
}

#[test]
fn trigger_errors() {
    let view = "let view v = M.Track.where(.TrackId < 10).select(.TrackId, .Name)!;\n";
    for (body, code) in [
        // timing and target
        ("let trigger t = M.v.before_delete().run(old => { fail(\"x\")!; })!;", "E0358"),
        ("let trigger t = M.Track.instead_of_delete().run(old => { fail(\"x\")!; })!;", "E0358"),
        ("let trigger t = M.Nope.after_delete().run(old => { fail(\"x\")!; })!;", "E0201"),
        // `old` / `new` exist by event
        ("let trigger t = M.Track.after_insert().run(new => { M.Genre.where(.GenreId == old.TrackId).delete()!; })!;", "E0358"),
        ("let trigger t = M.Track.after_delete().run(old => { M.Genre.where(.GenreId == new.TrackId).delete()!; })!;", "E0358"),
        // the body
        ("let trigger t = M.Track.after_delete().run(old => { })!;", "E0358"),
        ("let trigger t = M.Track.after_delete().run(old => { M.Genre.where(.GenreId == old.TrackId).select(.Name)!; })!;", "E0358"),
        ("let trigger t = M.Track.after_delete().run(old => { M.Genre.where(.GenreId == old.TrackId).delete().returning(.GenreId)!; })!;", "E0358"),
        ("let trigger t = M.Track.after_delete().run(old => { M.Track.add_index(.Name)!; })!;", "E0349"),
        ("let trigger t = M.Track.after_delete().run(old => { fail(old.Name)!; })!;", "E0358"),
        ("let g = M.Genre.where(.GenreId > 20).select(.GenreId);\nlet trigger t = M.Track.after_delete().run(old => { M.Genre.where(.GenreId.in(g.all_rows().select(.GenreId))).delete()!; })!;", "E0358"),
        // columns and conditions
        ("let trigger t = M.Track.after_update(.Nme).run((old, new) => { fail(\"x\")!; })!;", "E0202"),
        ("let trigger t = M.Track.after_delete().when(old => old.Name).run(old => { fail(\"x\")!; })!;", "E0301"),
        ("let trigger t = M.Track.after_delete().run(old => { M.Genre.where(.GenreId == old.Nope).delete()!; })!;", "E0202"),
        // the safety rules hold inside a trigger
        ("let trigger t = M.Track.after_delete().run(old => { M.Genre.delete()!; })!;", "E0304"),
        // not a value, not in an exported fn
        ("--- x\nfn f() = M.Track.where(.TrackId == 1).select(.Name)!;\nfn g() = t;\nlet trigger t = M.Track.after_delete().run(old => { fail(\"x\")!; })!;\nlet trigger t = M.Track.after_insert().run(new => { fail(\"x\")!; })!;", "E0205"),
        // the rows a trigger gives, by event
        ("let trigger t = M.Track.after_update().run(new => { fail(\"x\")!; })!;", "E0329"),
        ("let trigger t = M.Track.after_insert().run((old, new) => { fail(\"x\")!; })!;", "E0329"),
        ("let trigger t = M.Track.after_update().when(new => new.TrackId > 0).run((old, new) => { fail(\"x\")!; })!;", "E0329"),
        ("let trigger t = M.Track.after_update().run((r, r) => { fail(\"x\")!; })!;", "E0205"),
        // a bare name is a view
        ("let trigger t = Track.after_delete().run(old => { fail(\"x\")!; })!;", "E0201"),
        // a view cannot be upserted
        ("let trigger t = M.v.instead_of_insert().run(new => { M.Genre.insert({ GenreId: new.TrackId, Name: new.Name })!; })!;\nv.insert({ TrackId: 1, Name: \"x\" }).on_conflict(.TrackId).ignore()!;", "E0336"),
    ] {
        let body = if body.contains("M.v.") || body.contains(" v.") || body.contains("v.insert") { format!("{view}{body}") } else { body.to_string() };
        let got = codes(&body);
        assert!(got.contains(&code.to_string()), "expected {code} for:\n{body}\ngot {got:?}");
    }
    // syntax
    for body in [
        "M.create trigger t after delete on Track { fail(\"x\")!; }!;",
        "M.drop trigger t!;",
        "let trigger t = M.Track.after_delete().run(old => { fail(\"x\"); })!;",
        "let trigger t = M.Track.after_delete()!;",
        "let trigger t = M.Track.after_select().run(old => { fail(\"x\")!; })!;",
        "let trigger t = M.Track.after_insert(.Name).run(new => { fail(\"x\")!; })!;",
        "let trigger t = M.Track.after_delete().run(old => { fail(\"x\")!; }).when(old => true)!;",
        "let trigger t = M.Track.after_delete().run(old => { fail(\"x\")!; });",
    ] {
        let got = codes(body);
        assert!(got.iter().any(|c| c == "E0101" || c == "E0105"), "{body}: {got:?}");
    }
}

#[test]
fn values_of_the_old_and_new_rows_are_checked() {
    // without trusting the data, `old.Name` is read through its run-time check
    let db = fresh_db();
    let src = format!("#M = sqlite(\"{}\");\nM.create table Log {{ id: i64 @pk @auto, name: String<200> }}!;\nlet trigger keep_names = M.Track.after_delete().run(old => {{ M.Log.insert({{ name: old.Name }})!; }})!;\n", db.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    assert!(c.outputs[0].sql.contains("typeof(\"OLD\".\"Name\") = 'text'"), "{}", c.outputs[0].sql);
    let conn = Connection::open(&db).unwrap();
    for s in statements(&c) {
        conn.execute_batch(&s).unwrap();
    }
    // a name that is not text (a blob) fails the delete instead of being logged
    conn.execute_batch("PRAGMA foreign_keys = OFF; UPDATE Track SET Name = x'41' WHERE TrackId = 1;").unwrap();
    let err = conn.execute("DELETE FROM Track WHERE TrackId = 1", []).unwrap_err().to_string();
    assert!(err.contains("yqlc: Track.Name holds a value that is not String<200>"), "{err}");
    conn.execute("DELETE FROM Track WHERE TrackId = 2", []).unwrap();
    assert_eq!(conn.query_row("SELECT name FROM Log", [], |r| r.get::<_, String>(0)).unwrap(), "Balls to the Wall");
    let _ = std::fs::remove_file(db);
}

#[test]
fn set_default_follows_the_parent() {
    let db = fresh_db();
    let body = "M.create table Shelf { id: i64 @pk, name: String<40> }!;
M.create table Book { id: i64 @pk, shelf: i64 @ref(M.Shelf.id) @on_delete(set_default) @on_update(cascade) = 1 }!;
M.Shelf.insert([{ id: 1, name: \"unsorted\" }, { id: 2, name: \"fiction\" }])!;
M.Book.insert([{ id: 10, shelf: 2 }, { id: 11, shelf: 2 }])!;
M.Shelf.where(.id == 2).delete()!;
M.Book.all_rows().order_by(.id).select(.shelf)!;";
    let rows = run_on(&db, body, 1);
    assert_eq!(rows.last().unwrap().iter().map(|r| int(&r[0])).collect::<Vec<_>>(), [1, 1]);
    let (c, _) = comp_at(&db, "M.create table B2 { id: i64 @pk, shelf: i64 @ref(M.Genre.GenreId) @on_delete(set_default) = 1 }!;", 1);
    assert!(c.outputs[0].sql.contains("ON DELETE SET DEFAULT"), "{}", c.outputs[0].sql);
    // it needs a default to set
    assert_eq!(codes("M.create table B3 { id: i64 @pk, g: i64 @ref(M.Genre.GenreId) @on_delete(set_default) }!;"), ["E0347"]);
    let _ = std::fs::remove_file(db);
}

// ----- findings of the review ---------------------------------------------------------------------

#[test]
fn the_new_rows_id_is_not_known_before_the_insert() {
    let tables = "M.create table Item { id: i64 @pk @auto, name: String<20> }!;\nM.create table Lg { id: i64 @pk @auto, n: i64 }!;\n";
    // SQLite reads `NEW.id` as -1 here
    assert_eq!(codes(&format!("{tables}let trigger t = M.Item.before_insert().run(new => {{ M.Lg.insert({{ n: new.id }})!; }})!;")), ["E0358"]);
    assert_eq!(codes(&format!("{tables}let trigger t = M.Item.before_insert().when(new => new.id > 0).run(new => {{ fail(\"x\")!; }})!;")), ["E0358"]);
    assert_eq!(codes(&format!("{tables}let trigger t = M.Item.before_insert().run(new => {{ M.Lg.where(l => M.Lg.where(.n == new.id).exists() && l.n > 0).delete()!; }})!;")), ["E0358"]);
    // other columns of the new row are known, and after the insert the id is
    let db = fresh_db();
    let body = format!(
        "{tables}let trigger t = M.Item.before_insert().run(new => {{ M.Lg.insert({{ n: new.name.len() }})!; }})!;
let trigger u = M.Item.after_insert().run(new => {{ M.Lg.insert({{ n: new.id }})!; }})!;
M.Item.insert({{ name: \"abc\" }})!;
M.Lg.all_rows().order_by(.id).select(.n)!;"
    );
    let rows = run_on(&db, &body, 1);
    assert_eq!(rows.last().unwrap().iter().map(|r| int(&r[0])).collect::<Vec<_>>(), [3, 1]);
    let _ = std::fs::remove_file(db);
}

#[test]
fn triggers_written_by_hand_are_read_exactly() {
    let db = fresh_db();
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE VIEW v AS SELECT GenreId, Name FROM Genre;
         CREATE VIEW w AS SELECT GenreId AS Gen, GenreId AS \"Gen Id\", Name FROM Genre;
         CREATE TRIGGER \"x instead insert\" INSTEAD OF DELETE ON V BEGIN SELECT 1; END;
         CREATE TRIGGER t2 /* instead of update */ INSTEAD OF DELETE ON v BEGIN SELECT 1; END;
         CREATE TRIGGER t3 INSTEAD OF UPDATE OF \"Gen Id\" ON w BEGIN SELECT 1; END;",
    )
    .unwrap();
    drop(conn);
    let got = |stmt: &str| -> Vec<String> { comp_at(&db, stmt, 1).0.diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect() };
    // the view has delete triggers only (one of them written `ON V`)
    assert_eq!(got("M.v.where((.GenreId ?? 0) == 1).delete()!;"), Vec::<String>::new());
    assert_eq!(got("M.v.insert({ GenreId: 99, Name: \"x\" })!;"), ["E0336"]);
    assert_eq!(got("M.v.where((.GenreId ?? 0) == 1).update({ Name: \"b\" })!;"), ["E0336"]);
    // `UPDATE OF "Gen Id"` is one column, not `Gen` and `Id`
    assert_eq!(got("M.w.where((.Gen ?? 0) == 1).update({ Gen: 7 })!;"), ["E0336"]);
    // their names are taken, whatever the case of the table in their SQL
    assert_eq!(got("let trigger T2 = M.v.instead_of_insert().run(new => { M.Genre.insert({ GenreId: new.GenreId ?? 0, Name: new.Name })!; })!;"), ["E0346"]);
    assert_eq!(got("t2.drop()!;"), Vec::<String>::new());
    let _ = std::fs::remove_file(db);
}

#[test]
fn what_a_trigger_reads_exists_inside_a_trigger() {
    // a `let` in the condition, like in the body
    assert_eq!(codes("let small = M.Genre.where(.GenreId < 3).select(.GenreId);\nlet trigger t = M.Album.after_delete().when(old => old.AlbumId.in(small.all_rows().select(.GenreId))).run(old => { fail(\"x\")!; })!;"), ["E0358"]);
    // a `let temp` view lives on one connection
    assert_eq!(codes("let temp tv = M.Genre.where(.GenreId < 3).select(.GenreId)!;\nlet trigger t = M.Album.after_delete().run(old => { M.Artist.where(.ArtistId.in(tv.all_rows().select(.GenreId))).delete()!; })!;"), ["E0358"]);
    // inside a trigger, `OLD` and `NEW` are the rows, so tables of that name cannot be used
    let got = codes("M.create table OLD { id: i64 @pk }!;\nlet trigger t = M.Genre.after_delete().run(old => { M.OLD.where(.id == old.GenreId).delete()!; })!;");
    assert_eq!(got, ["E0358"]);
    // a trigger may have the name of a table or an index: SQLite keeps those names apart
    assert_eq!(codes("let trigger Genre = M.Album.after_delete().run(old => { fail(\"x\")!; })!;"), Vec::<String>::new());
}

#[test]
fn the_old_trigger_syntax_shows_the_new_one() {
    let db = fresh_db();
    let (c, _) = comp_at(&db, "M.create trigger keep before delete on Invoice when old.Total > 0d { fail(\"kept\")!; }!;\nM.drop trigger keep!;", 1);
    let helps: Vec<String> = c.diags.iter().flat_map(|d| d.helps.iter().map(|h| h.msg.clone())).collect();
    assert!(helps.iter().any(|h| h == "write `let trigger keep = M.Invoice.before_delete().when(old => …).run(old => { … })!;`"), "{helps:?}");
    let fix = c.diags.iter().flat_map(|d| d.helps.iter()).find_map(|h| h.suggestion.as_ref()).unwrap();
    assert_eq!(fix.replacement, "keep.drop()");
    let _ = std::fs::remove_file(db);
}

#[test]
fn a_trigger_on_a_view_may_name_it_alone() {
    let body = "let view v = M.Track.where(.TrackId < 10).select(.TrackId, .Name)!;
        let trigger hide = v.instead_of_delete().run(gone => { M.Track.where(.TrackId == gone.TrackId).update({ Name: \"hidden\" })!; })!;
        v.where(.TrackId == 1).delete()!;";
    assert!(codes(body).is_empty(), "{:?}", codes(body));
}
