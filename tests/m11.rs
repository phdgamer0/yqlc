//! Milestone 11: what the SQL drills showed missing. NULL narrowing, `.is` / `.is_not`, divisions
//! by values known to be nonzero, `count_distinct`, grouping by a key, text to number, updates
//! that read their own row, `Db.values([...])`, a `.where` before a join, and lint attributes
//! inside trigger and `tx` bodies. Each feature is run on Chinook and its rows are checked.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use yqlc::diag::Severity;
use yqlc::{Compiled, FsLoader, Options, compile};

static COPY: AtomicUsize = AtomicUsize::new(0);

fn fresh_db() -> PathBuf {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m11_{}_{n}.sqlite", std::process::id()));
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"), &p).unwrap();
    p
}

fn comp(db: &std::path::Path, body: &str) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\");\n#allow(unenforced_types, \"the data is trusted in these tests\");\n{body}\n", db.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    (c, src)
}

fn codes(body: &str) -> Vec<String> {
    let db = fresh_db();
    let c = comp(&db, body).0.diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect();
    let _ = std::fs::remove_file(db);
    c
}

/// Compiles `body` (it must have no warnings), runs every statement on a fresh Chinook, and
/// returns the rows of the last one.
fn rows(body: &str) -> Vec<Vec<Value>> {
    let db = fresh_db();
    let (c, src) = comp(&db, body);
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let con = Connection::open(&db).unwrap();
    let mut last = Vec::new();
    for st in c.outputs[0].sql.split(";\n").map(str::trim).filter(|s| !s.is_empty()) {
        let st: String = st.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n");
        if st.trim().is_empty() {
            continue;
        }
        let mut stmt = con.prepare(&st).unwrap_or_else(|e| panic!("{e}\n{st}"));
        let n = stmt.column_count();
        last = stmt.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().map(Result::unwrap).collect();
    }
    let _ = std::fs::remove_file(db);
    last
}

fn int(v: i64) -> Value {
    Value::Integer(v)
}

#[test]
fn narrowing_after_tests() {
    // `&&`, `||`, `if` and `.where` all narrow a tested column
    assert_eq!(rows("M.Track.where(.Composer.is_some() && .Composer.len() > 60).select(count() as n)!;"), rows("M.Track.where((.Composer ?? \"\").len() > 60).select(count() as n)!;"));
    assert_eq!(
        rows("M.Track.where(.TrackId < 10).select(.TrackId, if .Composer.is_some() { .Composer.len() } else { -1 } as n).order_by(.TrackId)!;"),
        rows("#allow(useless_default, \"the reference: no narrowing\")\nM.Track.where(.TrackId < 10).select(.TrackId, if .Composer.is_some() { (.Composer ?? \"\").len() } else { -1 } as n).order_by(.TrackId)!;")
    );
    assert_eq!(rows("M.Track.where(.Composer.is_null() || .Composer.starts_with(\"AC\")).select(count() as n)!;"), rows("#allow(useless_default, \"the reference: no narrowing\")\nM.Track.where(.Composer.is_null() || (.Composer ?? \"\").starts_with(\"AC\")).select(count() as n)!;"));
    assert_eq!(rows("M.Track.where(.Composer.is_some()).where(.TrackId < 2).select(.Composer ++ \"!\" as c)!;"), vec![vec![Value::Text("Angus Young, Malcolm Young, Brian Johnson!".into())]]);
    // the `else` of a NULL test is narrowed too
    assert!(codes("M.Track.where(.TrackId < 3).select(if .Composer.is_null() { 0 } else { .Composer.len() } as n)!;").is_empty());
    // without a test: still an error
    assert_eq!(codes("M.Track.where(.TrackId < 3).select(.Composer.len() as n)!;"), vec!["E0302"]);
    // `!` flips the test
    assert!(codes("M.Track.where(!.Composer.is_null() && .Composer.len() > 3).select(.Name)!;").is_empty());
    // the left side of `||` with `is_some` says nothing about the right side
    assert_eq!(codes("M.Track.where(.Composer.is_some() || .Composer.len() > 3).select(.Name)!;"), vec!["E0302"]);
    // a now-useless default is reported
    assert_eq!(codes("M.Track.where(.Composer.is_some()).select((.Composer ?? \"\") as c)!;"), vec!["useless_default"]);
}

#[test]
fn null_safe_comparison() {
    // 3 is AlbumId of 3 tracks; is_not keeps the NULL composers that `!=` would drop
    let n = rows("M.Track.where(.Composer.is_not(\"AC/DC\")).select(count() as n)!;");
    let all = rows("M.Track.all_rows().select(count() as n)!;");
    let acdc = rows("M.Track.where(.Composer.is(\"AC/DC\")).select(count() as n)!;");
    let (Value::Integer(n), Value::Integer(all), Value::Integer(acdc)) = (&n[0][0], &all[0][0], &acdc[0][0]) else { panic!() };
    assert_eq!(n + acdc, *all);
    assert_eq!(codes("M.Track.where(.Composer.is(null)).select(.Name)!;"), vec!["E0302"]);
    assert_eq!(codes("M.Track.where(.Name.is(\"x\")).select(.Name)!;"), vec!["useless_null_check"]);
    assert_eq!(codes("M.Track.where(.Composer.is(3)).select(.Name)!;"), vec!["E0301"]);
}

#[test]
fn divisions_known_nonzero() {
    // `count()` of a group is at least 1
    assert!(codes("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, f64(sum(.Milliseconds)) / f64(count()) as avg_ms)!;").is_empty());
    assert!(codes("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, sum(.Milliseconds) / count() as avg_ms)!;").is_empty());
    // over a whole (maybe empty) table it may be 0
    assert_eq!(codes("M.Track.all_rows().select(round(f64(1) / f64(count()), 2) as x)!;"), vec!["E0302"]);
    // a CHECK constraint that excludes 0
    let ddl = "M.create table Box { id: i64 @pk, w: i64 @check(.w > 0) }!;\nM.Box.insert({ id: 1, w: 4 })!;\n";
    assert_eq!(rows(&format!("{ddl}M.Box.all_rows().select(100 / .w as q)!;")), vec![vec![int(25)]]);
    assert_eq!(codes("M.Track.where(.TrackId < 3).select(.Milliseconds / .Bytes as x)!;"), vec!["E0302"]);
}

#[test]
fn distinct_aggregates() {
    assert_eq!(rows("M.Invoice.all_rows().select(count_distinct(.CustomerId) as n)!;"), vec![vec![int(59)]]);
    assert_eq!(rows("M.Track.where(.AlbumId.is(1)).select(count_distinct(.UnitPrice) as n, sum_distinct(.MediaTypeId) as s)!;"), vec![vec![int(1), int(1)]]);
    // NULLs are not counted, and there is no `count_nullable` warning
    assert_eq!(rows("M.Track.all_rows().select(count_distinct(.Composer) as n)!;"), rows("let c = M.Track.where(.Composer.is_some()).select(.Composer).distinct();\nc.all_rows().select(count() as n)!;"));
    assert_eq!(codes("M.Track.all_rows().select(count_distinct(.Name).over() as n)!;"), vec!["E0353"]);
}

#[test]
fn count_of_left_join_matches_is_not_linted() {
    assert!(codes("M.Album.all_rows().left_join(M.Track).group_by(.Album.AlbumId).select(.Album.AlbumId, count(.Track.TrackId) as n)!;").is_empty());
    // a column that is nullable in its own table still is
    assert_eq!(codes("M.Album.all_rows().left_join(M.Track).group_by(.Album.AlbumId).select(.Album.AlbumId, count(.Track.Composer) as n)!;"), vec!["count_nullable"]);
}

#[test]
fn grouping_by_a_key_groups_its_table() {
    let r = rows("M.Customer.all_rows().join(M.Invoice).group_by(.Customer.CustomerId).select(.Customer.FirstName, .Customer.LastName, count() as n)!;");
    assert_eq!(r.len(), 59);
    assert!(r.iter().all(|row| row[2] == int(7) || row[2] == int(6)), "{r:?}");
    // a column that is not unique does not
    assert_eq!(codes("M.Album.all_rows().join(M.Track).group_by(.Album.Title).select(.Album.ArtistId, count() as n)!;"), vec!["E0307"]);
    // only the table whose key is grouped
    assert_eq!(codes("M.Album.all_rows().join(M.Track).group_by(.Album.AlbumId).select(.Track.Name, count() as n)!;"), vec!["E0307"]);
}

#[test]
fn text_to_number() {
    let r = rows(
        "M.Track.where(.TrackId == 1).select(i64(String(.TrackId) ++ \"0\") as a, i64(.Name) as b, f64(String(.TrackId) ++ \".5\") as c, i64(\" 42 \") as d, f64(\"2e3\") as e)!;",
    );
    assert_eq!(r, vec![vec![int(10), Value::Null, Value::Real(1.5), int(42), Value::Real(2000.0)]]);
    // text that SQLite's CAST would read as a number, but that is not written like one
    for bad in ["+5", "012", "0x1F", "1.", "12abc", "", " ", "1.5", "9223372036854775808", "Infinity", "NaN"] {
        let r = rows(&format!("M.Track.where(.TrackId == 1).select(i64(.Name ++ \"{bad}\") as a)!;").replace(".Name ++ ", "String(.TrackId).substr(0, 0) ++ "));
        assert_eq!(r, vec![vec![Value::Null]], "i64({bad:?})");
    }
    let r = rows("M.Track.where(.TrackId == 1).select(i64(String(.TrackId).substr(0, 0) ++ \"-9223372036854775808\") as a, i64(String(.TrackId).substr(0, 0) ++ \"-0\") as b)!;");
    assert_eq!(r, vec![vec![int(i64::MIN), int(0)]]);
    // literals are converted by the compiler
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(i64(\"12a\") as a)!;"), vec!["E0313"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(i32(.Name) as a)!;"), vec!["E0316"]);
}

#[test]
fn updates_that_read_their_row() {
    let r = rows(
        "M.Album.where(.AlbumId < 4).update(a => { Title: (a.Title ++ \" (\" ++ String(M.Track.where(.AlbumId.is(a.AlbumId)).select(count() as n)) ++ \")\").truncate(160) })!;\n\
         M.Album.where(.AlbumId < 4).select(.Title).order_by(.AlbumId)!;",
    );
    assert_eq!(r, vec![vec![Value::Text("For Those About To Rock We Salute You (10)".into())], vec![Value::Text("Balls to the Wall (1)".into())], vec![Value::Text("Restless and Wild (3)".into())]]);
    assert_eq!(codes("M.Album.where(.AlbumId < 4).update(3)!;"), vec!["E0312"]);
}

#[test]
fn constant_tables() {
    let r = rows("M.values([{ y: \"2025\", n: 1 }, { y: \"2026\", n: null }]).select(.y, .n).order_by(.y)!;");
    assert_eq!(r, vec![vec![Value::Text("2025".into()), int(1)], vec![Value::Text("2026".into()), Value::Null]]);
    // a `let` over one, joined
    let r = rows(
        "let bands = M.values([{ lo: 0, hi: 200000, label: \"short\" }, { lo: 200000, hi: 100000000, label: \"long\" }]);\n\
         M.Track.where(.AlbumId.is(1)).join(bands, (t, b) => t.Milliseconds >= b.lo && t.Milliseconds < b.hi).group_by(.bands.label).select(.bands.label, count() as n).order_by(.label)!;",
    );
    assert_eq!(r, vec![vec![Value::Text("long".into()), int(9)], vec![Value::Text("short".into()), int(1)]]);
    // the seed of a recursive series
    let r = rows("let rec s = M.values([{ n: 1 }]).union_all(s.where(.n < 4).select(.n + 1 as n));\ns.all_rows().select(.n)!;");
    assert_eq!(r, vec![vec![int(1)], vec![int(2)], vec![int(3)], vec![int(4)]]);
    assert_eq!(codes("M.values([]).select(.n)!;"), vec!["E0318"]);
    assert_eq!(codes("M.values([{ a: 1 }, { b: 2 }]).select(.a)!;"), vec!["E0334"]);
    assert_eq!(codes("M.values([{ a: 1 }, { a: \"x\" }]).select(.a)!;"), vec!["E0301"]);
    assert_eq!(codes("M.values([{ a: 1 }]).all_rows().select(.a)!;"), vec!["E0306"]);
    assert_eq!(codes("M.Track.where(t => M.values([{ a: t.TrackId }]).exists()).select(.Name)!;"), vec!["E0203"]);
    assert_eq!(codes("M.values([{ a: 1 }]).delete()!;"), vec!["E0336"]);
}

#[test]
fn where_before_a_join() {
    let r = rows("M.Album.where(.AlbumId < 3).left_join(M.Track).group_by(.Album.AlbumId).select(.Album.AlbumId, count(.Track.TrackId) as n).order_by(.AlbumId)!;");
    assert_eq!(r, vec![vec![int(1), int(10)], vec![int(2), int(1)]]);
    assert_eq!(codes("M.Album.where(.AlbumId < 3).right_join(M.Track).select(.Album.Title)!;"), vec!["E0310"]);
    assert_eq!(codes("M.Album.all_rows().select(.Title).join(M.Track).select(.Album.Title)!;"), vec!["E0310"]);
}

#[test]
fn failed_statements_do_not_report_unused_names() {
    // the `let` is used by a statement that failed: no `unused_let`
    assert_eq!(codes("let long = M.Track.where(.Milliseconds > 300000).select(.TrackId, .AlbumId);\nM.Album.all_rows().select(.Title).join(long, (a, l) => a.AlbumId == l.AlbumId)!;"), vec!["E0310"]);
    // a failed `let view`: its triggers and uses are not reported again
    let c = codes("let view v = M.Album.all_rows().select(.Title).join(M.Track)!;\nlet trigger t = v.instead_of_delete().run(old => { M.Album.where(.Title == old.Title).delete()!; })!;\nM.v.all_rows().select(.Title)!;");
    assert_eq!(c, vec!["E0310"]);
}

#[test]
fn lint_attributes_inside_bodies() {
    let t = "let trigger t = M.Genre.after_insert().run(new => {\n    #allow(unindexed_filter, \"a test\")\n    M.Genre.where(.GenreId == new.GenreId).update({ Name: \"x\" })!;\n})!;";
    assert!(codes(t).is_empty(), "{:?}", codes(t));
    assert_eq!(codes("let trigger t = M.Genre.after_insert().run(new => {\n    #allow(unindexed_filter, \"a test\");\n    M.Genre.where(.GenreId == new.GenreId).update({ Name: \"x\" })!;\n})!;"), vec!["E0703"]);
    assert!(codes("M.tx {\n    #allow(useless_default, \"a test\")\n    M.Genre.where(.GenreId == 1).update({ Name: \"x\" ?? \"y\" })!;\n}").is_empty());
}

#[test]
fn upsert_reads_the_incoming_row() {
    let r = rows(
        "M.Genre.insert({ GenreId: 1, Name: \"Rock2\" }).on_conflict(.GenreId).update((old, new) => { Name: ((old.Name ?? \"\") ++ \"+\" ++ (new.Name ?? \"\")).truncate(120) })!;\n\
         M.Genre.where(.GenreId == 1).select(.Name)!;",
    );
    assert_eq!(r, vec![vec![Value::Text("Rock+Rock2".into())]]);
    // one parameter: the existing row
    assert!(codes("M.Genre.insert({ GenreId: 1, Name: \"x\" }).on_conflict(.GenreId).update(old => { Name: ((old.Name ?? \"\") ++ \"!\").truncate(120) })!;").is_empty());
    // with two rows, a bare column is ambiguous
    assert_eq!(codes("M.Genre.insert({ GenreId: 1, Name: \"x\" }).on_conflict(.GenreId).update((old, new) => { Name: .Name })!;"), vec!["E0323"]);
}

#[test]
fn rename_a_table() {
    let r = rows("M.Genre.rename(\"Genres\")!;\nM.Track.where(.TrackId == 1).join(M.Genres).select(.Genres.Name)!;");
    assert_eq!(r, vec![vec![Value::Text("Rock".into())]]);
    assert_eq!(codes("M.Genre.rename(\"Genres\")!;\nM.Genre.where(.GenreId == 1).select(.Name)!;"), vec!["E0201"]);
    assert_eq!(codes("M.Genre.rename(\"album\")!;"), vec!["E0346"]);
    assert_eq!(codes("M.Genre.rename(\"sqlite_x\")!;"), vec!["E0347"]);
    // a `let` that read the old table is stale
    assert_eq!(codes("let g = M.Genre.where(.GenreId < 3).select(.Name);\nM.Genre.rename(\"Genres\")!;\ng.all_rows().select(.Name)!;"), vec!["E0350"]);
}

#[test]
fn name_an_index() {
    let db = fresh_db();
    let (c, src) = comp(&db, "M.Track.add_index(.Name, name: \"track_by_name\")!;");
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    assert!(c.outputs[0].sql.contains("CREATE INDEX \"track_by_name\" ON \"Track\""), "{}", c.outputs[0].sql);
    let _ = std::fs::remove_file(db);
    assert_eq!(codes("M.Track.add_index(.Name, name: \"IFK_TrackAlbumId\")!;"), vec!["E0346"]);
    assert_eq!(codes("M.Track.add_index(.Name, name: \"1x\")!;"), vec!["E0347"]);
    assert_eq!(codes("M.Track.add_index(.Name, unique: \"x\")!;"), vec!["E0308"]);
}

#[test]
fn seconds_between() {
    let r = rows("M.Invoice.where(.InvoiceId == 1).select(.InvoiceDate.diff_seconds(.InvoiceDate - hours(1)) as s, (.InvoiceDate - minutes(1)).diff_seconds(.InvoiceDate) as t)!;");
    assert_eq!(r, vec![vec![int(3600), int(-60)]]);
    assert_eq!(codes("M.Invoice.where(.InvoiceId == 1).select(date\"2024-01-01\".diff_seconds(date\"2024-01-02\") as s)!;"), vec!["E0316"]);
}

#[test]
fn trigger_branches_and_skip() {
    let t = "M.create table Log { id: i64 @pk @auto, msg: String }!;\n\
             let trigger g = M.Genre.before_insert().run(new => {\n\
                 if new.Name.is_null() {\n        skip()!;\n    } else if new.Name.len() > 10 {\n        M.Log.insert({ msg: \"long \" ++ new.Name })!;\n    } else {\n        M.Log.insert({ msg: \"short \" ++ new.Name })!;\n    }\n})!;\n\
             M.Genre.insert({ GenreId: 100, Name: \"Polka\" })!;\n\
             M.Genre.insert({ GenreId: 101, Name: \"Psychedelic Polka\" })!;\n\
             M.Genre.insert({ GenreId: 102, Name: null })!;\n";
    assert_eq!(rows(&format!("{t}M.Log.all_rows().select(.msg).order_by(.id)!;")), vec![vec![Value::Text("short Polka".into())], vec![Value::Text("long Psychedelic Polka".into())]]);
    assert_eq!(rows(&format!("{t}M.Genre.where(.GenreId > 99).select(.GenreId).order_by(.GenreId)!;")), vec![vec![int(100)], vec![int(101)]]);
    // an insert with ON CONFLICT in a branch keeps its own values, whatever text they hold
    let t2 = "M.create table Log { id: i64 @pk, msg: String }!;\n\
              let trigger g = M.Genre.after_insert().run(new => {\n    if new.Name.is_some() {\n        M.Log.insert({ id: 1, msg: \"x ON CONFLICT (\" }).on_conflict(.id).update({ msg: \"dup\" })!;\n    }\n})!;\n\
              M.Genre.insert({ GenreId: 100, Name: \"A\" })!;\nM.Genre.insert({ GenreId: 101, Name: \"B\" })!;\n";
    assert_eq!(rows(&format!("{t2}M.Log.all_rows().select(.msg)!;")), vec![vec![Value::Text("dup".into())]]);
    // `skip()` only before the write
    assert_eq!(codes("let trigger g = M.Genre.after_insert().run(new => { skip()!; })!;"), vec!["E0358"]);
    // an `if` reads only the trigger's rows
    assert_eq!(codes("let trigger g = M.Genre.before_insert().run(new => { if M.Genre.where(.GenreId == 1).exists() { skip()!; } })!;"), vec!["E0358"]);
    // the `when` condition narrows the body
    assert!(codes("M.create table Log { id: i64 @pk @auto, msg: String }!;\nlet trigger g = M.Genre.after_insert().when(new => new.Name.is_some()).run(new => { M.Log.insert({ msg: new.Name })!; })!;").is_empty());
}

#[test]
fn map_a_nullable_value() {
    let r = rows("M.Track.where(.TrackId < 3).select(.Composer.map(c => c.len() * 2) as n).order_by(.TrackId)!;");
    let plain = rows("M.Track.where(.TrackId < 3).select(.Composer).order_by(.TrackId)!;");
    for (a, b) in r.iter().zip(&plain) {
        match &b[0] {
            Value::Null => assert_eq!(a[0], Value::Null),
            Value::Text(s) => assert_eq!(a[0], int(2 * s.chars().count() as i64)),
            v => panic!("{v:?}"),
        }
    }
    // NULL stays NULL even where the body would not give NULL
    assert_eq!(rows("M.Track.where(.Composer.is_null()).order_by(.TrackId).limit(1).select(.Composer.map(c => if c.len() > 3 { 1 } else { 2 }) as n)!;"), vec![vec![Value::Null]]);
    assert_eq!(codes("M.Track.where(.TrackId < 3).select(.Name.map(c => c.len()) as n)!;"), vec!["useless_null_check"]);
    assert_eq!(codes("M.Track.where(.TrackId < 3).select(.Composer.map(c => 1) as n)!;"), vec!["unused_param"]);
}

#[test]
fn read_the_catalog() {
    let r = rows("M.sqlite_schema.where(.type == \"table\" && .name == \"Album\").select(.tbl_name)!;");
    assert_eq!(r, vec![vec![Value::Text("Album".into())]]);
    assert_eq!(codes("M.sqlite_schema.where(.name == \"x\").delete()!;"), vec!["E0336"]);
    // the columns of a table, also for each row of an enclosing query
    assert_eq!(rows("M.table_info(\"Genre\").all_rows().select(.name, .notnull, .pk).order_by(.cid)!;"), vec![vec![Value::Text("GenreId".into()), int(1), int(1)], vec![Value::Text("Name".into()), int(0), int(0)]]);
    let r = rows("M.sqlite_schema.where(.type == \"table\" && .name.starts_with(\"Med\")).select(s => (s.name, M.table_info(s.name).all_rows().select(count() as n) as columns))!;");
    assert_eq!(r, vec![vec![Value::Text("MediaType".into()), int(2)]]);
    assert_eq!(codes("M.table_info(3).all_rows().select(.name)!;"), vec!["E0301"]);
    assert_eq!(codes("M.table_info(\"Genre\").select(.name)!;"), vec!["E0304"]);
}

#[test]
fn table_info_stays_out_of_views_and_triggers() {
    assert_eq!(codes("let view v = M.table_info(\"Genre\").all_rows().select(.name)!;"), vec!["E0349"]);
    assert_eq!(codes("let trigger tr = M.MediaType.after_insert().when(new => M.table_info(\"Genre\").all_rows().exists()).run(new => { fail(\"x\")!; })!;"), vec!["E0349"]);
    assert_eq!(codes("M.table_info(\"Genre\").all_rows().drop()!;"), vec!["E0336"]);
    assert_eq!(codes("M.sqlite_schema.all_rows().drop()!;"), vec!["E0336"]);
}

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

#[test]
fn replace_and_find() {
    assert_eq!(
        rows("M.Customer.where(.CustomerId == 1).select(.Email.replace(\"@\", \" at \") as a, .Email.find(\"@\") as at, .Email.find(\"zzz\") as none, .Email.replace(\"\", \"x\") as same)!;"),
        vec![vec![text("luisg at embraer.com.br"), int(5), Value::Null, text("luisg@embraer.com.br")]]
    );
    // the text may grow, so the bound is gone unless the literals prove otherwise
    assert_eq!(codes("M.Genre.where(.GenreId == 1).update(g => { Name: (g.Name ?? \"\").replace(\"a\", \"bb\") })!;"), ["E0303"]);
    assert!(codes("M.Genre.where(.GenreId == 1).update(g => { Name: (g.Name ?? \"\").replace(\"oc\", \"a\") })!;").is_empty());
    assert_eq!(codes("M.Customer.where(.CustomerId == 1).select(.Email.find(\"@\") + 1 as a)!;"), ["E0302"]);
    assert_eq!(codes("M.Customer.where(.CustomerId == 1).select(.CustomerId.replace(\"a\", \"b\") as a)!;"), ["E0316"]);
}

#[test]
fn date_formats() {
    assert_eq!(
        rows("M.Invoice.where(.InvoiceId == 3).select(.InvoiceDate.format(\"%Y/%m 100%% %j\") as f, .InvoiceDate.weekday() as wd, .InvoiceDate.date().format(\"%d\") as d)!;"),
        vec![vec![text("2021/01 100% 003"), int(0), text("03")]]
    );
    assert_eq!(codes("M.Invoice.where(.InvoiceId == 3).select(.InvoiceDate.format(\"%Q\") as f)!;"), ["E0313"]);
    assert_eq!(codes("M.Invoice.where(.InvoiceId == 3).select(.InvoiceDate.format(\"50%\") as f)!;"), ["E0313"]);
    assert_eq!(codes("M.Invoice.where(.InvoiceId == 3).select(.InvoiceDate.format(.BillingCity ?? \"\") as f)!;"), ["E0313"]);
}

#[test]
fn window_frames() {
    let q = "M.Invoice.where(.CustomerId == 1).order_by(.InvoiceId).select(.InvoiceId, count().over(order_by: .InvoiceId, preceding: 1) as two, count().over(order_by: .InvoiceId, preceding: unbounded) as run, count().over(order_by: .InvoiceId, preceding: 1, following: unbounded) as rest)!;";
    let got = rows(q);
    assert_eq!(got.len(), 7);
    assert_eq!(got[0][1..], [int(1), int(1), int(7)]);
    assert_eq!(got[6][1..], [int(2), int(7), int(2)]);
    assert_eq!(codes("M.Invoice.where(.CustomerId == 1).select(row_number().over(order_by: .InvoiceId, preceding: 1) as a)!;"), ["E0353"]);
    assert_eq!(codes("M.Invoice.where(.CustomerId == 1).select(count().over(preceding: 1) as a)!;"), ["E0353"]);
    assert_eq!(codes("M.Invoice.where(.CustomerId == 1).select(count().over(order_by: .InvoiceId, preceding: -1) as a)!;"), ["E0353"]);
}

#[test]
fn frame_offsets_and_the_name_unbounded() {
    assert_eq!(codes("M.Invoice.where(.CustomerId == 1).select(count().over(order_by: .InvoiceId, preceding: 9223372036854775808) as a)!;"), ["E0353"]);
    assert!(codes("M.Invoice.where(.CustomerId == 1).select(count().over(order_by: .InvoiceId, preceding: 9223372036854775807) as a)!;").is_empty());
    assert!(codes("alias unbounded = 1;\nM.Invoice.where(.CustomerId == unbounded).select(count().over(order_by: .InvoiceId, preceding: unbounded) as a)!;").contains(&"E0353".to_string()));
}
