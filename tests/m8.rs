//! Milestone 8: the lints of SPEC §13.3 that were planned, and the index-friendly filters they
//! assume (a guarded or `??` column gets a test on the bare column that SQLite can search).
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::PathBuf;
use yqlc::{Compiled, FsLoader, Options, compile};

fn chinook() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite").to_string()
}

fn comp_on(db: &str, body: &str, opt: u8) -> Compiled {
    let src = format!("#M = sqlite(\"{db}\");\n{body}\n");
    compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { opt_level: opt, ..Options::default() })
}

fn codes_on(db: &str, body: &str) -> Vec<String> {
    comp_on(db, body, 1).diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect()
}

fn codes(body: &str) -> Vec<String> {
    codes_on(&chinook(), &format!("#allow(unenforced_types, \"t\");\n{body}"))
}

fn fires(lint: &str, body: &str) {
    let got = codes(body);
    assert!(got.iter().any(|c| c == lint), "{lint} should fire on:\n{body}\ngot {got:?}");
}

fn quiet(lint: &str, body: &str) {
    let got = codes(body);
    assert!(!got.iter().any(|c| c == lint), "{lint} should not fire on:\n{body}\ngot {got:?}");
}

/// A database with large tables (more than `LARGE_TABLE` rows).
fn big_db(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m8_{name}_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    let conn = Connection::open(&p).unwrap();
    conn.execute_batch(
        "CREATE TABLE big (id INTEGER PRIMARY KEY, k INTEGER NOT NULL, n INTEGER, v INTEGER NOT NULL, name TEXT NOT NULL);
         CREATE INDEX big_k ON big(k);
         CREATE INDEX big_n ON big(n);
         CREATE INDEX big_name ON big(name);
         CREATE TABLE other (id INTEGER PRIMARY KEY, big_v INTEGER NOT NULL);
         CREATE TABLE small (id INTEGER PRIMARY KEY, v INTEGER NOT NULL);
         WITH RECURSIVE r(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM r WHERE i < 12000)
         INSERT INTO big SELECT i, i % 100, CASE WHEN i % 7 = 0 THEN NULL ELSE i % 50 END, i % 300, 'name' || i FROM r;
         WITH RECURSIVE r(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM r WHERE i < 12000)
         INSERT INTO other SELECT i, i % 300 FROM r;
         INSERT INTO small VALUES (1, 1), (2, 2);",
    )
    .unwrap();
    p.display().to_string()
}

fn big_codes(db: &str, body: &str) -> Vec<String> {
    codes_on(db, &format!("#allow(unenforced_types, \"t\");\n{body}"))
}

#[test]
fn non_sargable() {
    let lint = "non_sargable";
    // TrackId is the primary key, AlbumId and GenreId have indexes
    fires(lint, "M.Track.where(.TrackId + 1 == 5).select(.Name)!;");
    fires(lint, "M.Track.where(-.TrackId < -5).select(.Name)!;");
    fires(lint, "M.Track.where(i32(.TrackId) == 5i32).select(.Name)!;");
    fires(lint, "M.Track.where((.AlbumId ?? 0) + 1 == 5).select(.Name)!;");
    // inside `||` too, where an index still helps
    fires(lint, "M.Track.where(.TrackId == 3 || .TrackId * 2 == 8).select(.Name)!;");
    quiet(lint, "M.Track.where(.TrackId == 5 - 1).select(.Name)!;");
    quiet(lint, "M.Track.where(.TrackId.between(1, 5)).select(.Name)!;");
    // `??` comparisons get a test on the bare column
    quiet(lint, "M.Track.where((.AlbumId ?? 0) == 5).select(.Name)!;");
    quiet(lint, "--- x\nfn f(a: i64) = M.Track.where((.AlbumId ?? 0) == a).select(.Name)!;");
    // no index on Milliseconds; and a computation of two columns cannot be moved
    quiet(lint, "M.Track.where(.Milliseconds + 1 > 5).select(.Name)!;");
    quiet(lint, "M.Track.where(.TrackId + (.AlbumId ?? 0) > 5).select(.Name)!;");
    // the outer row of a correlated subquery is a constant for the index search
    quiet(lint, "M.Album.where(a => M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).exists()).select(.Title)!;");
    // under `!` no index is used anyway
    quiet(lint, "M.Track.where(!(.TrackId + 1 == 5)).select(.Name)!;");
}

#[test]
fn leading_wildcard_on_indexed_columns() {
    let db = big_db("wild");
    assert!(big_codes(&db, "M.big.where(.name.contains(\"7\")).select(.id)!;").contains(&"leading_wildcard".to_string()));
    assert!(big_codes(&db, "M.big.where(.name.ends_with(\"7\")).select(.id)!;").contains(&"leading_wildcard".to_string()));
    assert!(big_codes(&db, "M.big.where(.name.like(\"%7\")).select(.id)!;").contains(&"leading_wildcard".to_string()));
    assert!(!big_codes(&db, "M.big.where(.name.starts_with(\"name7\")).select(.id)!;").contains(&"leading_wildcard".to_string()));
    // Track.Name has no index: nothing is lost (a full scan of a large table is `unindexed_filter`)
    quiet("leading_wildcard", "M.Track.where(.Name.contains(\"Love\")).select(.Name)!;");
}

#[test]
fn size_lints_need_a_large_table() {
    let db = big_db("size");
    let has = |body: &str, lint: &str| big_codes(&db, body).contains(&lint.to_string());
    // no index on `v`
    assert!(has("M.big.where(.v == 3).select(.id)!;", "unindexed_filter"));
    assert!(has("M.big.where(.v == 3).delete()!;", "unindexed_filter"));
    assert!(has("--- x\nfn f(a: i64) = M.big.where(.v == a).select(.id)!;", "unindexed_filter"));
    assert!(!has("M.big.where(.k == 3).select(.id)!;", "unindexed_filter"));
    assert!(!has("M.big.where(.k == 3 && .v == 1).select(.id)!;", "unindexed_filter"));
    assert!(has("M.big.where(.k == 3 || .v == 1).select(.id)!;", "unindexed_filter"));
    assert!(!has("M.big.where(.k == 3 || .id == 1).select(.id)!;", "unindexed_filter"));
    assert!(!has("M.big.where((.n ?? 0) == 3).select(.id)!;", "unindexed_filter"));
    assert!(!has("M.big.where(.name.starts_with(\"name1\")).select(.id)!;", "unindexed_filter"));
    assert!(!has("M.small.where(.v == 3).select(.id)!;", "unindexed_filter"));
    // whole large tables
    assert!(has("M.big.all_rows().select(.id)!;", "select_without_limit"));
    assert!(!has("M.big.all_rows().order_by(.id).limit(10).select(.id)!;", "select_without_limit"));
    assert!(!has("M.big.all_rows().select(count() as n)!;", "select_without_limit"));
    assert!(!has("M.small.all_rows().select(.id)!;", "select_without_limit"));
    // joins with no index on either key
    assert!(has("M.big.all_rows().join(M.other, (b, o) => b.v == o.big_v).select((b, o) => (b.id, o.id as oid)).limit(5)!;", "unindexed_join"));
    assert!(!has("M.big.all_rows().join(M.other, (b, o) => b.k == o.big_v).select((b, o) => (b.id, o.id as oid)).limit(5)!;", "unindexed_join"));
    // sizes are not read with `#impact off;`, nor for a table the file changes
    assert!(!has("#impact off;\nM.big.where(.v == 3).select(.id)!;", "unindexed_filter"));
    assert!(!has("M.big.add_column(extra: i64? = null)!;\nM.big.where(.v == 3).select(.id)!;", "unindexed_filter"));
    // the note says how large the table is
    let c = comp_on(&db, "#allow(unenforced_types, \"t\");\nM.big.where(.v == 3).select(.id)!;", 1);
    assert!(c.diags.iter().any(|d| d.notes.iter().any(|n| n == "`big` has 12000 rows")), "{:?}", c.diags);
}

#[test]
fn offsets_distinct_and_ignored_orders() {
    fires("large_offset", "M.Track.all_rows().order_by(.TrackId).limit(10).offset(1001).select(.Name)!;");
    quiet("large_offset", "M.Track.all_rows().order_by(.TrackId).limit(10).offset(1000).select(.Name)!;");
    quiet("large_offset", "--- x\nfn f(o: i64) = M.Track.all_rows().order_by(.TrackId).limit(10).offset(o).select(.Name)!;");
    fires("distinct_after_join", "M.Track.all_rows().join(M.Album).select(.Album.Title).distinct()!;");
    quiet("distinct_after_join", "M.Track.all_rows().select(.Composer).distinct()!;");
    let lint = "order_by_in_subquery";
    fires(lint, "let l = M.Track.all_rows().order_by(.Name).select(.TrackId, .Name);\nl.all_rows().select(.Name)!;");
    fires(lint, "M.Album.where(.AlbumId.in(M.Track.all_rows().order_by(.Name).select(.AlbumId ?? 0 as a))).select(.Title)!;");
    fires(lint, "M.Album.where(a => M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).order_by(.Name).exists()).select(.Title)!;");
    fires(lint, "--- x\nfn f(id: i64) {\n  let l = M.Track.all_rows().order_by(.Name).select(.TrackId);\n  l.where(.TrackId == id).select(.TrackId)!\n}");
    quiet(lint, "let l = M.Track.all_rows().order_by(.Name).limit(5).select(.TrackId, .Name);\nl.all_rows().select(.Name)!;");
    quiet(lint, "M.Track.all_rows().order_by(.Name).select(.Name)!;");
}

#[test]
fn constant_parts_of_conditions() {
    fires("tautology", "M.Track.where(.TrackId > 5 && 1 == 1).select(.Name)!;");
    fires("tautology", "M.Track.where(.TrackId > 5 && (.Milliseconds > 0 || .Name == .Name)).select(.Name)!;");
    fires("tautology", "M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as n).where(.n > 1 || true)!;");
    fires("tautology", "M.Track.all_rows().join(M.Album, (t, a) => (t.AlbumId ?? 0) == a.AlbumId && 2 > 1).select((t, a) => t.Name)!;");
    fires("contradiction", "M.Track.where(.TrackId > 5 || .TrackId != .TrackId).select(.Name)!;");
    quiet("tautology", "M.Track.where(.TrackId > 5 && .Milliseconds > 0).select(.Name)!;");
    // the whole condition always true is an error (E0321); a useless null check is its own lint
    assert!(codes("M.Track.where(.TrackId == .TrackId).select(.Name)!;").contains(&"E0321".to_string()));
    quiet("tautology", "M.Track.where(.TrackId > 5 && .TrackId.is_some()).select(.Name)!;");
}

#[test]
fn float_money() {
    let lint = "float_money";
    fires(lint, "M.create table Prices { id: i64 @pk, unit_price: f64 }!;");
    fires(lint, "M.Track.add_column(total: f64? = null)!;");
    fires(lint, "M.Track.where(.TrackId == 1).select(f64(.UnitPrice) as p)!;");
    fires(lint, "M.Track.where(.TrackId == 1).select(f64(.Milliseconds) as cost)!;");
    quiet(lint, "M.Track.where(.TrackId == 1).select(f64(.Milliseconds) as secs)!;");
    quiet(lint, "M.create table Prices { id: i64 @pk, unit_price: Decimal, weight: f64 }!;");
}

#[test]
fn pedantic_style_lints() {
    let ped = |body: &str| codes(&format!("#pedantic;\n#allow(missing_doc, \"t\");\n{body}"));
    let has = |body: &str, lint: &str| ped(body).contains(&lint.to_string());
    assert!(has("M.Track.where(.Milliseconds > 300000).select(.Name)!;", "magic_number"));
    assert!(!has("M.Track.where(.Milliseconds > 0).select(.Name)!;", "magic_number"));
    assert!(!has("alias long = .Milliseconds > 300000;\nM.Track.where(long).select(.Name)!;", "magic_number"));
    assert!(!has("M.Track.all_rows().order_by(.TrackId).limit(10).select(.Name)!;", "magic_number"));
    assert!(has("M.Track.where(.TrackId > 1 && .TrackId < 9 || .TrackId == 20).select(.Name)!;", "mixed_logic"));
    assert!(!has("M.Track.where((.TrackId > 1 && .TrackId < 9) || .TrackId == 20).select(.Name)!;", "mixed_logic"));
    assert!(has("M.Track.where(.TrackId > 0).select(.Name).first()!;", "implicit_order"));
    assert!(has("M.Track.where(.TrackId > 0).select(.Name).limit(3)!;", "implicit_order"));
    assert!(!has("M.Track.where(.TrackId > 0).order_by(.TrackId).select(.Name).first()!;", "implicit_order"));
    // at most one row anyway: a unique key, or an aggregate
    assert!(!has("M.Track.where(.TrackId == 5).select(.Name).first()!;", "implicit_order"));
    // pedantic lints are off by default
    assert!(!codes("M.Track.where(.Milliseconds > 300000).select(.Name).first()!;").iter().any(|c| c == "magic_number" || c == "implicit_order"));
}

#[test]
fn long_chains() {
    let has = |body: &str| codes(&format!("#pedantic;\n{body}")).contains(&"long_chain".to_string());
    // 8 calls
    assert!(!has("M.Track.where(.TrackId > 0).group_by(.AlbumId).select(.AlbumId, count() as n).where(.n > 0).distinct().order_by(.n).limit(5).offset(1)!;"));
    // 9 calls
    assert!(has("M.Track.all_rows().join(M.Album).group_by(.Album.AlbumId).select(.Album.AlbumId, count() as n).where(.n > 0).distinct().order_by(.n).limit(5).offset(1)!;"));
}

/// Runs the last statement of a compile at every optimizer level and returns its rows, or the
/// error message; also returns whether SQLite searched an index.
type Rows = Result<Vec<Vec<Value>>, String>;

fn run(db: &str, body: &str, params: &[Value]) -> Vec<(Rows, bool)> {
    let conn = Connection::open(db).unwrap();
    (0..=2)
        .map(|opt| {
            let c = comp_on(db, body, opt);
            assert!(c.diags.iter().all(|d| d.severity == yqlc::diag::Severity::Info), "{}", yqlc::render_human(&c, "t.yql", body, false, false));
            let sql: String = c.outputs[0].sql.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n");
            let sql = sql.trim().trim_end_matches(';').rsplit(";\n").next().unwrap().trim().to_string();
            let plan: Vec<String> = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap().query_map(rusqlite::params_from_iter(params), |r| r.get::<_, String>(3)).unwrap().map(Result::unwrap).collect();
            let searched = plan.iter().any(|p| p.contains("SEARCH") || p.contains("MULTI-INDEX"));
            let mut st = conn.prepare(&sql).unwrap();
            let n = st.column_count();
            let rows = st.query_map(rusqlite::params_from_iter(params), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect::<Result<Vec<_>, _>>()).and_then(|it| it.collect::<Result<Vec<_>, _>>()).map_err(|e| e.to_string());
            (rows, searched)
        })
        .collect()
}

fn ids(rows: &Rows) -> Vec<i64> {
    rows.as_ref().unwrap().iter().map(|r| if let Value::Integer(i) = r[0] { i } else { panic!("{r:?}") }).collect()
}

#[test]
fn guarded_and_defaulted_columns_use_their_indexes() {
    let db = big_db("prefilter");
    // `v` and `name` are read through guards (nothing in the table enforces their types)
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("CREATE INDEX big_v ON big(v);").unwrap();
    drop(conn);
    for (body, params, want) in [
        ("M.big.where(.v == 7 && .id < 1000).order_by(.id).select(.id)!;", vec![], vec![7, 307, 607, 907]),
        ("M.big.where(.v > 298 && .id < 1000).order_by(.id).select(.id)!;", vec![], vec![299, 599, 899]),
        ("M.big.where(.v.between(298, 299) && .id < 700).order_by(.id).select(.id)!;", vec![], vec![298, 299, 598, 599]),
        ("M.big.where(.v.in([1, 2]) && .id < 400).order_by(.id).select(.id)!;", vec![], vec![1, 2, 301, 302]),
        ("M.big.where(.name.starts_with(\"name1199\")).order_by(.id).select(.id)!;", vec![], vec![1199, 11990, 11991, 11992, 11993, 11994, 11995, 11996, 11997, 11998, 11999]),
        ("M.big.where(.name.like(\"name119_\")).order_by(.id).select(.id)!;", vec![], vec![1190, 1191, 1192, 1193, 1194, 1195, 1196, 1197, 1198, 1199]),
        ("M.big.where((.n ?? 0) == 49 && .id < 200).order_by(.id).select(.id)!;", vec![], vec![99, 149, 199]),
        ("M.big.where((.n ?? 0) == 0 && .id < 30).order_by(.id).select(.id)!;", vec![], vec![7, 14, 21, 28]),
        ("--- x\nfn f(a: i64) = M.big.where((.n ?? 0) == a && .id < 30).order_by(.id).select(.id)!;", vec![Value::Integer(0)], vec![7, 14, 21, 28]),
        ("M.big.where(.n.is_null() && .id < 30).order_by(.id).select(.id)!;", vec![], vec![7, 14, 21, 28]),
    ] {
        for (opt, (rows, searched)) in run(&db, body, &params).into_iter().enumerate() {
            assert_eq!(ids(&rows), want, "-O{opt} {body}");
            assert!(searched, "-O{opt} {body}: no index search");
        }
    }
}

#[test]
fn prefilters_never_hide_invalid_values() {
    let db = big_db("invalid");
    let conn = Connection::open(&db).unwrap();
    // a text value in an integer column, which matches the bare-column tests below
    conn.execute_batch("CREATE INDEX big_v ON big(v); UPDATE big SET v = '7x' WHERE id = 1; UPDATE big SET n = 'abc' WHERE id = 2;").unwrap();
    drop(conn);
    // a filter that the invalid row passes on the bare column still reads it through the guard
    for body in ["M.big.where(.v > 298).select(.id)!;", "M.big.where((.n ?? 0) > 40).select(.id)!;"] {
        for (opt, (rows, _)) in run(&db, body, &[]).into_iter().enumerate() {
            assert!(rows.as_ref().is_err_and(|e| e.contains("yqlc:")), "-O{opt} {body}: {rows:?}");
        }
    }
    // in an output, a comparison is never prefiltered: the invalid value fails the statement
    let body = "M.big.where(.id < 3).order_by(.id).select(.id, .v == 7 as seven)!;";
    for (opt, (rows, _)) in run(&db, body, &[]).into_iter().enumerate() {
        assert!(rows.as_ref().is_err_and(|e| e.contains("yqlc: big.v")), "-O{opt}: {rows:?}");
    }
    // under `!` neither: a row dropped by the bare test would come back
    let body = "M.big.where(.id < 3 && !(.v == 7)).order_by(.id).select(.id)!;";
    for (opt, (rows, _)) in run(&db, body, &[]).into_iter().enumerate() {
        assert!(rows.as_ref().is_err_and(|e| e.contains("yqlc: big.v")), "-O{opt}: {rows:?}");
    }
}

/// The shape of a school database: every registration and membership names its student.
fn school_db() -> String {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m8_school_{}_{n}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p)
        .unwrap()
        .execute_batch(
            "CREATE TABLE students (id INTEGER PRIMARY KEY, name TEXT NOT NULL, lastname TEXT NOT NULL);
             CREATE TABLE event (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE register (event_id INTEGER NOT NULL REFERENCES event(id), student_id INTEGER NOT NULL REFERENCES students(id), PRIMARY KEY (student_id, event_id));
             CREATE TABLE members (student_id INTEGER NOT NULL, club_id INTEGER NOT NULL, mentor_id INTEGER, PRIMARY KEY (student_id, club_id), FOREIGN KEY (student_id) REFERENCES students(id), FOREIGN KEY (mentor_id) REFERENCES students(id));
             INSERT INTO students VALUES (1, 'Ada', 'L'), (2, 'Bo', 'K'), (3, 'Cy', 'M');
             INSERT INTO event VALUES (1, 'a'), (2, 'b'), (3, 'c');
             INSERT INTO register VALUES (1, 1), (2, 1), (3, 1), (1, 2);
             INSERT INTO members VALUES (1, 1, NULL), (1, 2, 2), (2, 1, 1);",
        )
        .unwrap();
    p.display().to_string()
}

fn school(body: &str) -> Vec<String> {
    codes_on(&school_db(), &format!("#allow(unenforced_types, \"t\");\n{body}"))
}

#[test]
fn useless_outer_joins() {
    let lint = "useless_outer_join".to_string();
    // the scenario: a right join from students to register keeps no extra row, since every
    // registration has its (NOT NULL) student
    assert!(school("M.students.all_rows().right_join(M.register).group_by(.register.student_id).select(.register.student_id, count() as joined).where(.joined >= 3)!;").contains(&lint));
    assert!(school("M.register.all_rows().left_join(M.students).select(.register.event_id, .students.name ?? \"\" as name)!;").contains(&lint));
    // the explicit form of the same condition
    assert!(school("M.register.all_rows().left_join(M.students, (r, s) => r.student_id == s.id).select((r, s) => (r.event_id, s.name ?? \"\" as name))!;").contains(&lint));
    // a nullable reference, the other direction, or more in the condition: rows can lack a match
    assert!(!school("M.members.all_rows().left_join(M.students, (m, s) => m.mentor_id == s.id).select((m, s) => (m.club_id, s.name ?? \"\" as mentor))!;").contains(&lint));
    assert!(!school("M.students.all_rows().left_join(M.register).select(.students.name, .register.event_id ?? 0 as event)!;").contains(&lint));
    assert!(!school("M.register.all_rows().left_join(M.students, (r, s) => r.student_id == s.id && s.name == \"Ada\").select((r, s) => (r.event_id, s.name ?? \"\" as name))!;").contains(&lint));
    // a filter that drops the rows without a match
    assert!(school("M.students.left_join(M.register).where(.register.event_id.is_some()).select(.students.name)!;").contains(&lint));
    assert!(school("M.students.left_join(M.register).where((.register.event_id ?? 0) == 2).select(.students.name)!;").contains(&lint));
    assert!(!school("M.students.left_join(M.register).where(.register.event_id.is_null()).select(.students.name)!;").contains(&lint));
    assert!(!school("M.students.left_join(M.register).where((.register.event_id ?? 0) == 0).select(.students.name)!;").contains(&lint));
}

#[test]
fn unused_joins() {
    let lint = "unused_join".to_string();
    assert!(school("M.register.all_rows().join(M.event).select(.register.student_id)!;").contains(&lint));
    assert!(school("M.students.all_rows().left_join(M.register).select(.students.name)!;").contains(&lint));
    assert!(!school("M.register.all_rows().join(M.event).select(.register.student_id, .event.name)!;").contains(&lint));
    // read by a later join, or counted
    assert!(!school("M.register.all_rows().join(M.students).join(M.members, (r, s, m) => m.student_id == s.id).select((r, s, m) => (r.event_id, m.club_id))!;").contains(&lint));
    assert!(!school("M.students.all_rows().join(M.register).group_by(.students.id).select(.students.id, count() as events)!;").contains(&lint));
}

#[test]
fn unused_let_columns() {
    let lint = "unused_let_column".to_string();
    // the scenario's CTEs carried every column, though only a few were read
    let body = "let events_3 = M.register.all_rows().group_by(.student_id).select(.student_id, count() as joined, max(.event_id) as last_event).where(.joined >= 3);
let clubs_2 = M.members.all_rows().group_by(.student_id).select(.student_id, count() as member_of).where(.member_of >= 2);
events_3.all_rows().join(clubs_2, (e, c) => e.student_id == c.student_id).select((e, c) => (e.student_id, c.member_of, e.joined))!;";
    assert!(school(body).contains(&lint), "{:?}", school(body));
    let c = comp_on(&school_db(), &format!("#allow(unenforced_types, \"t\");\n{body}"), 1);
    let d = c.diags.iter().find(|d| d.code_str() == "unused_let_column").unwrap();
    assert_eq!(d.message, "`let events_3` computes columns that nothing reads: `last_event`");
    // a column read by any statement counts
    let two = "let s = M.students.where(.id > 0).select(.id, .name, .lastname);\ns.all_rows().select(.name)!;\ns.all_rows().select(.lastname)!;";
    assert!(school(two).contains(&lint));
    assert!(!school(&format!("{two}\ns.all_rows().select(.id)!;")).contains(&lint));
    assert!(!school("let s = M.students.where(.id > 0).select(.id, .name);\ns.all_rows().all_cols()!;").contains(&lint));
    // only the rows are used: one column must stay
    assert!(!school("let s = M.students.where(.id > 0).select(.id);\ns.all_rows().select(count() as n)!;").contains(&lint));
    // the columns of a distinct `let` decide its rows
    assert!(!school("let s = M.students.where(.id > 0).select(.name, .lastname).distinct();\ns.all_rows().select(.name)!;").contains(&lint));
    // and -O2 drops them
    let c = comp_on(&school_db(), &format!("#allow(unenforced_types, \"t\");\n#allow(unused_let_column, \"t\")\n{}", two.replace("\ns.all_rows().select(.lastname)!;", "")), 2);
    assert!(!c.outputs[0].sql.contains("\"lastname\""), "{}", c.outputs[0].sql);
}

// ----- findings of the milestone-8 reviews ------------------------------------------------------

fn temp_db(name: &str, ddl: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m8_{name}_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(ddl).unwrap();
    p.display().to_string()
}

#[test]
fn text_prefilters_keep_the_comparisons_collation() {
    // `A.name` is NOCASE and enforced (unguarded); `B.name` and `C.name` are BINARY and guarded
    let db = temp_db(
        "coll",
        "CREATE TABLE A (id INTEGER PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE CHECK (typeof(name) = 'text') CHECK (instr(CAST(name AS BLOB), x'00') = 0));
         CREATE TABLE B (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE C (id INTEGER PRIMARY KEY, name TEXT);
         INSERT INTO A VALUES (1, 'abc'), (2, 'ABC');
         INSERT INTO B VALUES (7, 'ABC');
         INSERT INTO C VALUES (1, 'abc');",
    );
    let rows = |body: &str| -> Vec<Rows> { run(&db, &format!("#allow(unused_join, \"t\")\n{body}"), &[]).into_iter().map(|r| r.0).collect() };
    for r in rows("M.A.all_rows().join(M.B, (a, b) => a.name == b.name).order_by(.A.id).select(.A.id, .B.id as bid)!;") {
        assert_eq!(r.unwrap(), vec![vec![Value::Integer(1), Value::Integer(7)], vec![Value::Integer(2), Value::Integer(7)]]);
    }
    let body = "let aa = M.A.all_rows().select(.id, .name);\naa.all_rows().join(M.C, (x, c) => (c.name ?? \"zz\") == x.name).order_by(.aa.id).select(.aa.id, .C.id as cid)!;";
    for r in rows(body) {
        assert_eq!(r.unwrap(), vec![vec![Value::Integer(1), Value::Integer(1)], vec![Value::Integer(2), Value::Integer(1)]]);
    }
}

#[test]
fn lint_review_findings() {
    // an `#allow` on a fn covers the `let`s inside it
    quiet("unused_let_column", "#allow(unused_let_column, \"r\")\n--- x\nfn h(a: i64) {\n  let s = M.Artist.where(.ArtistId > a).select(.ArtistId, .Name);\n  s.all_rows().select(.ArtistId)!\n}");
    // columns read by a view count
    quiet("unused_let_column", "let a = M.Album.where(.AlbumId > 3).select(.AlbumId, .Title);\nlet view v = a.all_rows().select(.Title)!;\na.all_rows().select(.AlbumId)!;");
    // a joined query is not called a `let`
    let c = comp_on(&chinook(), "#allow(unenforced_types, \"t\");\nM.Track.all_rows().left_join(M.Album.where(.ArtistId == 1).all_cols(), (t, a) => (t.AlbumId ?? 0) == a.AlbumId).select((t, a) => (t.Name, a.Title ?? \"\" as title))!;", 1);
    let d = c.diags.iter().find(|d| d.code_str() == "unused_let_column").expect("fires");
    assert!(d.message.starts_with("the joined query computes"), "{}", d.message);
    // another part of the filter already uses an index
    quiet("leading_wildcard", "--- x\nfn f(a: i64, s: String) = M.Track.where(.TrackId == a && .Name.contains(s)).select(.Name)!;");
    quiet("non_sargable", "M.Track.where(.TrackId == 3 && (.AlbumId ?? 0) + 1 == 2).select(.Name)!;");
    // money is the last word of the name; a money column cast and named like money is one warning
    quiet("float_money", "M.Track.where(.TrackId < 5).select(.Name, f64(.Milliseconds) as total_ms)!;");
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(f64(.UnitPrice) as price)!;").iter().filter(|c| *c == "float_money").count(), 1);
    // a constant from a template parameter is right for other arguments
    quiet("contradiction", "fn tracks(all: bool, min: i64) = M.Track.where(all || .Milliseconds > min);\ntracks(false, 300000).select(.Name)!;");
    quiet("tautology", "fn tracks(all: bool, min: i64) = M.Track.where(.TrackId > 0 && (all || .Milliseconds > min));\ntracks(true, 300000).select(.Name)!;");
    // a window over the join reads it
    quiet("unused_join", "M.Album.all_rows().join(M.Track).select(.Album.Title, count().over(partition_by: .Album.AlbumId) as tracks).distinct()!;");
}

#[test]
fn imported_lets_are_not_judged_for_columns() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m8_use_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("lib/m.yql"), format!("#M = sqlite(\"{}\");\nlet albums = M.Album.where(.AlbumId > 0).select(.AlbumId, .Title, .ArtistId);\n", chinook())).unwrap();
    let src = "use \"./lib/m.yql\";\n#allow(unenforced_types, \"t\");\nalbums.all_rows().select(.Title)!;\n";
    let c = compile(src, "main.yql", &FsLoader { base_dir: dir }, &Options::default());
    assert!(!c.diags.iter().any(|d| d.code_str() == "unused_let_column"), "{:?}", c.diags);
}

#[test]
fn loud_guards_always_read_through_the_check() {
    let db = temp_db(
        "loud",
        "CREATE TABLE L (id INTEGER PRIMARY KEY);
         CREATE TABLE R (id INTEGER PRIMARY KEY, lid INTEGER NOT NULL, k INTEGER NOT NULL);
         CREATE INDEX r_k ON R(k);
         INSERT INTO L VALUES (1);
         INSERT INTO R VALUES (1, 1, 'x');",
    );
    let body = "M.L.where(l => !M.R.where(.lid == l.id && .k == 3).exists()).select(.id)!;";
    // silent (the default): the bare test drops the invalid row, so "no match" holds
    for (rows, _) in run(&db, body, &[]) {
        assert_eq!(rows.unwrap(), vec![vec![Value::Integer(1)]]);
    }
    // loud: the invalid value fails the statement
    for (opt, (rows, _)) in run(&db, &format!("#guards loud;\n{body}"), &[]).into_iter().enumerate() {
        assert!(rows.as_ref().is_err_and(|e| e.contains("yqlc: R.k")), "-O{opt}: {rows:?}");
    }
    let c = comp_on(&db, "#guards loud;\nM.R.where(.k == 3).select(.id)!;", 1);
    assert!(!c.outputs[0].sql.contains("\"R\".\"k\" = 3 AND"), "{}", c.outputs[0].sql);
    let note = c.diags.iter().find(|d| d.code_str() == "guards").expect("a note");
    assert_eq!(note.severity, yqlc::diag::Severity::Info);
    assert!(note.notes[0].contains("may be much slower"));
    // set once; and only `silent` / `loud`
    assert!(codes_on(&db, "#guards loud;\n#guards silent;\nM.R.where(.k == 3).select(.id)!;").contains(&"E0338".to_string()));
    assert!(codes_on(&db, "#guards quiet;\nM.R.where(.k == 3).select(.id)!;").contains(&"E0101".to_string()));
}

#[test]
fn unused_parens() {
    for body in [
        "M.Track.where((.TrackId == 1)).select(.Name)!;",
        "M.Track.where(.TrackId == (1)).select(.Name)!;",
        "M.Track.where(.TrackId == 1).select(((.Name)))!;",
        "M.Track.where(!(.Composer.is_some())).select(.Name)!;",
        "alias a = (.TrackId > 1);\nM.Track.where(a).select(.Name)!;",
        "M.Track.where(.TrackId == 1).select(if (.TrackId > 1) { 1 } else { 2 } as x)!;",
        "M.Track.where(.TrackId == 1).select(match (.TrackId) { 1 => 1, _ => 2 } as x)!;",
        "M.Track.where(.TrackId == 1).select(t => (t.Name))!;",
        "M.Track.where(.TrackId == 1).select(((.Composer ?? \"\")) as c)!;",
    ] {
        fires("unused_parens", body);
    }
    for body in [
        // parentheses that group
        "M.Track.where((.TrackId + 1) * 2 == 4).select(.Name)!;",
        "M.Track.where(.TrackId == 1 || (.TrackId == 2 && .AlbumId.is_some())).select(.Name)!;",
        "M.Track.where(.TrackId == 1).select((.Milliseconds // 1000).abs() as s)!;",
        "M.Track.where(!(.TrackId == 1 && .TrackId == 2)).select(.Name)!;",
        "M.Track.where((.Composer ?? \"\") == \"x\").select(.Name)!;",
        // before `as`, they show what the name is for
        "M.Track.where(.TrackId == 1).select((.Composer ?? \"\") as c)!;",
        "M.Track.where(.TrackId == 1).select((t) => (t.Name, (t.Composer ?? \"\") as c))!;",
    ] {
        quiet("unused_parens", body);
    }
    // the fix removes them, and `yqlc fix` applies it
    let c = comp_on(&chinook(), "#allow(unenforced_types, \"t\");\nM.Track.where((.TrackId == 1)).select(.Name)!;", 1);
    let d = c.diags.iter().find(|d| d.code_str() == "unused_parens").unwrap();
    let s = d.helps[0].suggestion.as_ref().unwrap();
    assert_eq!(s.replacement, ".TrackId == 1");
    assert_eq!(s.applicability, yqlc::diag::Applicability::MachineApplicable);
}

#[test]
fn self_assignment() {
    fires("self_assignment", "M.Genre.where(.GenreId == 1).update({ Name: .Name })!;");
    let c = comp_on(&chinook(), "#allow(unenforced_types, \"t\");\nM.Track.where(.TrackId == 1).update({ Name: .Name, Bytes: 5 })!;", 1);
    let d = c.diags.iter().find(|d| d.code_str() == "self_assignment").unwrap();
    assert_eq!(d.helps[0].suggestion.as_ref().unwrap().replacement, "");
    quiet("self_assignment", "M.Track.where(.TrackId == 1).update({ Bytes: .Bytes ?? 0 })!;");
    quiet("self_assignment", "M.Genre.where(.GenreId == 1).insert({ GenreId: 99, Name: \"x\" })!;");
}

#[test]
fn redundant_query() {
    // a condition twice
    fires("redundant_query", "M.Track.where(.TrackId > 5 && .TrackId > 5).select(.Name)!;");
    fires("redundant_query", "M.Track.where(.TrackId > 5).where(.AlbumId.is_some() && .TrackId > 5).select(.Name)!;");
    fires("redundant_query", "M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as n).where(.n > 1).where(.n > 1)!;");
    quiet("redundant_query", "M.Track.where(.TrackId > 5 && .TrackId > 6).select(.Name)!;");
    // a statement twice, with nothing written in between
    fires("redundant_query", "M.Genre.where(.GenreId == 1).select(.Name)!;\nM.Genre.where(.GenreId == 1).select(.Name)!;");
    fires("redundant_query", "M.Genre.where(.GenreId > 30).delete()!;\nM.Genre.where(.GenreId > 30).delete()!;");
    fires("redundant_query", "M.Genre.where(.GenreId == 1).update({ Name: \"x\" })!;\nM.Genre.where(.GenreId == 1).update({ Name: \"x\" })!;");
    quiet("redundant_query", "M.Genre.where(.GenreId == 1).select(.Name)!;\nM.Genre.where(.GenreId == 1).update({ Name: \"x\" })!;\nM.Genre.where(.GenreId == 1).select(.Name)!;");
    quiet("redundant_query", "M.Track.where(.TrackId == 1).update({ Milliseconds: .Milliseconds + 1 })!;\nM.Track.where(.TrackId == 1).update({ Milliseconds: .Milliseconds + 1 })!;");
    quiet("redundant_query", "M.Genre.where(.GenreId == 1).select(.Name)!;\nM.Album.where(.AlbumId == 1).select(.Title)!;");
    quiet("redundant_query", "M.Genre.where(.GenreId == 1).select(.Name, now() as t)!;\nM.Genre.where(.GenreId == 1).select(.Name, now() as t)!;");
    // columns chosen for `.exists()`, which reads none
    fires("redundant_query", "M.Album.where(a => M.Track.where((.AlbumId ?? 0) == a.AlbumId).select(.Name).exists()).select(.Title)!;");
    fires("redundant_query", "M.Album.where(a => M.Track.where((.AlbumId ?? 0) == a.AlbumId).all_cols().exists()).select(.Title)!;");
    quiet("redundant_query", "M.Album.where(a => M.Track.where((.AlbumId ?? 0) == a.AlbumId).exists()).select(.Title)!;");
    quiet("redundant_query", "M.Album.where(a => M.Track.where((.AlbumId ?? 0) == a.AlbumId).select(.MediaTypeId).distinct().offset(1).exists()).order_by(.AlbumId).select(.AlbumId)!;");
    quiet("redundant_query", "M.Album.where(a => M.Track.where((.AlbumId ?? 0) == a.AlbumId).group_by(.GenreId).select(.GenreId, count() as n).where(.n > 1).exists()).select(.Title)!;");
    // exported fns run when the application calls them
    quiet("redundant_query", "--- a\nfn a() = M.Genre.where(.GenreId == 1).select(.Name)!;\n--- b\nfn b() = M.Genre.where(.GenreId == 1).select(.Name)!;");
}

/// (code, severity) of a file compiled with or without `--strict`.
fn strict_diags(body: &str, strict: bool) -> Vec<(String, yqlc::diag::Severity)> {
    let src = format!("#M = sqlite(\"{}\");\n#allow(unenforced_types, \"t\");\n{body}\n", chinook());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { strict, ..Options::default() });
    c.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| (d.code_str(), d.severity)).collect()
}

#[test]
fn strict() {
    use yqlc::diag::Severity::{Error, Warning};
    let unordered = "M.Track.where(.TrackId > 1).select(.Name).limit(5)!;";
    // without strict, `implicit_order` is pedantic: not reported
    assert!(strict_diags(unordered, false).is_empty());
    // `--strict` and `#strict;` make it an error
    assert_eq!(strict_diags(unordered, true), [("implicit_order".to_string(), Error)]);
    assert_eq!(strict_diags(&format!("#strict;\n{unordered}"), false), [("implicit_order".to_string(), Error)]);
    // style lints of the pedantic group become warnings
    assert_eq!(strict_diags("M.Track.where(.Milliseconds > 300000).select(.Name)!;", true), [("magic_number".to_string(), Warning)]);
    // ordinary warnings about likely mistakes become errors; style stays a warning
    assert_eq!(strict_diags("M.Genre.where(.GenreId == 1).update({ Name: .Name })!;", true), [("self_assignment".to_string(), Error)]);
    assert_eq!(strict_diags("alias unused = .TrackId > 1;\nM.Track.where(.TrackId == 1).select(.Name)!;", true), [("unused_alias".to_string(), Warning)]);
    // attributes still decide, with their reason
    assert!(strict_diags(&format!("#strict;\n#allow(implicit_order, \"any five tracks will do\")\n{unordered}"), false).is_empty());
    assert_eq!(strict_diags(&format!("#strict;\n#warn(implicit_order);\n{unordered}"), false), [("implicit_order".to_string(), Warning)]);
    // a misspelled directive is caught
    let c = codes("#stirct;\nM.Track.where(.TrackId == 1).select(.Name)!;");
    assert_eq!(c, ["E0101"]);
}

#[test]
fn strict_errors_are_not_relaxed_by_allow_warnings() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let f = dir.join(format!("strict_{}.yql", std::process::id()));
    let run = |body: &str, args: &[&str]| {
        std::fs::write(&f, format!("#M = sqlite(\"{}\");\n#allow(unenforced_types, \"t\");\n{body}\n", chinook())).unwrap();
        std::process::Command::new(env!("CARGO_BIN_EXE_yqlc")).arg("-c").arg(&f).args(args).output().unwrap().status.code()
    };
    let unordered = "M.Track.where(.TrackId > 1).select(.Name).limit(5)!;";
    assert_eq!(run(unordered, &[]), Some(0));
    assert_eq!(run(unordered, &["--strict"]), Some(1));
    assert_eq!(run(unordered, &["--strict", "--allow-warnings"]), Some(1));
    // a warning (style) is relaxed as usual
    let magic = "M.Track.where(.Milliseconds > 300000).select(.Name)!;";
    assert_eq!(run(magic, &["--strict"]), Some(1));
    assert_eq!(run(magic, &["--strict", "--allow-warnings"]), Some(0));
    let _ = std::fs::remove_file(f);
}
