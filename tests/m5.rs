//! Milestone 5: schema changes (`create table`, `add_column`, `rename_column`, `drop_column`,
//! `add_index`, `drop`, `truncate`). Generated SQL runs on fresh copies of Chinook, and the
//! compiler's schema model is compared with what SQLite actually built.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use yqlc::diag::Severity;
use yqlc::{Compiled, FsLoader, Options, compile};

static COPY: AtomicUsize = AtomicUsize::new(0);

fn fresh_db() -> PathBuf {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m5_{}_{n}.sqlite", std::process::id()));
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"), &p).unwrap();
    p
}

fn comp_on(db: &Path, body: &str) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\"); #allow(unused_join, \"not what these tests are about\"); #allow(unused_let_column, \"not what these tests are about\"); #allow(useless_outer_join, \"not what these tests are about\");\n#allow(unenforced_types, \"Chinook's data is trusted in these tests\");\n{body}\n", db.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    (c, src)
}

fn codes(body: &str) -> Vec<String> {
    let db = fresh_db();
    let c: Vec<String> = comp_on(&db, body).0.diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect();
    let _ = std::fs::remove_file(db);
    c
}

/// The statements of a compiled file, without comments.
fn statements(c: &Compiled) -> Vec<String> {
    let sql = &c.outputs[0].sql;
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in sql.lines() {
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

/// Compiles `body` (no errors or warnings allowed), runs it on a fresh copy with foreign keys
/// on, and returns the database.
fn apply(body: &str) -> (Connection, PathBuf, Compiled) {
    let db = fresh_db();
    let (c, src) = comp_on(&db, body);
    let bad: Vec<_> = c.diags.iter().filter(|d| d.severity != Severity::Info).collect();
    assert!(bad.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    for s in statements(&c) {
        conn.execute_batch(&s).unwrap_or_else(|e| panic!("SQLite failed: {e}\n{s}"));
    }
    (conn, db, c)
}

fn one(conn: &Connection, sql: &str) -> Value {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The compiler's model after `ddl` must equal what SQLite built: statements in `after`
/// compile to the same SQL in the same file as on the changed database.
fn model_matches(ddl: &str, after: &str) {
    let db = fresh_db();
    let (together, src) = comp_on(&db, &format!("{ddl}\n{after}"));
    assert!(together.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&together, "t.yql", &src, false, false));
    let (only_ddl, _) = comp_on(&db, ddl);
    let n_ddl = statements(&only_ddl).len();
    let conn = Connection::open(&db).unwrap();
    for s in statements(&only_ddl) {
        conn.execute_batch(&s).unwrap_or_else(|e| panic!("SQLite failed: {e}\n{s}"));
    }
    drop(conn);
    let (separate, src2) = comp_on(&db, after);
    assert!(separate.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&separate, "t.yql", &src2, false, false));
    assert_eq!(statements(&together)[n_ddl..], statements(&separate)[..], "the model differs from the database");
    let _ = std::fs::remove_file(db);
}

const TAG: &str = "M.create table Tag {
    id: i64 @pk @auto,
    name: String<40> @unique,
    owner: i64? @ref(M.Customer.CustomerId) @on_delete(set_null),
    active: bool = true,
    score: Decimal = 0.5d,
    added: DateTime = now(),
    born: Date = today(),
    parent: i64? @ref(M.Tag.id) @on_delete(cascade),
    note: String?,
    @index(owner, active),
}!;";

#[test]
fn create_table_matches_the_database() {
    model_matches(
        TAG,
        "M.Tag.insert({ name: \"rock\" })!;
         M.Tag.where(.name == \"rock\").select(.id, .name, .owner, .active, .score, .added, .born, .parent, .note)!;
         M.Tag.all_rows().join(M.Customer).select(.Tag.name, .Customer.Email)!;
         M.Tag.insert({ id: 7, name: \"x\", owner: 1 }).on_conflict(.name).ignore()!;",
    );
}

#[test]
fn created_tables_enforce_their_types() {
    let (conn, db, _) = apply(TAG);
    conn.execute("INSERT INTO Tag (name) VALUES ('rock')", []).unwrap();
    // defaults and the rowid alias
    assert_eq!(one(&conn, "SELECT id FROM Tag"), Value::Integer(1));
    assert_eq!(one(&conn, "SELECT active FROM Tag"), Value::Integer(1));
    let added = one(&conn, "SELECT added FROM Tag");
    assert!(matches!(&added, Value::Text(t) if t.len() == 19 && &t[10..11] == " "), "{added:?}");
    // CHECK constraints do what SQLite's types do not
    assert!(conn.execute(&format!("INSERT INTO Tag (name) VALUES ('{}')", "x".repeat(41)), []).is_err());
    assert!(conn.execute("INSERT INTO Tag (name, active) VALUES ('b', 2)", []).is_err());
    assert!(conn.execute("INSERT INTO Tag (name) VALUES ('rock')", []).is_err(), "unique");
    // foreign keys and their actions
    assert!(conn.execute("INSERT INTO Tag (name, owner) VALUES ('c', 99999)", []).is_err());
    conn.execute("INSERT INTO Tag (name, parent) VALUES ('child', 1)", []).unwrap();
    conn.execute("DELETE FROM Tag WHERE id = 1", []).unwrap();
    assert_eq!(one(&conn, "SELECT COUNT(*) FROM Tag"), Value::Integer(0), "on_delete(cascade)");
    let _ = std::fs::remove_file(db);
}

#[test]
fn composite_keys_and_unique_constraints() {
    model_matches(
        "M.create table Membership {
            playlist: i64 @ref(M.Playlist.PlaylistId) @on_delete(cascade),
            customer: i64 @ref(M.Customer.CustomerId),
            role: String<10> = \"viewer\",
            @pk(playlist, customer),
            @unique(customer, role),
        }!;",
        "M.Membership.insert({ playlist: 1, customer: 1 }).on_conflict(.playlist, .customer).update({ role: \"owner\" })!;
         M.Membership.insert({ playlist: 1, customer: 2, role: \"a\" }).on_conflict(.customer, .role).ignore()!;",
    );
    // an i64 key without @auto is not filled in: the insert must give it
    assert_eq!(codes("M.create table K { id: i64 @pk, n: String }!;\nM.K.insert({ n: \"x\" })!;"), ["E0333"]);
    assert!(codes("M.create table K { id: i64 @pk @auto, n: String }!;\nM.K.insert({ n: \"x\" })!;").is_empty());
}

#[test]
fn alter_table_matches_the_database() {
    model_matches(
        "M.Track.add_column(rating: i64? = null)!;
         M.Track.add_column(featured: bool = false)!;
         M.Album.add_column(label: String<30> = \"none\")!;
         M.Track.rename_column(.Composer, \"Writer\")!;
         M.Genre.rename_column(.GenreId, \"Id\")!;
         M.Track.add_index(.rating, .featured)!;
         M.tx { M.Track.drop_column(.Bytes)!; }",
        "M.Track.where(.featured && (.rating ?? 0) > 3).select(.Name, .Writer, .rating)!;
         M.Album.where(.label == \"none\").select(.Title)!;
         M.Track.all_rows().join(M.Genre).select(.Track.Name, .Genre.Id)!;
         M.Track.where(.TrackId == 1).update({ rating: 5, featured: true })!;",
    );
}

#[test]
fn alter_table_runs() {
    let (conn, db, _) = apply(
        "M.Track.add_column(rating: i64? = null)!;
         M.Track.add_column(featured: bool = false)!;
         M.Genre.rename_column(.GenreId, \"Id\")!;
         M.tx { M.Track.drop_column(.Bytes)!; }
         M.Track.where(.TrackId == 1).update({ rating: 5 })!;",
    );
    assert_eq!(one(&conn, "SELECT rating FROM Track WHERE TrackId = 1"), Value::Integer(5));
    assert_eq!(one(&conn, "SELECT COUNT(*) FROM Track WHERE featured = 0"), Value::Integer(3503));
    // the foreign key of Track followed the rename
    assert_eq!(one(&conn, "SELECT \"to\" FROM pragma_foreign_key_list('Track') WHERE \"table\" = 'Genre'"), Value::Text("Id".into()));
    assert!(conn.prepare("SELECT Bytes FROM Track").is_err());
    let _ = std::fs::remove_file(db);
}

#[test]
fn drop_and_truncate() {
    let (conn, db, c) = apply(
        "M.create table Scratch { id: i64 @pk @auto, n: String }!;
         M.Scratch.insert({ n: \"a\" })!;
         M.tx {
             M.Scratch.all_rows().truncate()!;
             M.InvoiceLine.all_rows().truncate()!;
             M.Scratch.all_rows().drop()!;
         }",
    );
    assert!(conn.prepare("SELECT 1 FROM Scratch").is_err());
    assert_eq!(one(&conn, "SELECT COUNT(*) FROM InvoiceLine"), Value::Integer(0));
    // the truncate of an existing table is counted; a table made by the script is not
    let infos: Vec<&str> = c.diags.iter().filter(|d| d.severity == Severity::Info).map(|d| d.message.as_str()).collect();
    assert_eq!(infos, ["this truncate deletes all 2240 rows of `InvoiceLine`"], "{infos:?}");
    let _ = std::fs::remove_file(db);
}

#[test]
fn earlier_statements_do_not_see_later_changes() {
    assert_eq!(codes("M.Tag.all_rows().all_cols()!;\nM.create table Tag { id: i64 @pk @auto }!;"), ["E0201"]);
    assert_eq!(codes("M.Track.where(.rating == 1).select(.Name)!;\nM.Track.add_column(rating: i64? = null)!;"), ["E0202"]);
    assert_eq!(codes("M.tx { M.Track.drop_column(.Bytes)!; }\nM.Track.where(.Bytes ?? 0 > 1).select(.Name)!;"), ["E0202"]);
    assert_eq!(codes("M.Track.rename_column(.Composer, \"Writer\")!;\nM.Track.where(.Composer.is_some()).select(.Name)!;"), ["E0202"]);
    // a dropped table is gone, and its name is free again
    assert!(codes("M.create table T { id: i64 @pk @auto }!;\nM.tx { M.T.all_rows().drop()!; }\nM.create table T { x: String }!;").is_empty());
}

#[test]
fn schema_change_errors() {
    let cases: &[(&str, &str)] = &[
        ("M.create table genre { id: i64 @pk @auto }!;", "E0346"),
        ("M.create table T { id: i64 @pk, ID: String }!;", "E0346"),
        ("M.create table T { id: i32 @pk }!;", "E0347"),
        ("M.create table T { n: String<5> = \"toolong\" }!;", "E0303"),
        ("M.create table T { n: i64 = \"x\" }!;", "E0301"),
        ("M.create table T { n: i64 = null }!;", "E0302"),
        ("M.create table T { n: DateTime = today() }!;", "E0301"),
        ("M.create table T { id: i64? @pk }!;", "E0347"),
        ("M.create table T { a: i64 @pk, b: i64 @pk }!;", "E0347"),
        ("M.create table T { a: String @auto }!;", "E0347"),
        ("M.create table T { a: i64 @pk @unique }!;", "E0347"),
        ("M.create table T { a: i64 @primary }!;", "E0347"),
        ("M.create table T { a: i64 @index }!;", "E0347"),
        ("M.create table T { a: i64, @index(b) }!;", "E0202"),
        ("M.create table T { a: i64, @index(a), @index(a) }!;", "E0346"),
        ("M.create table T { a: i64 @pk, @index(a) }!;", "E0346"),
        ("M.create table T { a: i64 @ref(M.Track.Name) }!;", "E0347"),
        ("M.create table T { a: String @ref(M.Track.TrackId) }!;", "E0301"),
        ("M.create table T { a: i64 @ref(M.Nope.Id) }!;", "E0201"),
        ("M.create table T { a: i64 @ref(M.Track.TrackId) @on_delete(set_null) }!;", "E0347"),
        ("M.create table T { a: i64 @on_delete(cascade) }!;", "E0347"),
        ("M.create table T { a: i64 @ref(M.Track.TrackId) @on_delete(cascad) }!;", "E0347"),
        ("M.create table sqlite_x { a: i64 }!;", "E0347"),
        ("M.create table T { }!;", "E0347"),
        ("M.Track.add_column(x: i64)!;", "E0347"),
        ("M.Track.add_column(x: i64? @unique)!;", "E0347"),
        ("M.Track.add_column(x: DateTime? = now())!;", "E0347"),
        ("M.Track.add_column(name: String?)!;", "E0346"),
        ("M.Track.add_column(g: i64 = 1 @ref(M.Genre.GenreId))!;", "E0101"),
        ("M.Track.add_column(g: i64 @ref(M.Genre.GenreId) = 1)!;", "E0347"),
        ("M.Track.rename_column(.Name, \"milliseconds\")!;", "E0346"),
        ("M.Track.rename_column(.Name, \"Name\")!;", "E0347"),
        ("M.Track.rename_column(.Name, \"has space\")!;", "E0347"),
        ("M.Track.rename_column(.Nme, \"X\")!;", "E0202"),
        ("M.tx { M.Track.drop_column(.TrackId)!; }", "E0348"),
        ("M.tx { M.Track.drop_column(.AlbumId)!; }", "E0348"),
        ("M.tx { M.Genre.drop_column(.GenreId)!; }", "E0348"),
        ("M.Track.add_index(.TrackId)!;", "E0346"),
        ("M.Track.add_index(.Name, .Name)!;", "E0346"),
        ("M.Track.add_index()!;", "E0308"),
        ("M.tx { M.Album.all_rows().drop()!; }", "E0348"),
        ("M.tx { M.Genre.all_rows().truncate()!; }", "E0348"),
        ("M.tx { M.Track.drop()!; }", "E0348"),
        ("M.tx { M.PlaylistTrack.drop()!; }", "E0304"),
        ("M.tx { M.PlaylistTrack.where(.TrackId > 1).truncate()!; }", "E0332"),
        ("M.Track.all_rows().add_index(.Name)!;", "E0306"),
        ("M.Track.where(.TrackId > 1).add_index(.Name)!;", "E0332"),
        ("M.Track.all_rows().select(.Name).add_index(.Name)!;", "E0332"),
        ("M.Track.add_index(.Name).where(.TrackId > 1)!;", "E0332"),
        ("fn f() = M.PlaylistTrack.all_rows().truncate()!;", "E0349"),
        ("M.PlaylistTrack.all_rows().truncate()!;", "drop_in_script"),
        ("M.Track.drop_column(.Bytes)!;", "drop_in_script"),
        ("let x = M.Track.add_index(.Name);\nM.Track.all_rows().select(.Name)!;", "E0312"),
        ("M.Track.where(.TrackId.in(M.Genre.add_index(.Name))).select(.Name)!;", "E0312"),
    ];
    let mut failures = Vec::new();
    for (body, want) in cases {
        let got = codes(body);
        if !got.contains(&want.to_string()) {
            failures.push(format!("{body}\n  expected {want}, got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn truncating_the_referring_tables_first_allows_a_truncate() {
    assert!(codes("M.tx {\n M.InvoiceLine.all_rows().truncate()!;\n M.PlaylistTrack.all_rows().truncate()!;\n M.Track.all_rows().truncate()!;\n}").is_empty());
}

/// A database with a view and a trigger, for the checks only SQLite can make.
fn db_with_view_and_trigger() -> PathBuf {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m5_vt_{}_{n}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p)
        .unwrap()
        .execute_batch(
            "CREATE TABLE A (id INTEGER PRIMARY KEY, x TEXT NOT NULL, y TEXT);
             CREATE TABLE B (id INTEGER PRIMARY KEY, z TEXT);
             CREATE VIEW AV AS SELECT id, y FROM A;
             CREATE TRIGGER t AFTER INSERT ON B BEGIN UPDATE B SET z = 'q' WHERE id = new.id; END;",
        )
        .unwrap();
    p
}

#[test]
fn sqlite_validates_every_schema_change() {
    let db = db_with_view_and_trigger();
    let codes_on = |body: &str| -> Vec<String> { comp_on(&db, body).0.diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect() };
    // SQLite refuses to drop a column a view uses
    assert_eq!(codes_on("M.tx { M.A.drop_column(.y)!; }"), ["E0504"]);
    // ... but drops a table a view uses, or a column a trigger uses; yqlc catches both
    assert_eq!(codes_on("M.tx { M.A.all_rows().drop()!; }"), ["E0504"]);
    assert_eq!(codes_on("M.tx { M.B.drop_column(.z)!; }"), ["E0504"]);
    let (c, _) = comp_on(&db, "M.tx { M.B.drop_column(.z)!; }");
    assert!(c.diags[0].message.contains("the trigger `t` on `B`"), "{}", c.diags[0].message);
    // unrelated changes pass, and nothing touched the database file
    assert!(codes_on("M.tx { M.A.drop_column(.x)!; }").is_empty());
    let conn = Connection::open(&db).unwrap();
    assert_eq!(one(&conn, "SELECT COUNT(*) FROM pragma_table_info('A')"), Value::Integer(3));
    let _ = std::fs::remove_file(db);
}

// ----- findings of the milestone-5 reviews ---------------------------------------------------

/// A database made from SQL, for checks that need views, triggers, odd keys and so on.
fn custom_db(sql: &str) -> PathBuf {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m5_custom_{}_{n}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(sql).unwrap();
    p
}

fn codes_on(db: &Path, body: &str) -> Vec<String> {
    comp_on(db, body).0.diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect()
}

#[test]
fn a_let_checked_before_a_change_cannot_be_used_after_it() {
    assert_eq!(codes("let g = M.Genre.all_rows().select(.Name);\nM.tx { M.Genre.rename_column(.Name, \"Title\")!; }\ng.all_rows().all_cols()!;"), ["E0350"]);
    // through another `let`, and after drop + recreate with another type
    assert_eq!(codes("let a = M.Genre.all_rows().select(.Name);\nlet b = a.all_rows().select(.Name);\nM.tx { M.Genre.drop_column(.Name)!; }\nb.all_rows().all_cols()!;"), ["E0350"]);
    assert_eq!(
        codes("let c = M.PlaylistTrack.all_rows().select(.TrackId);\nM.tx { M.PlaylistTrack.all_rows().drop()!; }\nM.create table PlaylistTrack { TrackId: String }!;\nc.all_rows().select(.TrackId as n)!;"),
        ["E0350"]
    );
    // defined after the change, or untouched by it: fine
    assert!(codes("M.tx { M.Genre.rename_column(.Name, \"Title\")!; }\nlet g = M.Genre.all_rows().select(.Title);\ng.all_rows().all_cols()!;").is_empty());
    assert!(codes("let g = M.Genre.all_rows().select(.Name);\nM.Genre.add_index(.Name)!;\ng.all_rows().all_cols()!;").is_empty());
}

#[test]
fn exported_fns_see_the_schema_the_script_leaves() {
    // the fn runs after the script: it must use the new name, and may use a table created later
    assert_eq!(codes("--- d\nfn f() = M.Track.where(.Composer.is_some()).select(.Name)!;\nM.Track.rename_column(.Composer, \"W\")!;"), ["E0202"]);
    assert!(codes("--- d\nfn f() = M.Track.where(.W.is_some()).select(.Name)!;\nM.Track.rename_column(.Composer, \"W\")!;").is_empty());
    assert!(codes("--- d\nfn f(n: String) = M.Tag.insert({ name: n })!;\nM.create table Tag { id: i64 @pk @auto, name: String }!;").is_empty());
    // a name removed by the script says where
    let db = fresh_db();
    let (c, _) = comp_on(&db, "--- d\nfn f() = M.Track.where(.Composer.is_some()).select(.Name)!;\nM.Track.rename_column(.Composer, \"W\")!;");
    let d = c.diags.iter().find(|d| d.code_str() == "E0202").unwrap();
    assert!(d.labels.iter().any(|l| l.msg.contains("renamed to `W` here")), "{:?}", d.labels);
    // output keeps source order
    let (c, _) = comp_on(&db, "--- d\nfn f() = M.Genre.where(.GenreId == 1).select(.Name)!;\nM.Genre.add_index(.Name)!;");
    let sql = &c.outputs[0].sql;
    assert!(sql.find("-- name: f").unwrap() < sql.find("CREATE INDEX").unwrap(), "{sql}");
    let _ = std::fs::remove_file(db);
}

#[test]
fn views_over_changed_tables_cannot_be_used() {
    let db = custom_db(
        "CREATE TABLE Item (id INTEGER PRIMARY KEY, name TEXT NOT NULL, extra TEXT);
         CREATE VIEW ItemNames AS SELECT id, name FROM Item;
         CREATE TABLE Z (v INTEGER NOT NULL);
         CREATE VIEW Other AS SELECT v FROM Z;",
    );
    assert_eq!(codes_on(&db, "M.Item.rename_column(.name, \"nm\")!;\nM.ItemNames.all_rows().select(.name)!;"), ["E0350"]);
    assert!(codes_on(&db, "M.Item.rename_column(.name, \"nm\")!;\nM.Other.all_rows().all_cols()!;").is_empty());
    assert!(codes_on(&db, "M.ItemNames.all_rows().select(.name)!;\nM.tx { M.Item.drop_column(.extra)!; }").is_empty());
    let _ = std::fs::remove_file(db);
}

#[test]
fn table_names_collide_with_lets_ignoring_case() {
    assert!(codes("let n = M.Genre.where(.GenreId < 4).select(.GenreId as a);\nM.create table N { a: i64 }!;").contains(&"E0346".to_string()));
}

#[test]
fn rows_inserted_after_a_truncate_block_the_parent_truncate() {
    assert_eq!(
        codes("M.tx {\n M.PlaylistTrack.all_rows().truncate()!;\n M.PlaylistTrack.insert({ PlaylistId: 1, TrackId: 1 })!;\n M.Playlist.all_rows().truncate()!;\n}"),
        ["E0348"]
    );
}

#[test]
fn references_written_in_another_case_are_found() {
    let db = custom_db("CREATE TABLE Parent (id INTEGER PRIMARY KEY); CREATE TABLE Kid (id INTEGER PRIMARY KEY, p INTEGER REFERENCES parent);");
    assert_eq!(codes_on(&db, "M.tx { M.Parent.all_rows().drop()!; }"), ["E0348"]);
    // `REFERENCES parent` (no column) means the primary key: FK joins work
    assert!(codes_on(&db, "M.Kid.all_rows().join(M.Parent).select(.Kid.id)!;").is_empty());
    let _ = std::fs::remove_file(db);
}

#[test]
fn truncating_past_cascading_references_is_allowed() {
    let db = custom_db("CREATE TABLE P (id INTEGER PRIMARY KEY); CREATE TABLE C (id INTEGER PRIMARY KEY, p INTEGER REFERENCES P (id) ON DELETE CASCADE);");
    assert!(codes_on(&db, "M.tx { M.P.all_rows().truncate()!; }").is_empty());
    assert_eq!(codes_on(&db, "M.tx { M.P.all_rows().drop()!; }"), ["E0348"]);
    let _ = std::fs::remove_file(db);
}

#[test]
fn trigger_checks_are_per_trigger_and_judge_the_final_schema() {
    let db = custom_db(
        "CREATE TABLE Log (id INTEGER PRIMARY KEY, msg TEXT);
         CREATE TABLE Item (id INTEGER PRIMARY KEY, name TEXT);
         CREATE VIEW IV AS SELECT id, name FROM Item;
         CREATE TRIGGER iv_upd INSTEAD OF UPDATE ON IV BEGIN INSERT INTO Log (msg) VALUES (new.name); END;
         CREATE TRIGGER item_ins AFTER INSERT ON Item BEGIN INSERT INTO Log (msg) VALUES (new.name); END;",
    );
    // a view with only an UPDATE trigger: the INSERT that cannot work does not hide breakage
    let (c, _) = comp_on(&db, "M.tx { M.Log.all_rows().drop()!; }");
    let msgs: Vec<&str> = c.diags.iter().filter(|d| d.code_str() == "E0504").map(|d| d.message.as_str()).collect();
    assert!(msgs.iter().any(|m| m.contains("iv_upd") || m.contains("item_ins")), "{msgs:?}");
    // dropping and recreating what the triggers use repairs them: no error
    assert!(codes_on(&db, "M.tx { M.Log.all_rows().drop()!; }\nM.create table Log { id: i64 @pk @auto, msg: String? }!;").is_empty());
    let _ = std::fs::remove_file(db);
}

#[test]
fn unusual_databases_still_validate() {
    // FTS5 shadow tables are not copied; validation keeps working
    let db = custom_db(
        "CREATE TABLE Item (id INTEGER PRIMARY KEY, extra TEXT);
         CREATE VIEW ItemExtra AS SELECT extra FROM Item;
         CREATE VIRTUAL TABLE F USING fts5(body);",
    );
    assert_eq!(codes_on(&db, "M.tx { M.Item.drop_column(.extra)!; }"), ["E0504"]);
    let _ = std::fs::remove_file(db);
    // a view that is already broken does not stop the compile
    let db = custom_db("CREATE TABLE A (id INTEGER PRIMARY KEY); CREATE TABLE Gone (x); CREATE VIEW V AS SELECT x FROM Gone; DROP TABLE Gone;");
    assert!(codes_on(&db, "M.A.all_rows().all_cols()!;").is_empty());
    let _ = std::fs::remove_file(db);
    // a STRICT table's added column gets a STRICT type, and its YQL type in a comment
    let db = custom_db("CREATE TABLE R (x INTEGER) STRICT;");
    assert!(codes_on(&db, "M.R.add_column(b: bool = false)!;").is_empty());
    assert!(codes_on(&db, "M.R.add_column(n: i64 = 0)!;").is_empty());
    let _ = std::fs::remove_file(db);
    // a NOCASE unique index is not a key a foreign key can use
    let db = custom_db("CREATE TABLE P (id INTEGER PRIMARY KEY, c TEXT NOT NULL); CREATE UNIQUE INDEX uc ON P (c COLLATE NOCASE);");
    assert_eq!(codes_on(&db, "M.create table C { r: String @ref(M.P.c) }!;"), ["E0347"]);
    let _ = std::fs::remove_file(db);
}

#[test]
fn changed_tables_are_not_counted_and_say_so() {
    // a swap of two columns: counting against the live database would be wrong
    let body = "#deny rows > 5;\nM.tx {\n M.Track.rename_column(.Milliseconds, \"tmp\")!;\n M.Track.rename_column(.Bytes, \"Milliseconds\")!;\n M.Track.rename_column(.tmp, \"Bytes\")!;\n}\nM.Genre.where(.GenreId.in(M.Track.where((.Milliseconds ?? 0) < 200000).select(.GenreId))).delete()!;";
    assert_eq!(codes(body), ["impact"]);
    // without a threshold it is only an info
    let db = fresh_db();
    let (c, _) = comp_on(&db, "M.Genre.add_column(x: i64? = null)!;\nM.Genre.where(.GenreId > 20).delete()!;");
    assert!(c.diags.iter().any(|d| d.severity == Severity::Info && d.message.contains("cannot be counted")));
    // an index changes nothing that counting depends on
    let (c, _) = comp_on(&db, "#deny rows > 5;\nM.PlaylistTrack.add_index(.TrackId, .PlaylistId)!;\nM.tx { M.PlaylistTrack.all_rows().truncate()!; }");
    assert!(c.diags.iter().any(|d| d.severity == Severity::Error && d.message.contains("8715")), "{:?}", c.diags.iter().map(|d| &d.message).collect::<Vec<_>>());
    let _ = std::fs::remove_file(db);
}

#[test]
fn index_names_never_collide() {
    let db = fresh_db();
    let (c, src) = comp_on(&db, "M.create table X { a: i64, b: i64, a_b: i64, @index(a, b), @index(a_b) }!;\nM.Genre.add_index(.Name)!;\nM.Genre.rename_column(.Name, \"Title\")!;\nM.Genre.add_column(Name: String? = null)!;\nM.Genre.add_index(.Name)!;");
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let sql = &c.outputs[0].sql;
    assert!(sql.contains("\"X_a_b_idx_2\"") && sql.contains("\"Genre_Name_idx_2\""), "{sql}");
    let _ = std::fs::remove_file(db);
}

#[test]
fn defaults_fold_constant_expressions() {
    let (_, db, c) = apply("M.create table D { s: String = \"ab\" ++ \"cd\", b: bool = !false && true, n: i64 = -(-3) }!;");
    assert!(c.outputs[0].sql.contains("DEFAULT 'abcd'") && c.outputs[0].sql.contains("DEFAULT 1") && c.outputs[0].sql.contains("DEFAULT 3"), "{}", c.outputs[0].sql);
    let _ = std::fs::remove_file(db);
}

#[test]
fn schema_change_diagnostics() {
    // one error, not a follow-on "unknown column" or "unknown table"
    assert_eq!(codes("M.create table T { id: i64 @pk, x: i32, @index(x) }!;"), ["E0347"]);
    assert_eq!(codes("M.create table T { id: i64 @pk, n: String<0> }!;\nM.T.all_rows().all_cols()!;"), ["E0347"]);
    // a schema change named by `let`, and `create table` used as a value: no `unused_db`
    assert_eq!(codes("let x = M.Track.add_column(r: i64? = null);"), ["E0312"]);
    assert_eq!(codes("M.create table T { a: i64 }.where(.a > 1)!;"), ["E0349"]);
    // no `.where(...)` suggestion for drop / truncate
    let db = fresh_db();
    let (c, _) = comp_on(&db, "M.tx { M.PlaylistTrack.truncate()!; }");
    let d = c.diags.iter().find(|d| d.code_str() == "E0304").unwrap();
    assert!(d.helps.iter().all(|h| !h.msg.contains("filter")), "{:?}", d.helps);
    let _ = std::fs::remove_file(db);
    // unicode names work like the tokenizer reads them; parser messages name what is missing
    assert!(codes("M.Track.rename_column(.Composer, \"Größe\")!;\nM.Track.where(.Größe.is_some()).select(.Name)!;").is_empty());
    let db = fresh_db();
    let (c, _) = comp_on(&db, "M.create table X { a: i64 @ }!;");
    assert!(c.diags[0].message.contains("attribute name"), "{}", c.diags[0].message);
    let (c, _) = comp_on(&db, "M.tx { M.Track.all_rows().truncate(5)!; }");
    assert!(c.diags[0].helps.iter().any(|h| h.msg.contains(".Name.truncate(20)")));
    let _ = std::fs::remove_file(db);
    // a view is not a table
    let vdb = custom_db("CREATE TABLE A (id INTEGER PRIMARY KEY); CREATE VIEW AV AS SELECT id FROM A;");
    let (c, _) = comp_on(&vdb, "M.AV.add_index(.id)!;");
    assert_eq!(c.diags[0].message, "`.add_index()` changes a table, and `AV` is a view");
    let _ = std::fs::remove_file(vdb);
}
