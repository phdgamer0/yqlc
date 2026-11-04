//! `yqlc connect`: writes a starter `.yql` file for an existing database, with the database
//! directive, one example query, and the introspected schema as a reference comment.
use crate::schema::{Schema, Table};
use crate::types::Base;
use std::path::{Component, Path, PathBuf};

/// The database handle name for a file: `chinook_sqlite.db` -> `ChinookSqlite`.
pub fn db_name(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut name: String = stem.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w[..1].to_ascii_uppercase() + &w[1..]).collect();
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        name.insert_str(0, "Db");
    }
    name
}

/// `to` as a path relative to the directory `from_dir`. Both must be absolute. When they share
/// nothing but the root, `to` is returned unchanged.
pub fn relative(to: &Path, from_dir: &Path) -> PathBuf {
    let a: Vec<Component> = to.components().collect();
    let b: Vec<Component> = from_dir.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if a.iter().take(common).all(|c| matches!(c, Component::RootDir | Component::Prefix(_))) {
        return to.to_path_buf();
    }
    let mut out = PathBuf::new();
    for _ in common..b.len() {
        out.push("..");
    }
    for c in &a[common..] {
        out.push(c);
    }
    if !out.starts_with("..") {
        out = Path::new(".").join(out);
    }
    out
}

/// Names that would end (or open) the surrounding block comment are defused.
fn in_comment(s: &str) -> String {
    s.replace("*/", "* /").replace("/*", "/ *")
}

fn is_ident(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn yql_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A table's columns as `.Name: type @pk @ref(Other.Col)` lines.
pub(crate) fn table_block(t: &Table, out: &mut String) {
    let kind = if t.is_view { "view" } else { "table" };
    out.push_str(&format!("{kind} {} {{\n", in_comment(&t.name)));
    let width = t.columns.iter().map(|c| c.name.chars().count()).max().unwrap_or(0);
    for c in &t.columns {
        let ty = match &c.ty.base {
            Base::Unmappable(d) => format!("<cannot be used: `{d}`>"),
            _ => c.ty.to_string(),
        };
        let mut attrs = String::new();
        if c.pk {
            attrs.push_str(" @pk");
        }
        if c.rowid_alias {
            attrs.push_str(" @auto");
        }
        if c.generated {
            attrs.push_str(" @generated");
        }
        else if c.has_default {
            attrs.push_str(" @default");
        }
        for fk in t.fks.iter().filter(|fk| fk.from.len() == 1 && fk.from[0] == c.name) {
            attrs.push_str(&format!(" @ref({}.{})", in_comment(&fk.table), fk.to.first().map(String::as_str).unwrap_or("?")));
        }
        if !c.pk && t.unique_keys.iter().any(|k| k.len() == 1 && k[0] == c.name) {
            attrs.push_str(" @unique");
        }
        let label = format!("{}:", c.name);
        out.push_str(&in_comment(&format!("    {label:<w$} {ty}{attrs},\n", w = width + 1)));
    }
    for fk in t.fks.iter().filter(|fk| fk.from.len() > 1) {
        out.push_str(&in_comment(&format!("    @ref(({}) -> {}({})),\n", fk.from.join(", "), fk.table, fk.to.join(", "))));
    }
    for idx in &t.indexes {
        let is_pk = t.columns.iter().filter(|c| c.pk).map(|c| &c.name).eq(idx.iter());
        if !is_pk {
            out.push_str(&in_comment(&format!("    @index({}),\n", idx.join(", "))));
        }
    }
    out.push_str("}\n");
}

/// The text of the starter file. `conn` is the connection string exactly as it should appear.
pub fn starter_file(db: &str, dialect: &str, conn: &str, schema: &Schema) -> String {
    let mut s = format!("#{db} = {dialect}({});\n\n", yql_string(conn));
    let first = schema.tables.iter().filter(|t| is_ident(&t.name)).find(|t| !t.is_view).or(schema.tables.iter().find(|t| is_ident(&t.name)));
    match first {
        Some(t) => {
            s.push_str("-- An example query; replace it with your own. `yqlc -c <this file>` prints the SQL.\n");
            s.push_str(&format!("{db}.{}.all_rows().all_cols().limit(10)!;\n", t.name));
        }
        None => s.push_str("-- The database has no tables yet.\n"),
    }
    s.push_str(&format!(
        "\n/* Schema of `{db}`, written by `yqlc connect` for reference.\n   yqlc reads the live schema on every compile, so this comment is never used and may go stale.\n   `T?` is nullable, `@pk` primary key, `@auto` filled in on insert, `@default` has a default.\n\n"
    ));
    for (i, t) in schema.tables.iter().enumerate() {
        if i > 0 {
            s.push('\n');
        }
        table_block(t, &mut s);
    }
    s.push_str("*/\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_paths() {
        assert_eq!(db_name(Path::new("test_db/Chinook_Sqlite.sqlite")), "ChinookSqlite");
        assert_eq!(db_name(Path::new("app-data.db")), "AppData");
        assert_eq!(db_name(Path::new("2024.db")), "Db2024");
        assert_eq!(relative(Path::new("/a/b/x.db"), Path::new("/a/c")), PathBuf::from("../b/x.db"));
        assert_eq!(relative(Path::new("/a/x.db"), Path::new("/a")), PathBuf::from("./x.db"));
        assert_eq!(relative(Path::new("/a/x.db"), Path::new("/b")), PathBuf::from("/a/x.db"));
        assert_eq!(yql_string(r#"a"b\c"#), r#""a\"b\\c""#);
    }
}
