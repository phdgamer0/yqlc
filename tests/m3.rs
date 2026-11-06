//! Milestone 3: insert, update, delete, upserts, returning, transactions, row-impact counts and
//! thresholds. Generated SQL is executed on fresh copies of Chinook and the effects are checked.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use yqlc::{Compiled, FsLoader, Options, compile};

static COPY: AtomicUsize = AtomicUsize::new(0);

/// A private copy of Chinook for one test.
fn fresh_db() -> PathBuf {
    let n = COPY.fetch_add(1, Ordering::SeqCst);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m3_{}_{n}.sqlite", std::process::id()));
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"), &p).unwrap();
    p
}

fn comp_on(db: &std::path::Path, body: &str) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\");\n#allow(unenforced_types, \"Chinook's data is trusted in these tests\");\n{body}\n", db.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    (c, src)
}

fn codes(body: &str) -> Vec<String> {
    let db = fresh_db();
    let c: Vec<String> = comp_on(&db, body).0.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect();
    let _ = std::fs::remove_file(db);
    c
}

/// Compiles `body` (which must have no errors or warnings), runs every statement on a fresh copy,
/// and returns the database for inspection plus the rows returned by the last statement.
fn apply(body: &str) -> (Connection, Vec<Vec<Value>>) {
    let db = fresh_db();
    let (c, src) = comp_on(&db, body);
    let bad: Vec<_> = c.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).collect();
    assert!(bad.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let conn = Connection::open(&db).unwrap();
    let mut last = Vec::new();
    for line in c.outputs[0].sql.lines().filter(|l| !l.starts_with("--") && !l.is_empty()) {
        let mut st = conn.prepare(line).unwrap_or_else(|e| panic!("bad SQL: {e}\n{line}"));
        let n = st.column_count();
        last = st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap();
    }
    (conn, last)
}

fn one(conn: &Connection, sql: &str) -> Value {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn int(n: i64) -> Value {
    Value::Integer(n)
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

// ----- inserts -------------------------------------------------------------------------------

#[test]
fn insert_records() {
    let (conn, _) = apply("M.Genre.insert({ GenreId: 30, Name: \"Synth\" })!;\nM.Genre.insert([{ GenreId: 31, Name: \"A\" }, { Name: \"B\", GenreId: 32 }])!;");
    assert_eq!(one(&conn, "SELECT group_concat(Name, ',') FROM (SELECT Name FROM Genre WHERE GenreId >= 30 ORDER BY GenreId)"), text("Synth,A,B"));
}

#[test]
fn insert_returning_and_rowid() {
    // GenreId is INTEGER PRIMARY KEY, so it can be left out and comes back from RETURNING
    let (conn, rows) = apply("M.Genre.insert({ Name: \"New\" }).returning(.GenreId, (.Name ?? \"\") ++ \"!\" as shout)!;");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][1], text("New!"));
    assert_eq!(one(&conn, &format!("SELECT Name FROM Genre WHERE GenreId = {}", match rows[0][0] { Value::Integer(i) => i, _ => panic!() })), text("New"));
}

#[test]
fn insert_from_a_query() {
    let (conn, _) = apply("M.Genre.insert(M.MediaType.where(.MediaTypeId < 3).select(.MediaTypeId + 100 as GenreId, .Name))!;");
    assert_eq!(one(&conn, "SELECT count(*) FROM Genre WHERE GenreId > 100"), int(2));
}

#[test]
fn upserts() {
    let (conn, _) = apply(
        "M.Genre.insert({ GenreId: 1, Name: \"Rock\" }).on_conflict(.GenreId).update({ Name: \"Rock!\" })!;\nM.Genre.insert({ GenreId: 2, Name: \"ignored\" }).on_conflict(.GenreId).ignore()!;\nM.Genre.insert({ GenreId: 99, Name: \"fresh\" }).on_conflict(.GenreId).ignore()!;",
    );
    assert_eq!(one(&conn, "SELECT Name FROM Genre WHERE GenreId = 1"), text("Rock!"));
    assert_eq!(one(&conn, "SELECT Name FROM Genre WHERE GenreId = 2"), text("Jazz"));
    assert_eq!(one(&conn, "SELECT Name FROM Genre WHERE GenreId = 99"), text("fresh"));
    // an upsert from a query without a filter still parses (SQLite needs `WHERE`)
    let (conn, _) = apply("M.Genre.insert(M.MediaType.all_rows().select(.MediaTypeId as GenreId, .Name)).on_conflict(.GenreId).update({ Name: \"merged\" })!;");
    assert_eq!(one(&conn, "SELECT Name FROM Genre WHERE GenreId = 1"), text("merged"));
}

#[test]
fn upsert_update_can_use_the_existing_row() {
    let (conn, _) = apply("M.Genre.insert({ GenreId: 1, Name: \"x\" }).on_conflict(.GenreId).update({ Name: ((.Name ?? \"\") ++ \" (old)\").truncate(120) })!;");
    assert_eq!(one(&conn, "SELECT Name FROM Genre WHERE GenreId = 1"), text("Rock (old)"));
}

#[test]
fn insert_rules() {
    // Album needs a Title and an ArtistId
    assert_eq!(codes("M.Album.insert({ AlbumId: 9999 })!;"), ["E0333"]);
    assert_eq!(codes("M.Genre.insert({ GenreId: 30, Nmae: \"x\" })!;"), ["E0202"]);
    assert_eq!(codes("M.Genre.insert({ GenreId: 30, GenreId: 31 })!;"), ["E0205"]);
    assert_eq!(codes("M.Genre.insert({ GenreId: \"30\" })!;"), ["E0301"]);
    assert_eq!(codes("M.Genre.insert([{ GenreId: 30 }, { Name: \"x\" }])!;"), ["E0334"]);
    assert_eq!(codes("M.Genre.insert([])!;"), ["E0318"]);
    assert_eq!(codes("M.Genre.where(.GenreId == 1).insert({ GenreId: 30 })!;"), ["E0332"]);
    // Genre.Name is NVARCHAR(120)
    assert_eq!(codes(&format!("M.Genre.insert({{ Name: \"{}\" }})!;", "x".repeat(121))), ["E0303"]);
    assert!(codes(&format!("M.Genre.insert({{ Name: \"{}\" }})!;", "x".repeat(120))).is_empty());
    // NULL only where the column allows it
    assert!(codes("M.Genre.insert({ GenreId: 30, Name: null })!;").is_empty());
    assert_eq!(codes("M.Album.insert({ Title: null, ArtistId: 1 })!;"), ["E0302"]);
    // conflicts only on unique keys
    assert_eq!(codes("M.Genre.insert({ GenreId: 1, Name: \"x\" }).on_conflict(.Name).ignore()!;"), ["E0335"]);
    assert_eq!(codes("M.Genre.insert({ GenreId: 1 }).on_conflict(.GenreId)!;"), ["E0332"]);
    assert_eq!(codes("M.Genre.insert({ GenreId: 1 }).where(.GenreId == 1)!;"), ["E0332"]);
    // inserted query columns are matched by name and type
    assert_eq!(codes("M.Genre.insert(M.MediaType.where(.MediaTypeId < 3).select(.MediaTypeId, .Name))!;"), ["E0202"]);
    assert_eq!(codes("M.Genre.insert(M.MediaType.where(.MediaTypeId < 3).select(.Name as GenreId))!;"), ["E0301"]);
}

// ----- updates and deletes -------------------------------------------------------------------

#[test]
fn update_with_expressions_and_returning() {
    let (conn, rows) = apply("#allow(inexact_decimal, \"test\")\nM.Track.where(.TrackId == 5).update({ Name: \"x\", UnitPrice: .UnitPrice * 2d }).returning(.TrackId, .UnitPrice)!;");
    assert_eq!(rows, vec![vec![int(5), Value::Real(1.98)]]);
    assert_eq!(one(&conn, "SELECT Name FROM Track WHERE TrackId = 5"), text("x"));
}

#[test]
fn update_and_delete_need_a_filter_or_all_rows() {
    let c = codes("M.Track.update({ Name: \"x\" })!;");
    assert_eq!(c, ["E0304"]);
    assert_eq!(codes("M.Track.delete()!;"), ["E0304"]);
    let (conn, _) = apply("M.Playlist.all_rows().update({ Name: \"same\" })!;");
    assert_eq!(one(&conn, "SELECT count(DISTINCT Name) FROM Playlist"), text_or_int(1));
    assert_eq!(codes("M.Track.all_rows().where(.TrackId == 1).delete()!;"), ["E0306"]);
}

fn text_or_int(n: i64) -> Value {
    int(n)
}

#[test]
fn delete_rows() {
    // invoices refer to tracks, so delete invoice lines (nothing refers to them)
    let (conn, rows) = apply("M.InvoiceLine.where(.InvoiceLineId < 4).delete().returning(.InvoiceLineId)!;");
    assert_eq!(rows.len(), 3);
    assert_eq!(one(&conn, "SELECT count(*) FROM InvoiceLine WHERE InvoiceLineId < 4"), int(0));
}

#[test]
fn write_rules() {
    assert_eq!(codes("M.Track.all_rows().join(M.Album).delete()!;"), ["E0332"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).limit(1).delete()!;"), ["E0332"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(.Name).update({ Name: \"x\" })!;"), ["E0332"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).delete().where(.TrackId == 2)!;"), ["E0332"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).update({})!;"), ["E0332"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(.Name).returning(.Name)!;"), ["E0332"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).update({ TrackId: 7 })!;"), ["update_pk"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).update({ Composer: .Name.len() })!;"), ["E0301"]);
    // a value computed from a nullable column cannot go into a NOT NULL column
    assert_eq!(codes("M.Track.where(.TrackId == 1).update({ Name: .Composer })!;"), ["E0302"]);
    // longer string expressions need an explicit cut
    assert_eq!(codes("M.Track.where(.TrackId == 1).update({ Name: .Name ++ \"!\" })!;"), ["E0303"]);
    assert!(codes("M.Track.where(.TrackId == 1).update({ Name: (.Name ++ \"!\").truncate(200) })!;").is_empty());
}

#[test]
fn views_and_generated_columns_are_read_only() {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m3_ro_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch("CREATE TABLE T (id INTEGER PRIMARY KEY, a INT NOT NULL, b INT GENERATED ALWAYS AS (a * 2)); CREATE VIEW V AS SELECT id FROM T;").unwrap();
    let c = |body: &str| comp_on(&p, body).0.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>();
    assert_eq!(c("M.V.where((.id ?? 0) == 1).delete()!;"), ["E0336"]);
    assert_eq!(c("M.T.insert({ a: 1, b: 2 })!;"), ["E0337"]);
    assert!(c("M.T.insert({ a: 1 })!;").is_empty());
}

#[test]
fn secrets_are_not_written_in_plain_text() {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m3_sec_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch("CREATE TABLE Users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, password_hash TEXT NOT NULL);").unwrap();
    let c = |body: &str| comp_on(&p, body).0.diags.iter().map(|d| (d.code_str(), d.severity)).collect::<Vec<_>>();
    let got = c("M.Users.insert({ name: \"ann\", password_hash: \"hunter2\" })!;");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "plaintext_secret");
    assert_eq!(got[0].1, yqlc::diag::Severity::Error, "plaintext_secret is deny by default");
    assert!(c("#allow(plaintext_secret, \"hashed by the app\")\nfn add(name: String, hash: String) = M.Users.insert({ name: name, password_hash: hash })!;").iter().all(|(c, _)| c == "missing_doc" || c.is_empty()));
}

// ----- transactions --------------------------------------------------------------------------

#[test]
fn transactions_wrap_their_statements() {
    let db = fresh_db();
    let (c, _) = comp_on(&db, "M.tx {\n  M.Genre.insert({ GenreId: 50, Name: \"a\" })!;\n  M.Genre.where(.GenreId == 50).update({ Name: \"b\" })!;\n}");
    let sql = &c.outputs[0].sql;
    let begin = sql.find("BEGIN;").unwrap();
    let commit = sql.find("COMMIT;").unwrap();
    assert!(begin < sql.find("INSERT").unwrap() && sql.find("UPDATE").unwrap() < commit, "{sql}");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(&sql.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n")).unwrap();
    assert_eq!(one(&conn, "SELECT Name FROM Genre WHERE GenreId = 50"), text("b"));
}

#[test]
fn transaction_rules() {
    assert_eq!(codes("M.tx { }"), ["E0105"]);
    assert_eq!(codes("M.tx { M.Genre.where(.GenreId == 1).delete(); }"), ["E0105"]);
    assert_eq!(codes("M.tx { M.Genre.where(.GenreId == 1).delete()!; }"), ["delete_without_returning_in_tx"]);
    assert!(codes("M.tx { M.Genre.where(.GenreId == 1).delete().returning(.GenreId)!; }").is_empty());
    assert_eq!(codes("M.tx { M.tx { } }"), ["E0101"]);
    assert_eq!(codes("Nope.tx { M.Genre.where(.GenreId == 1).delete().returning(.GenreId)!; }"), ["E0203"]);
}

// ----- impact and thresholds -----------------------------------------------------------------

fn impact(body: &str) -> Vec<(yqlc::diag::Severity, String, Vec<String>)> {
    let db = fresh_db();
    let (c, _) = comp_on(&db, body);
    c.diags.iter().filter(|d| d.code_str() == "impact").map(|d| (d.severity, d.message.clone(), d.notes.clone())).collect()
}

#[test]
fn impact_is_reported_as_info() {
    use yqlc::diag::Severity::*;
    let got = impact("M.Track.where((.AlbumId ?? 0) == 3).delete()!;");
    assert_eq!(got, vec![(Info, "this delete affects 3 rows of `Track`".to_string(), vec![])]);
    // info never fails the build
    let db = fresh_db();
    let (c, _) = comp_on(&db, "M.Track.where((.AlbumId ?? 0) == 3).delete()!;");
    assert!(c.success(false));
}

#[test]
fn thresholds_turn_impact_into_warnings_and_errors() {
    use yqlc::diag::Severity::*;
    let got = impact("#warn rows > 100;\nM.Track.where(.Milliseconds > 300000).update({ Composer: null })!;");
    assert_eq!(got[0].0, Warning);
    assert_eq!(got[0].2, vec!["exceeds `#warn rows > 100`".to_string()]);
    let got = impact("#deny ratio > 0.25;\nM.Track.where(.Milliseconds > 300000).delete()!;");
    assert_eq!(got[0].0, Error);
    let got = impact("#deny ratio > 0.5;\nM.Track.where(.Milliseconds > 300000).delete()!;");
    assert_eq!(got[0].0, Info);
    for bad in ["#warn rows > 1.5;", "#warn ratio > 2;", "#warn speed > 2;"] {
        assert_eq!(codes(&format!("{bad}\nM.Genre.where(.GenreId == 1).select(.Name)!;")), ["E0338"], "{bad}");
    }
}

#[test]
fn impact_can_be_turned_off_and_skips_parameters() {
    assert!(impact("#impact off;\nM.Track.where(.TrackId == 1).delete()!;").is_empty());
    assert!(impact("--- x\nfn del(id: i64) = M.Track.where(.TrackId == id).delete()!;").is_empty());
}

#[test]
fn compiling_never_writes_to_the_database() {
    let db = fresh_db();
    let before = std::fs::read(&db).unwrap();
    let (c, _) = comp_on(&db, "M.Track.all_rows().delete()!;\nM.Genre.insert({ GenreId: 77, Name: \"x\" })!;");
    assert!(c.diags.iter().all(|d| d.severity != yqlc::diag::Severity::Error));
    assert_eq!(std::fs::read(&db).unwrap(), before);
}

// ----- exports -------------------------------------------------------------------------------

#[test]
fn exported_writes_have_exec_kinds() {
    let db = fresh_db();
    let (c, _) = comp_on(
        &db,
        "--- a\nfn add(name: String<120>) = M.Genre.insert({ Name: name })!;\n--- b\nfn rename(id: i64, name: String<120>) = M.Genre.where(.GenreId == id).update({ Name: name })!;\n--- c\nfn add_one(name: String<120>) -> i64 = M.Genre.insert({ Name: name }).returning(.GenreId)!;",
    );
    let sql = &c.outputs[0].sql;
    assert!(sql.contains("-- name: add :exec"), "{sql}");
    assert!(sql.contains("-- name: rename :execrows"), "{sql}");
    assert!(sql.contains("-- name: add_one :one"), "{sql}");
}

// ----- findings of the milestone-3 reviews ---------------------------------------------------

fn temp(name: &str, ddl: &str) -> PathBuf {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m3r_{name}_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(ddl).unwrap();
    p
}

fn codes_on(db: &std::path::Path, body: &str) -> Vec<String> {
    comp_on(db, body).0.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect()
}

#[test]
fn records_outside_writes_are_errors_not_crashes() {
    for body in [
        "M.Genre.where(.GenreId == { a: 1 }).select(.Name)!;",
        "{ y: 6 };",
        "{};",
        "M.Genre.where(.GenreId == 1).update({ Name: { a: 1 } })!;",
        "M.Genre.where(.GenreId == 1).select({ a: 1 } as z)!;",
        "M.Genre.insert({ Name: \"a\" }.Name)!;",
    ] {
        let c = codes(body);
        assert!(c.contains(&"E0312".to_string()) || c.contains(&"E0206".to_string()) || c.contains(&"E0105".to_string()), "{body}: {c:?}");
    }
}

#[test]
fn integer_primary_key_desc_is_not_a_rowid() {
    let db = temp("desc", "CREATE TABLE d (id INTEGER PRIMARY KEY DESC, v TEXT NOT NULL);");
    // the key is an ordinary nullable column, so reading it requires handling NULL
    assert_eq!(codes_on(&db, "M.d.where(.id == 1).select(.v)!;"), ["E0302"]);
    assert!(codes_on(&db, "M.d.where(.id.is_null()).select(.v)!;").is_empty());
}

#[test]
fn not_null_default_null_is_no_default() {
    let db = temp("dnull", "CREATE TABLE n (id INTEGER PRIMARY KEY, x INT NOT NULL DEFAULT NULL);");
    assert_eq!(codes_on(&db, "M.n.insert({ id: 1 })!;"), ["E0333"]);
}

#[test]
fn plaintext_secret_sees_through_wrappers() {
    let db = temp("sec2", "CREATE TABLE u (id INTEGER PRIMARY KEY, password VARCHAR(50), api_key TEXT, k TEXT NOT NULL);");
    for body in [
        "M.u.where(.id == 1).update({ password: \"x\".truncate(1) })!;",
        "M.u.where(.id == 1).update({ api_key: \"x\" ++ \"y\" })!;",
        "M.u.where(.id == 1).update({ password: \"x\".lower() })!;",
        "--- x\nfn f(pw: String) = M.u.where(.id == 1).update({ password: pw.truncate(50) })!;",
        "--- x\nfn f(p: String?) = M.u.insert({ k: \"a\", api_key: p ?? \"\" })!;",
        "M.u.insert(M.u.where(.id == 1).select(.id + 1 as id, \"pw\" as password, .k))!;",
    ] {
        let c = codes_on(&db, body);
        assert!(c.contains(&"plaintext_secret".to_string()), "{body}: {c:?}");
    }
    // copying from another column is not flagged
    assert!(!codes_on(&db, "M.u.where(.id == 1).update({ api_key: .k })!;").contains(&"plaintext_secret".to_string()));
}

#[test]
fn parameters_in_limits_skip_the_count() {
    let got = impact("--- x\nfn f(n: i64) = M.Genre.insert(M.Genre.all_rows().select(.GenreId + 1000 as GenreId, .Name).limit(n))!;");
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn list_insert_reports_only_real_errors() {
    assert_eq!(codes("M.Genre.insert([{ GenreId: 100, Nme: \"a\" }, { GenreId: 101, Name: \"b\" }, { Name: \"c\", GenreId: 102 }])!;"), ["E0202"]);
}

#[test]
fn impact_thresholds_can_be_allowed_per_statement() {
    use yqlc::diag::Severity::*;
    let got = impact("#deny rows > 10;\n#allow(impact, \"yearly cleanup\")\nM.Track.where(.Milliseconds > 300000).update({ Composer: null })!;");
    assert_eq!(got[0].0, Info);
    assert_eq!(codes("#impact on;\n#impact off;\nM.Genre.where(.GenreId == 1).select(.Name)!;"), ["E0338"]);
}

#[test]
fn truncate_keeps_a_shorter_length() {
    assert!(codes("M.Genre.insert({ GenreId: 30, Name: \"abcde\".truncate(500) })!;").is_empty());
}

#[test]
fn slow_counts_are_stopped() {
    // a cross join of large tables would count for a very long time
    let start = std::time::Instant::now();
    let got = impact("#allow(cross_join, \"test\")\nM.Genre.insert(M.Track.all_rows().cross_join(M.InvoiceLine).cross_join(M.Customer).select(.Track.TrackId as GenreId, .Track.Name.truncate(120) as Name).distinct())!;");
    assert!(start.elapsed() < yqlc::schema::COUNT_TIME_LIMIT * 3, "took {:?}", start.elapsed());
    assert!(got[0].1.contains("could not count"), "{got:?}");
}
