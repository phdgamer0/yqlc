//! The PostgreSQL schema reader. The snapshot tests need no server. The live tests run when
//! `YQLC_PG_URL` names a server whose user may create databases (CI starts one): they load the
//! fixtures into fresh databases and compare what the reader builds with the committed snapshots.
use yqlc::ast::{TriggerEvent, TriggerTiming};
use yqlc::pg;
use yqlc::schema::Schema;
use yqlc::types::Base;

fn fixture(name: &str) -> Schema {
    pg::load_snapshot(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
}

#[test]
fn chinook_model() {
    let s = fixture("chinook_pg.schema.json");
    assert_eq!(s.tables.len(), 11);
    let t = s.table("track").unwrap();
    let col = |n: &str| t.column(n).unwrap();
    assert_eq!((col("track_id").ty.base.clone(), col("track_id").ty.nullable, col("track_id").pk), (Base::I32, false, true));
    assert_eq!(col("name").ty.base, Base::Str(Some(200)));
    assert_eq!((col("composer").ty.base.clone(), col("composer").ty.nullable), (Base::Str(Some(220)), true));
    assert_eq!(col("unit_price").ty.base, Base::Decimal);
    assert_eq!(s.table("invoice").unwrap().column("invoice_date").unwrap().ty.base, Base::DateTime);
    // the server enforces every type, so nothing is read through a run-time check
    assert!(t.columns.iter().all(|c| c.type_checked && c.format_checked && c.length_checked));
    assert_eq!(t.unique_keys, [vec!["track_id".to_string()]]);
    let fk = t.fks.iter().find(|f| f.table == "album").unwrap();
    assert_eq!((fk.from.clone(), fk.to.clone(), fk.follows_deletes), (vec!["album_id".to_string()], vec!["album_id".to_string()], false));
    assert!(t.indexes.contains(&vec!["album_id".to_string()]));
    assert_eq!(s.table("playlist_track").unwrap().unique_keys, [vec!["playlist_id".to_string(), "track_id".to_string()]]);
}

#[test]
fn features_model() {
    let s = fixture("pg_features.schema.json");
    let a = s.table("author").unwrap();
    let col = |n: &str| a.column(n).unwrap();
    // identity: BY DEFAULT may be written, ALWAYS may not
    assert_eq!((col("id").has_default, col("id").generated, col("id").pk), (true, false, true));
    assert_eq!((col("serial_no").has_default, col("serial_no").generated), (true, true));
    assert!(col("name_len").generated);
    assert_eq!(col("mood").ty.base, Base::Enum(vec!["happy".into(), "ok".into(), "sad".into()]));
    assert!(col("mood").has_default && !col("name").has_default);
    for (name, base) in [("rating", Base::Decimal), ("active", Base::Bool), ("token", Base::Uuid), ("extra", Base::Json), ("photo", Base::Bytes), ("seen_at", Base::DateTime), ("wakes", Base::Time), ("score", Base::F64), ("born", Base::Date), ("seen_tz", Base::DateTimeTz)] {
        assert_eq!(col(name).ty.base, base, "{name}");
    }
    for name in ["initials", "tags"] {
        assert!(matches!(col(name).ty.base, Base::Unmappable(_)), "{name}");
    }
    assert!(a.unique_keys.contains(&vec!["email".to_string()]) && a.unique_keys.contains(&vec!["name".to_string(), "born".to_string()]));

    let b = s.table("book").unwrap();
    assert_eq!(b.column("no").unwrap().ty.base, Base::I32);
    assert!(b.column("author_id").unwrap().pk && b.column("no").unwrap().pk && !b.column("title").unwrap().pk);
    // an index on an expression or on some rows makes no column unique
    assert_eq!(b.unique_keys, [vec!["author_id".to_string(), "no".to_string()]]);
    assert_eq!(b.index_names.len(), 4);
    assert!(b.indexes.contains(&vec!["title".to_string()]) && !b.indexes.contains(&vec!["editor_id".to_string()]));
    assert_eq!(b.fks.iter().map(|f| (f.from[0].as_str(), f.follows_deletes)).collect::<Vec<_>>(), [("author_id", true), ("editor_id", false)]);
    let trig: Vec<_> = b.triggers.iter().map(|t| (t.name.as_str(), t.timing, t.event, t.of.len())).collect();
    assert_eq!(trig, [("book_touch", TriggerTiming::Before, TriggerEvent::Insert, 0), ("book_touch", TriggerTiming::Before, TriggerEvent::Update, 2)]);
    assert_eq!(a.triggers.iter().map(|t| (t.timing, t.event)).collect::<Vec<_>>(), [(TriggerTiming::After, TriggerEvent::Delete)]);

    // what looks like a key or a reference, but is not one for the rows a query reads
    let odd = s.table("Odd Name").unwrap();
    assert_eq!(odd.unique_keys, [vec!["id".to_string()]], "a deferrable key and an index under another collation are not keys");
    assert!(odd.fks.is_empty(), "a table of another schema, and a NOT VALID foreign key");
    assert_eq!(odd.column("label").unwrap().collation, "PG:ci");
    assert_eq!(odd.column("feeling").unwrap().ty.base, Base::Enum(vec!["calm".into()]));
    assert_eq!(s.table("odd_view").unwrap().view_reads, ["Odd Name"]);
    let parent = s.table("parent").unwrap();
    assert!(parent.unique_keys.is_empty() && parent.fks.is_empty() && !parent.column("id").unwrap().pk, "its rows include the children's");
    assert!(s.table("other.author").is_none() && s.tables.iter().filter(|t| t.name == "author").count() == 1);

    let v = s.table("author_books").unwrap();
    assert!(v.is_view && v.view_reads == ["author", "book"]);
    assert_eq!(v.triggers.iter().map(|t| (t.timing, t.event)).collect::<Vec<_>>(), [(TriggerTiming::InsteadOf, TriggerEvent::Insert)]);
    assert_eq!(v.column("books").unwrap().ty.base, Base::I64);
}

/// Loads a SQL file into a fresh database of the test server, and reads its schema.
#[cfg(feature = "postgres")]
fn live(db: &str, sql_file: &str, snap_file: &str) -> Option<Schema> {
    let url = std::env::var("YQLC_PG_URL").ok()?;
    let sql = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(sql_file)).unwrap();
    // the Chinook script creates and connects to its own database; here the test chooses it
    let sql: String = sql.lines().filter(|l| !l.starts_with("\\c ") && !l.contains(" DATABASE ")).collect::<Vec<_>>().join("\n");
    let mut admin = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    // one statement per call: neither may run inside a transaction
    admin.batch_execute(&format!("drop database if exists {db}")).unwrap();
    admin.batch_execute(&format!("create database {db}")).unwrap();
    let db_url = format!("{}/{db}", url.rsplit_once('/').unwrap().0);
    postgres::Client::connect(&db_url, postgres::NoTls).unwrap().batch_execute(&sql).unwrap();
    let mut snap = pg::pull(&db_url).unwrap();
    // the same schema gives the same file on every server, but for the server's version
    snap["server_version"] = 0.into();
    let mut want: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(snap_file)).unwrap()).unwrap();
    want["server_version"] = 0.into();
    assert_eq!(snap, want, "{db}: the snapshot differs from the committed one");
    snap["server_version"] = pg::MIN_VERSION.into();
    Some(pg::schema_from_snapshot(&snap).unwrap())
}

#[cfg(feature = "postgres")]
#[test]
fn live_server_gives_the_committed_snapshots() {
    for (db, sql, snap) in [("yqlc_chinook", "test_db/Chinook_PostgreSql.sql", "chinook_pg.schema.json"), ("yqlc_features", "tests/fixtures/pg_features.sql", "pg_features.schema.json")] {
        match live(db, sql, snap) {
            Some(s) => assert_eq!(s, fixture(snap), "{db}"),
            None => eprintln!("skipped: YQLC_PG_URL is not set"),
        }
    }
}
