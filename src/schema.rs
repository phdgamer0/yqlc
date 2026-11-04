use crate::types::{Ty, map_sqlite_type};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub ty: Ty,
    pub decl: String,
    pub pk: bool,
    /// The column has a DEFAULT, so an insert may leave it out.
    pub has_default: bool,
    /// A generated column (`GENERATED ALWAYS AS …`): it can be read but never written.
    pub generated: bool,
    /// `INTEGER PRIMARY KEY` in SQLite: an alias for the rowid, filled in automatically.
    pub rowid_alias: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ForeignKey {
    pub from: Vec<String>,
    pub table: String,
    pub to: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub fks: Vec<ForeignKey>,
    /// Column lists of every index (including the primary key).
    pub indexes: Vec<Vec<String>>,
    /// Column lists that are unique: the primary key and every unique index or constraint.
    pub unique_keys: Vec<Vec<String>>,
    /// A view: it can be read but not written.
    pub is_view: bool,
    /// A `let` (CTE) of the program, not a table of the database.
    pub is_cte: bool,
}

impl Table {
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schema {
    pub tables: Vec<Table>,
}

impl Schema {
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|t| t.name == name)
    }
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Reads the schema of a SQLite database. The file is opened read-only; it is never created
/// or modified by the compiler.
pub fn introspect_sqlite(path: &Path) -> Result<Schema, String> {
    introspect_conn(&open_read_only(path)?)
}

/// How long one impact count may run before it is abandoned (reported as an `info`).
pub const COUNT_TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs a counting query on a SQLite file opened read-only, so nothing can be modified. A count
/// that takes longer than [`COUNT_TIME_LIMIT`] is interrupted.
pub fn count_sqlite(path: &Path, sql: &str) -> Result<i64, String> {
    let mut conn = open_read_only(path)?;
    let deadline = std::time::Instant::now() + COUNT_TIME_LIMIT;
    conn.progress_handler(10_000, Some(move || std::time::Instant::now() > deadline)).map_err(|e| e.to_string())?;
    conn.query_row(sql, [], |r| r.get::<_, i64>(0)).map_err(|e| match e {
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::OperationInterrupted => {
            format!("counting took longer than {} seconds and was stopped", COUNT_TIME_LIMIT.as_secs())
        }
        e => e.to_string(),
    })
}

/// Opens a SQLite file without ever modifying anything on disk. When the database has no
/// pending write-ahead log, it is opened as `immutable`, so SQLite does not even create the
/// `-shm` / `-wal` files that WAL-mode databases otherwise get next to them. When a `-wal` file
/// already exists it holds committed data, so the file is opened normally (read-only) to see it.
fn open_read_only(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("file `{}` does not exist", path.display()));
    }
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if Path::new(&wal).exists() {
        return Connection::open_with_flags(path, flags).map_err(|e| e.to_string());
    }
    let abs = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let uri = format!("file:{}?mode=ro&immutable=1", uri_path(&abs.to_string_lossy()));
    Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI).map_err(|e| e.to_string())
}

/// Percent-encodes a path for a `file:` URI (everything but unreserved characters and `/`).
fn uri_path(p: &str) -> String {
    let mut out = String::new();
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        }
        else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn introspect_conn(conn: &Connection) -> Result<Schema, String> {
    let err = |e: rusqlite::Error| e.to_string();
    let mut names: Vec<(String, bool)> = Vec::new();
    {
        let mut st = conn
            .prepare("SELECT name, type = 'view' FROM sqlite_schema WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name")
            .map_err(err)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))).map_err(err)?;
        for r in rows {
            names.push(r.map_err(err)?);
        }
    }
    let mut tables = Vec::new();
    for (name, is_view) in names {
        let q = quote_ident(&name);
        let mut columns = Vec::new();
        let mut pk_count = 0;
        {
            // table_xinfo also lists generated columns (hidden = 2 or 3); hidden = 1 marks
            // virtual-table internals, which are not real columns
            let mut st = conn.prepare(&format!("PRAGMA table_xinfo({q})")).map_err(err)?;
            let rows = st
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, i64>(3)? != 0,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)? > 0,
                        r.get::<_, i64>(6)?,
                    ))
                })
                .map_err(err)?;
            for r in rows {
                let (cname, decl, notnull, dflt, pk, hidden) = r.map_err(err)?;
                let has_default = dflt.is_some();
                let dflt_is_null = dflt.as_deref().is_some_and(|d| d.trim().eq_ignore_ascii_case("NULL"));
                if hidden == 1 {
                    continue;
                }
                pk_count += usize::from(pk);
                let generated = hidden == 2 || hidden == 3;
                // `NOT NULL DEFAULT NULL` has a default in name only: inserting it fails
                let has_default = has_default && !(notnull && dflt_is_null);
                columns.push(Column { name: cname, ty: Ty { base: map_sqlite_type(&decl), nullable: !notnull }, decl, pk, has_default, generated, rowid_alias: false });
            }
        }
        // `INTEGER PRIMARY KEY` is an alias for the rowid: it can never be NULL, even without
        // NOT NULL, and an insert may leave it out. (Not for views or WITHOUT ROWID tables, where
        // it is an ordinary column; those are rare and treated conservatively as non-aliases.)
        if pk_count == 1 && !is_view {
            for c in &mut columns {
                // `INTEGER PRIMARY KEY DESC` (as a column constraint) is a documented exception:
                // it is an ordinary column that accepts NULL, not a rowid alias.
                if c.pk && c.decl.trim().eq_ignore_ascii_case("INTEGER") && !without_rowid(conn, &name)? && !pk_desc_constraint(conn, &name)? {
                    c.ty.nullable = false;
                    c.rowid_alias = true;
                }
            }
        }
        let mut fks: Vec<ForeignKey> = Vec::new();
        {
            let mut st = conn.prepare(&format!("PRAGMA foreign_key_list({q})")).map_err(err)?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?)))
                .map_err(err)?;
            let mut last_id = None;
            for r in rows {
                let (id, table, from, to) = r.map_err(err)?;
                if last_id != Some(id) {
                    fks.push(ForeignKey { from: Vec::new(), table, to: Vec::new() });
                    last_id = Some(id);
                }
                let fk = fks.last_mut().expect("pushed above");
                fk.from.push(from);
                fk.to.push(to.unwrap_or_default());
            }
        }
        let mut indexes: Vec<Vec<String>> = Vec::new();
        let mut unique_keys: Vec<Vec<String>> = Vec::new();
        let pk_cols: Vec<String> = columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
        if !pk_cols.is_empty() {
            indexes.push(pk_cols.clone());
            unique_keys.push(pk_cols);
        }
        {
            let mut st = conn.prepare(&format!("PRAGMA index_list({q})")).map_err(err)?;
            let idx: Vec<(String, bool, bool)> = st
                .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0, r.get::<_, i64>(4)? != 0)))
                .map_err(err)?
                .collect::<Result<_, _>>()
                .map_err(err)?;
            for (idx_name, unique, partial) in idx {
                let mut st = conn.prepare(&format!("PRAGMA index_info({})", quote_ident(&idx_name))).map_err(err)?;
                let cols: Vec<Option<String>> = st.query_map([], |r| r.get::<_, Option<String>>(2)).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
                // expression indexes have NULL column names; they cannot serve plain column filters
                if cols.iter().all(|c| c.is_some()) {
                    let cols: Vec<String> = cols.into_iter().flatten().collect();
                    // a partial unique index is only unique for some rows, so it is no conflict target
                    if unique && !partial && !unique_keys.contains(&cols) {
                        unique_keys.push(cols.clone());
                    }
                    indexes.push(cols);
                }
            }
        }
        tables.push(Table { name, columns, fks, indexes, unique_keys, is_view, is_cte: false });
    }
    Ok(Schema { tables })
}

/// Whether the table uses the column-constraint form `PRIMARY KEY DESC`. (The table-constraint
/// form `PRIMARY KEY (id DESC)` is a real rowid alias.) Conservative: text inside comments or
/// strings may cause a false positive, which only makes the column count as non-alias.
fn pk_desc_constraint(conn: &Connection, table: &str) -> Result<bool, String> {
    let sql: Option<String> = conn
        .query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let words: Vec<String> = sql.unwrap_or_default().to_ascii_uppercase().split(|c: char| !c.is_ascii_alphanumeric() && c != '(').filter(|w| !w.is_empty()).map(str::to_string).collect();
    Ok(words.windows(3).any(|w| w[0] == "PRIMARY" && w[1] == "KEY" && w[2] == "DESC"))
}

/// Whether a table was declared `WITHOUT ROWID` (then `INTEGER PRIMARY KEY` is not a rowid alias).
fn without_rowid(conn: &Connection, table: &str) -> Result<bool, String> {
    let sql: Option<String> = conn
        .query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let sql = sql.unwrap_or_default().to_ascii_uppercase();
    let tail = sql.rsplit(')').next().unwrap_or("");
    Ok(tail.split(|c: char| !c.is_ascii_alphanumeric()).collect::<Vec<_>>().windows(2).any(|w| w == ["WITHOUT", "ROWID"]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Base;

    #[test]
    fn chinook_track() {
        let s = introspect_sqlite(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite"))).unwrap();
        let t = s.table("Track").unwrap();
        assert_eq!(t.column("TrackId").unwrap().ty, Ty::new(Base::I64));
        assert_eq!(t.column("Name").unwrap().ty, Ty::new(Base::Str(Some(200))));
        assert_eq!(t.column("Composer").unwrap().ty, Ty::nullable(Base::Str(Some(220))));
        assert_eq!(t.column("UnitPrice").unwrap().ty, Ty::new(Base::Decimal));
        assert!(t.fks.iter().any(|f| f.table == "Album" && f.from == ["AlbumId"]));
        assert!(t.indexes.contains(&vec!["AlbumId".to_string()]));
        assert!(s.table("sqlite_sequence").is_none());
    }

    #[test]
    fn missing_file_is_error_and_not_created() {
        let p = Path::new("/nonexistent/dir/x.sqlite");
        assert!(introspect_sqlite(p).is_err());
        assert!(!p.exists());
    }

    #[test]
    fn integer_primary_key_is_not_null() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, x TEXT, \"we\"\"ird\" INT NOT NULL, g INTEGER GENERATED ALWAYS AS (id * 2));").unwrap();
        let s = introspect_conn(&c).unwrap();
        let t = s.table("t").unwrap();
        assert!(!t.column("id").unwrap().ty.nullable);
        assert!(t.column("x").unwrap().ty.nullable);
        assert!(t.column("we\"ird").is_some());
        assert!(t.column("g").is_some(), "generated columns are introspected");
        assert!(t.column("g").unwrap().generated);
        assert!(t.column("id").unwrap().rowid_alias);
        assert!(!t.column("x").unwrap().has_default);
    }
}

#[cfg(test)]
mod dml_tests {
    use super::*;

    #[test]
    fn primary_key_desc_and_default_null() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE d (id INTEGER PRIMARY KEY DESC, v TEXT);
             CREATE TABLE e (id INTEGER, v TEXT, PRIMARY KEY (id DESC));
             CREATE TABLE n (id INTEGER PRIMARY KEY, x INT NOT NULL DEFAULT NULL, y INT DEFAULT NULL);",
        )
        .unwrap();
        let s = introspect_conn(&c).unwrap();
        let d = s.table("d").unwrap().column("id").unwrap();
        assert!(!d.rowid_alias && d.ty.nullable, "INTEGER PRIMARY KEY DESC is an ordinary nullable column");
        assert!(s.table("e").unwrap().column("id").unwrap().rowid_alias);
        let n = s.table("n").unwrap();
        assert!(!n.column("x").unwrap().has_default);
        assert!(n.column("y").unwrap().has_default);
    }

    #[test]
    fn read_only_opening_leaves_no_files_behind() {
        let dir = std::env::temp_dir().join(format!("yqlc_wal_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("w ?#%.db");
        let _ = std::fs::remove_file(&p);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch("PRAGMA journal_mode=wal; CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);").unwrap();
        }
        let before: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(introspect_sqlite(&p).unwrap().table("t").is_some());
        assert_eq!(count_sqlite(&p, "SELECT COUNT(*) FROM t").unwrap(), 1);
        let after: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(before, after);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_unique_keys_views_and_without_rowid() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE u (id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, n INT NOT NULL DEFAULT 0, a INT, b INT, UNIQUE(a, b));
             CREATE UNIQUE INDEX part ON u(n) WHERE n > 0;
             CREATE TABLE w (k INTEGER PRIMARY KEY, v TEXT) WITHOUT ROWID;
             CREATE VIEW vu AS SELECT id FROM u;",
        )
        .unwrap();
        let s = introspect_conn(&c).unwrap();
        let u = s.table("u").unwrap();
        assert!(u.column("n").unwrap().has_default);
        assert!(u.unique_keys.contains(&vec!["email".to_string()]));
        assert!(u.unique_keys.contains(&vec!["a".to_string(), "b".to_string()]));
        assert!(!u.unique_keys.contains(&vec!["n".to_string()]), "partial unique indexes are not conflict targets");
        assert!(!s.table("w").unwrap().column("k").unwrap().rowid_alias);
        assert!(s.table("vu").unwrap().is_view);
        assert!(!u.is_view);
    }
}
