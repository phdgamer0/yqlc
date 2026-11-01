use crate::types::{Ty, map_sqlite_type};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub ty: Ty,
    pub decl: String,
    pub pk: bool,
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
    if !path.is_file() {
        return Err(format!("file `{}` does not exist", path.display()));
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
    introspect_conn(&conn)
}

pub fn introspect_conn(conn: &Connection) -> Result<Schema, String> {
    let err = |e: rusqlite::Error| e.to_string();
    let mut names: Vec<String> = Vec::new();
    {
        let mut st = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name")
            .map_err(err)?;
        let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        for r in rows {
            names.push(r.map_err(err)?);
        }
    }
    let mut tables = Vec::new();
    for name in names {
        let q = quote_ident(&name);
        let mut columns = Vec::new();
        let mut pk_count = 0;
        {
            // table_xinfo also lists generated columns (hidden = 2 or 3); hidden = 1 marks
            // virtual-table internals, which are not real columns
            let mut st = conn.prepare(&format!("PRAGMA table_xinfo({q})")).map_err(err)?;
            let rows = st
                .query_map([], |r| {
                    Ok((r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default(), r.get::<_, i64>(3)? != 0, r.get::<_, i64>(5)? > 0, r.get::<_, i64>(6)?))
                })
                .map_err(err)?;
            for r in rows {
                let (cname, decl, notnull, pk, hidden) = r.map_err(err)?;
                if hidden == 1 {
                    continue;
                }
                pk_count += usize::from(pk);
                columns.push(Column { name: cname, ty: Ty { base: map_sqlite_type(&decl), nullable: !notnull }, decl, pk });
            }
        }
        // `INTEGER PRIMARY KEY` is an alias for the rowid and can never be NULL, even without NOT NULL.
        if pk_count == 1 {
            for c in &mut columns {
                if c.pk && c.decl.trim().eq_ignore_ascii_case("INTEGER") {
                    c.ty.nullable = false;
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
        let pk_cols: Vec<String> = columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
        if !pk_cols.is_empty() {
            indexes.push(pk_cols);
        }
        {
            let mut st = conn.prepare(&format!("PRAGMA index_list({q})")).map_err(err)?;
            let idx_names: Vec<String> = st.query_map([], |r| r.get::<_, String>(1)).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
            for idx in idx_names {
                let mut st = conn.prepare(&format!("PRAGMA index_info({})", quote_ident(&idx))).map_err(err)?;
                let cols: Vec<Option<String>> = st.query_map([], |r| r.get::<_, Option<String>>(2)).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
                // expression indexes have NULL column names; they cannot serve plain column filters
                if cols.iter().all(|c| c.is_some()) {
                    indexes.push(cols.into_iter().flatten().collect());
                }
            }
        }
        tables.push(Table { name, columns, fks, indexes });
    }
    Ok(Schema { tables })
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
    }
}
