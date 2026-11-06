//! `-O2`: left join elimination, `.distinct()` removal and pruning of unused `let` columns. Each
//! rewrite must happen where it is provably safe, never elsewhere, and the rows must not change.
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use std::path::PathBuf;
use yqlc::{FsLoader, Options, compile};

fn chinook() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite").to_string()
}

/// The SQL of the last statement, and the `--explain-opt` notes, at `opt`.
fn comp(db: &str, body: &str, opt: u8) -> (String, Vec<String>) {
    let src = format!("#M = sqlite(\"{db}\");\n{body}\n");
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { opt_level: opt, explain_opt: true, ..Options::default() });
    let bad: Vec<_> = c.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).collect();
    assert!(bad.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let notes = c.diags.iter().map(|d| d.message.clone()).filter(|m| m.starts_with("removed `left_join") || m.starts_with("removed `.distinct") || m.starts_with("removed column")).collect();
    let sql = c.outputs[0].sql.lines().rfind(|l| !l.starts_with("--") && !l.is_empty()).unwrap().to_string();
    (sql, notes)
}

fn rows(db: &str, sql: &str, params: &[Value]) -> Vec<Vec<Value>> {
    let conn = Connection::open(db).unwrap();
    let mut st = conn.prepare(sql).unwrap_or_else(|e| panic!("bad SQL: {e}\n{sql}"));
    let n = st.column_count();
    let mut out: Vec<Vec<Value>> = st.query_map(params_from_iter(params.iter()), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap();
    // without `.order_by` the row order is not part of the result
    out.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    out
}

/// Compiles at -O0 and -O2, checks both give the same rows, and returns the -O2 SQL and notes.
fn o2(db: &str, body: &str) -> (String, Vec<String>) {
    let (s0, _) = comp(db, body, 0);
    let (s2, notes) = comp(db, body, 2);
    assert_eq!(rows(db, &s0, &[]), rows(db, &s2, &[]), "-O0 and -O2 differ:\n{s0}\n{s2}");
    (s2, notes)
}

fn temp_db(name: &str, ddl: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("o2_{name}_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(ddl).unwrap();
    p.display().to_string()
}

#[test]
fn left_joins_on_a_unique_key_with_unused_columns_are_removed() {
    let db = chinook();
    for body in [
        "M.Track.all_rows().left_join(M.Album).select(.Track.Name)!;",
        "M.Track.all_rows().left_join(M.Album, (t, a) => a.AlbumId == t.AlbumId).select((t, a) => t.Name)!;",
        "M.Track.left_join(M.Album).left_join(M.MediaType, (t, a, m) => t.MediaTypeId == m.MediaTypeId).where(.Track.Milliseconds > 300000).select(.Track.Name)!;",
        // also inside a `let`
        "let l = M.Track.all_rows().left_join(M.Album).select(.Track.TrackId, .Track.Name);\nl.where(.TrackId < 10).select(.Name)!;",
    ] {
        let (sql, notes) = o2(&db, body);
        assert!(!sql.contains("LEFT JOIN"), "{body}\n{sql}");
        assert!(notes.iter().any(|n| n.starts_with("removed `left_join")), "{body}: {notes:?}");
    }
}

#[test]
fn left_joins_that_matter_are_kept() {
    let db = chinook();
    for body in [
        // columns of the joined table are used: in the projection, a filter, the order, a later join
        "M.Track.all_rows().left_join(M.Album).select(.Track.Name, .Album.Title)!;",
        "M.Track.left_join(M.Album).where((.Album.Title ?? \"\") != \"x\").select(.Track.Name)!;",
        "M.Track.all_rows().left_join(M.Album).order_by(.Album.Title, .Track.TrackId).select(.Track.Name)!;",
        "M.Track.all_rows().left_join(M.Album).left_join(M.Artist, (t, a, r) => a.ArtistId == r.ArtistId).select(.Track.Name, .Artist.Name as artist)!;",
        // not a unique key: a track may match several genres by name
        "M.Track.all_rows().left_join(M.Genre, (t, g) => t.Name == g.Name).select((t, g) => t.Name)!;",
        // an inner join can remove rows
        "M.Track.all_rows().join(M.Album).select(.Track.Name)!;",
        // the key is only partly fixed
        "M.InvoiceLine.all_rows().left_join(M.Track, (l, t) => l.TrackId > t.TrackId).select((l, t) => l.InvoiceLineId)!;",
    ] {
        let (sql, notes) = o2(&db, body);
        assert!(sql.contains(" JOIN "), "{body}\n{sql}");
        assert!(!notes.iter().any(|n| n.starts_with("removed `left_join")), "{body}: {notes:?}");
    }
    // a column compared with another collation could match several rows of a BINARY unique key
    let db = temp_db(
        "collate",
        "CREATE TABLE L (id INTEGER PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE);
         CREATE TABLE R (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
         INSERT INTO L VALUES (1, 'a');
         INSERT INTO R VALUES (1, 'a'), (2, 'A');",
    );
    let (sql, _) = o2(&db, "M.L.all_rows().left_join(M.R, (l, r) => l.name == r.name).select((l, r) => l.id)!;");
    assert!(sql.contains("LEFT JOIN"), "{sql}");
    // with the unique column on the left, its own (BINARY) collation is used: at most one match
    let (sql, _) = o2(&db, "M.L.all_rows().left_join(M.R, (l, r) => r.name == l.name).select((l, r) => l.id)!;");
    assert!(!sql.contains("LEFT JOIN"), "{sql}");
}

#[test]
fn distinct_is_removed_only_over_unique_keys() {
    let db = chinook();
    for body in [
        "M.Track.all_rows().select(.TrackId, .Name).distinct()!;",
        "M.Track.all_rows().join(M.Album).select(.Track.TrackId, .Album.AlbumId, .Album.Title).distinct()!;",
        "M.Track.all_rows().left_join(M.Album).select(.Track.TrackId, .Album.AlbumId).distinct()!;",
    ] {
        let (sql, notes) = o2(&db, body);
        assert!(!sql.contains("DISTINCT"), "{body}\n{sql}");
        assert!(notes.iter().any(|n| n.starts_with("removed `.distinct")), "{body}: {notes:?}");
    }
    for body in [
        "M.Track.all_rows().select(.Name).distinct()!;",
        "M.Track.all_rows().join(M.Album).select(.Track.TrackId, .Album.Title).distinct()!;",
        "M.Track.all_rows().select(.TrackId + 0 as id).distinct()!;",
        "M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as n).distinct()!;",
    ] {
        let (sql, _) = o2(&db, body);
        assert!(sql.contains("DISTINCT"), "{body}\n{sql}");
    }
    // a unique key with NULLs does not make rows distinct
    let db = temp_db("nullkey", "CREATE TABLE U (code TEXT UNIQUE, v INTEGER NOT NULL); INSERT INTO U VALUES (NULL, 1), (NULL, 1), ('a', 2);");
    let (sql, _) = o2(&db, "M.U.all_rows().select(.code, .v).distinct()!;");
    assert!(sql.contains("DISTINCT"), "{sql}");
}

#[test]
fn unused_let_columns_are_pruned() {
    let db = chinook();
    let (sql, notes) = o2(&db, "let l = M.Track.all_rows().select(.TrackId, .Name, .Milliseconds);\nl.where(.Milliseconds > 300000).select(.Name)!;");
    assert!(sql.contains("WITH \"l\" AS (SELECT \"Track\".\"Name\", \"Track\".\"Milliseconds\" FROM"), "{sql}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    // columns read by a subquery, by another `let`, or by `.in(...)` stay
    let (sql, _) = o2(&db, "let a = M.Album.all_rows().select(.AlbumId, .Title, .ArtistId);\nlet b = a.where(.ArtistId == 1).select(.AlbumId);\nM.Track.where((.AlbumId ?? 0).in(b.all_rows().select(.AlbumId))).select(.Name)!;");
    assert!(sql.contains("\"ArtistId\""), "{sql}");
    // `.distinct()`, set operations and `let rec` depend on every column
    for body in [
        "let l = M.Track.all_rows().select(.AlbumId, .GenreId).distinct();\nl.all_rows().select(.AlbumId)!;",
        "let l = M.Album.all_rows().select(.AlbumId, .Title).union(M.Album.all_rows().select(.AlbumId, .Title));\nl.all_rows().select(.AlbumId)!;",
    ] {
        let (_, notes) = o2(&db, body);
        assert!(notes.is_empty(), "{body}: {notes:?}");
    }
    // a column read only by a correlated subquery stays
    let (sql, _) = o2(&db, "let l = M.Track.where(.TrackId < 50).select(.TrackId, .Name);\nM.Album.where(a => l.where(t => t.TrackId == a.AlbumId).exists()).select(.Title)!;");
    assert!(sql.contains("WITH \"l\" AS (SELECT \"Track\".\"TrackId\" FROM"), "{sql}");
}

#[test]
fn level_one_does_none_of_this() {
    let (sql, notes) = comp(&chinook(), "M.Track.all_rows().left_join(M.Album).select(.Track.TrackId, .Track.Name).distinct()!;", 1);
    assert!(sql.contains("LEFT JOIN") && sql.contains("DISTINCT"), "{sql}");
    assert!(notes.is_empty());
}

// ----- findings of the -O2 review ----------------------------------------------------------------

#[test]
fn collations_of_other_text_types_and_casts_keep_the_join() {
    // a NOCASE Uuid column on the left compares the BINARY key without case: two matches
    let db = temp_db(
        "uuid",
        "CREATE TABLE Customer (id UUID PRIMARY KEY NOT NULL, name TEXT NOT NULL);
         CREATE TABLE Orders (id INTEGER PRIMARY KEY, customer UUID NOT NULL COLLATE NOCASE REFERENCES Customer(id));
         INSERT INTO Customer VALUES ('a0000000-0000-0000-0000-000000000000', 'x'), ('A0000000-0000-0000-0000-000000000000', 'y');
         INSERT INTO Orders VALUES (1, 'a0000000-0000-0000-0000-000000000000');",
    );
    let (sql, _) = o2(&db, "M.Orders.all_rows().left_join(M.Customer).select(.Orders.id)!;");
    assert!(sql.contains("LEFT JOIN"), "{sql}");
    // a CAST keeps the column's collation
    let db = temp_db(
        "cast",
        "CREATE TABLE U (id INTEGER PRIMARY KEY, u UUID NOT NULL COLLATE NOCASE);
         INSERT INTO U VALUES (1, 'a0000000-0000-0000-0000-000000000000');
         CREATE TABLE S (id INTEGER PRIMARY KEY, s TEXT NOT NULL UNIQUE);
         INSERT INTO S VALUES (1, 'a0000000-0000-0000-0000-000000000000'), (2, 'A0000000-0000-0000-0000-000000000000');",
    );
    let (sql, _) = o2(&db, "M.U.all_rows().left_join(M.S, (l, r) => String(l.u) == r.s).select((l, r) => l.id)!;");
    assert!(sql.contains("LEFT JOIN"), "{sql}");
}

#[test]
fn text_keys_of_tables_with_collations_are_not_trusted() {
    for (name, ddl) in [
        ("pk", "CREATE TABLE P (k TEXT NOT NULL COLLATE NOCASE, v INTEGER NOT NULL, PRIMARY KEY (k COLLATE BINARY)); INSERT INTO P VALUES ('x', 1), ('X', 1);"),
        ("idx", "CREATE TABLE P (k TEXT NOT NULL COLLATE NOCASE, v INTEGER NOT NULL); CREATE UNIQUE INDEX pk ON P (k COLLATE BINARY); INSERT INTO P VALUES ('x', 1), ('X', 1);"),
    ] {
        let db = temp_db(name, &format!("{ddl} CREATE TABLE L (id INTEGER PRIMARY KEY, s TEXT NOT NULL); INSERT INTO L VALUES (1, 'x');"));
        let (sql, _) = o2(&db, "M.P.all_rows().select(.k, .v).distinct()!;");
        assert!(sql.contains("DISTINCT"), "{name}: {sql}");
        let (sql, _) = o2(&db, "M.L.all_rows().left_join(M.P, (l, p) => p.k == l.s).select((l, p) => l.id)!;");
        assert!(sql.contains("LEFT JOIN"), "{name}: {sql}");
    }
}

#[test]
fn unordered_limits_are_left_alone() {
    let db = chinook();
    for body in [
        "M.Track.all_rows().left_join(M.Album).select(.Track.GenreId).limit(5).offset(3000)!;",
        "let d = M.Track.all_rows().select(.TrackId, .Name, .GenreId).limit(5).offset(3000);\nd.all_rows().select(.GenreId)!;",
    ] {
        let (_, notes) = o2(&db, body);
        assert!(notes.is_empty(), "{body}: {notes:?}");
    }
    // with an order, the rows are determined and the rewrite is safe
    let (_, notes) = o2(&db, "M.Track.all_rows().left_join(M.Album).order_by(.Track.TrackId).select(.Track.GenreId).limit(5).offset(3000)!;");
    assert_eq!(notes.len(), 1, "{notes:?}");
}
