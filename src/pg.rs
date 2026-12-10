//! PostgreSQL schemas (docs/SPEC.md §32). The catalog is read once into a JSON snapshot
//! (`yqlc schema pull`), and the schema model is built from the snapshot, so a compile needs no
//! server. Reading a live server needs the `postgres` feature.
use crate::ast::{TriggerEvent, TriggerTiming};
use crate::schema::{Column, ForeignKey, Schema, Table, Trigger};
use crate::types::{Base, Ty};
use serde_json::Value;

/// The oldest server version the queries and the generated SQL are written for.
pub const MIN_VERSION: i64 = 160000;
/// The format of the snapshot file; a file with another number is refused.
const FORMAT: i64 = 1;

/// Maps the text `format_type()` gives for a column to a YQL type. `kind` is `pg_type.typtype`.
/// Enums are resolved by the caller. `character(n)` is not mapped: it pads with spaces and
/// compares ignoring them, which a `String<N>` does not.
pub fn map_pg_type(decl: &str, kind: &str) -> Base {
    if kind != "b" {
        return Base::Unmappable(decl.to_string());
    }
    let (head, arg) = match decl.find('(') {
        Some(i) => (decl[..i].trim(), decl[i + 1..].split(')').next().unwrap_or("")),
        None => (decl.trim(), ""),
    };
    // `time(3) without time zone`: the words after the precision belong to the name
    let tail = decl.rfind(')').map(|i| decl[i + 1..].trim()).unwrap_or("");
    let name = if tail.is_empty() { head.to_string() } else { format!("{head} {tail}") };
    match name.as_str() {
        "smallint" | "integer" => Base::I32,
        "bigint" => Base::I64,
        "real" | "double precision" => Base::F64,
        "numeric" => Base::Decimal,
        "boolean" => Base::Bool,
        "character varying" => Base::Str(arg.trim().parse().ok()),
        "text" => Base::Str(None),
        "date" => Base::Date,
        "time without time zone" => Base::Time,
        "timestamp without time zone" => Base::DateTime,
        "timestamp with time zone" => Base::DateTimeTz,
        "bytea" => Base::Bytes,
        "uuid" => Base::Uuid,
        // (`json` keeps the text as written and has no equality; `Json` values compare)
        "jsonb" => Base::Json,
        _ => Base::Unmappable(decl.to_string()),
    }
}

fn strs(v: &Value) -> Option<Vec<String>> {
    v.as_array()?.iter().map(|x| x.as_str().map(str::to_string)).collect()
}

fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v[key].as_str().ok_or_else(|| format!("the schema snapshot has no `{key}` where one is expected"))
}

fn list<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    v[key].as_array().ok_or_else(|| format!("the schema snapshot has no list `{key}`"))
}

/// Builds the schema model from a snapshot (what `pull` returns, or the text of a snapshot file
/// parsed as JSON). The server enforces every column's type, so columns count as checked.
pub fn schema_from_snapshot(snap: &Value) -> Result<Schema, String> {
    if snap["yqlc_schema"].as_i64() != Some(FORMAT) || snap["dialect"].as_str() != Some("postgres") {
        return Err("not a PostgreSQL schema snapshot of this yqlc version; write a new one with `yqlc schema pull`".to_string());
    }
    let version = snap["server_version"].as_i64().unwrap_or(0);
    if version < MIN_VERSION {
        return Err(format!("the snapshot is of PostgreSQL {}, and yqlc needs {} or newer", version / 10000, MIN_VERSION / 10000));
    }
    let mut enums: Vec<(String, Vec<String>)> = Vec::new();
    for e in list(snap, "enums")? {
        let mut labels = strs(&e["labels"]).unwrap_or_default();
        labels.sort();
        labels.dedup();
        enums.push((text(e, "name")?.to_string(), labels));
    }
    let mut tables: Vec<Table> = Vec::new();
    for t in list(snap, "tables")? {
        let mut columns = Vec::new();
        for c in list(t, "columns")? {
            let decl = text(c, "type")?.to_string();
            let base = match text(c, "typtype")? {
                "e" => enums.iter().find(|(name, _)| Some(name.as_str()) == c["enum"].as_str()).map(|(_, l)| Base::Enum(l.clone())).unwrap_or_else(|| Base::Unmappable(decl.clone())),
                kind => map_pg_type(&decl, kind),
            };
            let identity = c["identity"].as_str().unwrap_or("");
            columns.push(Column {
                name: text(c, "name")?.to_string(),
                ty: Ty { base, nullable: c["not_null"].as_bool() != Some(true) },
                decl,
                pk: false,
                has_default: !c["default"].is_null() || !identity.is_empty(),
                // `GENERATED ALWAYS AS IDENTITY` refuses a written value, like a generated column
                generated: c["generated"].as_str().is_some_and(|g| !g.is_empty()) || identity == "a",
                rowid_alias: false,
                format_checked: true,
                length_checked: true,
                type_checked: true,
                // only a nondeterministic collation is in the snapshot: under it, equal is not
                // "the same bytes", so nothing may reason about the column as if it were
                collation: c["collation"].as_str().map_or("BINARY".to_string(), |n| format!("PG:{n}")),
                range: None,
            });
        }
        let kind = text(t, "kind")?;
        tables.push(Table { name: text(t, "name")?.to_string(), columns, is_view: matches!(kind, "v" | "m"), ..Table::default() });
    }
    let find = |tables: &mut Vec<Table>, v: &Value| -> Option<usize> {
        let name = v["table"].as_str()?;
        tables.iter().position(|t| t.name == name)
    };
    // a table with inheritance children: reading it also reads their rows, which its keys and
    // foreign keys do not cover
    let parents: Vec<String> = list(snap, "tables")?.iter().filter(|t| t["has_children"].as_bool() != Some(false)).filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
    let names: Vec<String> = tables.iter().map(|t| t.name.clone()).collect();
    for k in list(snap, "constraints")? {
        let Some(i) = find(&mut tables, k) else { continue };
        if parents.contains(&tables[i].name) {
            continue;
        }
        let cols = strs(&k["cols"]).unwrap_or_default();
        match text(k, "kind")? {
            // a deferrable key may be violated inside a transaction
            "p" | "u" if k["deferrable"].as_bool() != Some(false) => {}
            "p" | "u" => {
                if k["kind"] == "p" {
                    for c in tables[i].columns.iter_mut().filter(|c| cols.contains(&c.name)) {
                        c.pk = true;
                    }
                }
                if !tables[i].unique_keys.contains(&cols) {
                    tables[i].unique_keys.push(cols);
                }
            }
            "f" => {
                let (Some(table), Some(to)) = (k["ref_table"].as_str(), strs(&k["ref_cols"])) else { continue };
                // NOT VALID: old rows were never checked. A table of another schema is not the
                // table of that name here.
                if k["validated"].as_bool() != Some(true) || k["ref_same_schema"].as_bool() != Some(true) || !names.iter().any(|n| n == table) {
                    continue;
                }
                // CASCADE, SET NULL, SET DEFAULT
                let follows_deletes = matches!(k["on_delete"].as_str(), Some("c" | "n" | "d"));
                tables[i].fks.push(ForeignKey { from: cols, table: table.to_string(), to, follows_deletes });
            }
            _ => {}
        }
    }
    for x in list(snap, "indexes")? {
        let Some(i) = find(&mut tables, x) else { continue };
        tables[i].index_names.push(text(x, "name")?.to_string());
        // an index on an expression, or on some of the rows, says nothing about whole columns
        let Some(cols) = strs(&x["cols"]) else { continue };
        if x["partial"].as_bool() != Some(false) {
            continue;
        }
        // unique under another collation than the columns' own is not unique for their `=`
        let sound = x["immediate"].as_bool() == Some(true) && x["column_collations"].as_bool() == Some(true) && !parents.contains(&tables[i].name);
        if x["unique"].as_bool() == Some(true) && sound && !tables[i].unique_keys.contains(&cols) {
            tables[i].unique_keys.push(cols.clone());
        }
        tables[i].indexes.push(cols);
    }
    for g in list(snap, "triggers")? {
        let Some(i) = find(&mut tables, g) else { continue };
        // pg_trigger.tgtype: 2 BEFORE, 4 INSERT, 8 DELETE, 16 UPDATE, 64 INSTEAD OF
        let bits = g["type"].as_i64().unwrap_or(0);
        let timing = if bits & 64 != 0 {
            TriggerTiming::InsteadOf
        }
        else if bits & 2 != 0 {
            TriggerTiming::Before
        }
        else {
            TriggerTiming::After
        };
        for (bit, event) in [(4, TriggerEvent::Insert), (16, TriggerEvent::Update), (8, TriggerEvent::Delete)] {
            if bits & bit != 0 {
                let of = if event == TriggerEvent::Update { strs(&g["cols"]).unwrap_or_default() } else { Vec::new() };
                tables[i].triggers.push(Trigger { name: text(g, "name")?.to_string(), timing, event, of });
            }
        }
    }
    // what the server recorded that each view depends on
    for (t, src) in tables.iter_mut().zip(list(snap, "tables")?) {
        t.view_reads = strs(&src["reads"]).unwrap_or_default();
    }
    Ok(Schema { tables })
}

/// Reads a snapshot file.
pub fn load_snapshot(path: &std::path::Path) -> Result<Schema, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read the schema snapshot `{}`: {e}", path.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("`{}` is not a schema snapshot: {e}", path.display()))?;
    schema_from_snapshot(&v)
}

/// The catalog queries. Each returns one JSON value, so the snapshot is what the server said.
/// Only the `public` schema is read.
#[cfg(feature = "postgres")]
const QUERIES: &[(&str, &str)] = &[
    (
        "tables",
        "select coalesce(json_agg(t order by t.name), '[]')::text from (
           select c.relname as name, c.relkind::text as kind,
                  c.relkind <> 'p' and exists (select 1 from pg_inherits h where h.inhparent = c.oid) as has_children,
                  (select coalesce(json_agg(distinct r.relname), '[]')
                     from pg_rewrite w join pg_depend d on d.classid = 'pg_rewrite'::regclass and d.objid = w.oid and d.refclassid = 'pg_class'::regclass
                     join pg_class r on r.oid = d.refobjid
                    where w.ev_class = c.oid and r.oid <> c.oid and r.relnamespace = c.relnamespace and r.relkind in ('r', 'p', 'v', 'm')) as reads,
                  (select coalesce(json_agg(json_build_object(
                       'name', a.attname, 'type', format_type(a.atttypid, a.atttypmod), 'typtype', ty.typtype::text,
                       'enum', case when ty.typtype = 'e' then tn.nspname || '.' || ty.typname end,
                       'not_null', a.attnotnull, 'default', pg_get_expr(d.adbin, d.adrelid),
                       'identity', a.attidentity::text, 'generated', a.attgenerated::text,
                       'collation', case when co.collisdeterministic = false then co.collname end) order by a.attnum), '[]')
                     from pg_attribute a join pg_type ty on ty.oid = a.atttypid join pg_namespace tn on tn.oid = ty.typnamespace
                     left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum
                     left join pg_collation co on co.oid = a.attcollation
                    where a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped) as columns
             from pg_class c
            where c.relnamespace = 'public'::regnamespace and c.relkind in ('r', 'p', 'v', 'm') and not c.relispartition) t",
    ),
    (
        "constraints",
        "select coalesce(json_agg(t order by t.table, t.name), '[]')::text from (
           select r.relname as table, k.conname as name, k.contype::text as kind,
                  (select coalesce(json_agg(a.attname order by x.ord), '[]') from unnest(k.conkey) with ordinality x(num, ord)
                     join pg_attribute a on a.attrelid = k.conrelid and a.attnum = x.num) as cols,
                  f.relname as ref_table, f.relnamespace = k.connamespace as ref_same_schema,
                  k.condeferrable as deferrable, k.convalidated as validated,
                  (select coalesce(json_agg(a.attname order by x.ord), '[]') from unnest(k.confkey) with ordinality x(num, ord)
                     join pg_attribute a on a.attrelid = k.confrelid and a.attnum = x.num) as ref_cols,
                  k.confdeltype::text as on_delete, pg_get_constraintdef(k.oid) as def
             from pg_constraint k join pg_class r on r.oid = k.conrelid left join pg_class f on f.oid = k.confrelid
            where k.connamespace = 'public'::regnamespace and k.contype in ('p', 'u', 'f', 'c') and k.conparentid = 0) t",
    ),
    (
        "indexes",
        "select coalesce(json_agg(t order by t.table, t.name), '[]')::text from (
           select r.relname as table, i.relname as name, x.indisunique as unique, x.indpred is not null as partial,
                  x.indimmediate as immediate,
                  not exists (select 1 from unnest(x.indkey::int2[], x.indcollation::oid[]) with ordinality k(num, coll, ord)
                                join pg_attribute a on a.attrelid = x.indrelid and a.attnum = k.num
                               where k.ord <= x.indnkeyatts and a.attcollation <> k.coll) as column_collations,
                  (select coalesce(json_agg(a.attname order by k.ord), '[]') from unnest(x.indkey::int2[]) with ordinality k(num, ord)
                     left join pg_attribute a on a.attrelid = x.indrelid and a.attnum = k.num and k.num > 0
                    where k.ord <= x.indnkeyatts) as cols
             from pg_index x join pg_class i on i.oid = x.indexrelid join pg_class r on r.oid = x.indrelid
            where r.relnamespace = 'public'::regnamespace and x.indisvalid and x.indisready and x.indislive) t",
    ),
    (
        "triggers",
        "select coalesce(json_agg(t order by t.table, t.name), '[]')::text from (
           select r.relname as table, g.tgname as name, g.tgtype::int as type,
                  (select coalesce(json_agg(a.attname order by k.ord), '[]') from unnest(g.tgattr::int2[]) with ordinality k(num, ord)
                     join pg_attribute a on a.attrelid = g.tgrelid and a.attnum = k.num) as cols
             from pg_trigger g join pg_class r on r.oid = g.tgrelid
            where not g.tgisinternal and r.relnamespace = 'public'::regnamespace) t",
    ),
    (
        "enums",
        "select coalesce(json_agg(t order by t.name), '[]')::text from (
           select n.nspname || '.' || t.typname as name,
                  (select json_agg(e.enumlabel order by e.enumsortorder) from pg_enum e where e.enumtypid = t.oid) as labels
             from pg_type t join pg_namespace n on n.oid = t.typnamespace where t.typtype = 'e') t",
    ),
];

/// Connects with TLS when the server offers it (certificates are checked against the usual
/// roots, plus the file named by `PGSSLROOTCERT`).
#[cfg(feature = "postgres")]
fn connect(url: &str) -> Result<postgres::Client, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = std::env::var_os("PGSSLROOTCERT") {
        use rustls::pki_types::{CertificateDer, pem::PemObject};
        let certs = CertificateDer::pem_file_iter(&path).map_err(|e| format!("cannot read PGSSLROOTCERT: {e}"))?;
        for c in certs {
            roots.add(c.map_err(|e| format!("cannot read PGSSLROOTCERT: {e}"))?).map_err(|e| format!("PGSSLROOTCERT: {e}"))?;
        }
    }
    // ring needs no C build tools beyond a compiler; its successor (aws-lc) needs cmake
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let cfg = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut config: postgres::Config = url.parse().map_err(|e| format!("not a PostgreSQL connection string: {e}"))?;
    if config.get_connect_timeout().is_none() {
        config.connect_timeout(std::time::Duration::from_secs(10));
    }
    config.connect(tokio_postgres_rustls::MakeRustlsConnect::new(cfg)).map_err(|e| format!("cannot connect to PostgreSQL: {}", why(&e)))
}

/// The driver's message, with the server's own text when there is one (neither holds the password).
#[cfg(feature = "postgres")]
fn why(e: &postgres::Error) -> String {
    match e.as_db_error() {
        Some(d) => d.message().to_string(),
        None => match std::error::Error::source(e) {
            Some(cause) => format!("{e}: {cause}"),
            None => e.to_string(),
        },
    }
}

/// Reads the catalog of a live server into a snapshot, in one read-only transaction.
#[cfg(feature = "postgres")]
pub fn pull(url: &str) -> Result<Value, String> {
    let mut client = connect(url)?;
    let mut tx = client.build_transaction().read_only(true).isolation_level(postgres::IsolationLevel::RepeatableRead).start().map_err(|e| why(&e))?;
    let one = |tx: &mut postgres::Transaction, sql: &str| -> Result<String, String> { tx.query_one(sql, &[]).and_then(|r| r.try_get::<_, String>(0)).map_err(|e| format!("cannot read the catalog: {}", why(&e))) };
    let version: i64 = one(&mut tx, "select current_setting('server_version_num')")?.parse().map_err(|_| "the server did not report its version".to_string())?;
    if version < MIN_VERSION {
        return Err(format!("the server is PostgreSQL {}, and yqlc needs {} or newer", version / 10000, MIN_VERSION / 10000));
    }
    let mut snap = serde_json::Map::new();
    snap.insert("yqlc_schema".into(), FORMAT.into());
    snap.insert("dialect".into(), "postgres".into());
    snap.insert("server_version".into(), version.into());
    for (key, sql) in QUERIES {
        let v: Value = serde_json::from_str(&one(&mut tx, sql)?).map_err(|e| format!("cannot read the catalog ({key}): {e}"))?;
        snap.insert((*key).into(), v);
    }
    Ok(Value::Object(snap))
}

#[cfg(not(feature = "postgres"))]
pub fn pull(_url: &str) -> Result<Value, String> {
    Err("this yqlc was built without the `postgres` feature, so it cannot connect to a server".to_string())
}

/// The schema for `postgres("…")`: a server (`postgres://…`, or `env:VAR` naming a variable that
/// holds the URL), or else the path of a snapshot file, relative to the .yql file.
pub fn load(base_dir: &std::path::Path, conn: &str) -> Result<Schema, String> {
    if let Some(var) = conn.strip_prefix("env:") {
        let url = std::env::var(var).map_err(|_| format!("the environment variable `{var}` is not set"))?;
        return schema_from_snapshot(&pull(&url)?);
    }
    if !is_snapshot_path(conn) {
        return schema_from_snapshot(&pull(conn)?);
    }
    load_snapshot(&base_dir.join(conn))
}

/// Whether the string of a `postgres("…")` directive names a snapshot file, not a server.
pub fn is_snapshot_path(conn: &str) -> bool {
    !(conn.starts_with("env:") || conn.starts_with("postgres://") || conn.starts_with("postgresql://"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types() {
        assert_eq!(map_pg_type("integer", "b"), Base::I32);
        assert_eq!(map_pg_type("bigint", "b"), Base::I64);
        assert_eq!(map_pg_type("numeric(10,2)", "b"), Base::Decimal);
        assert_eq!(map_pg_type("character varying(200)", "b"), Base::Str(Some(200)));
        assert_eq!(map_pg_type("character varying", "b"), Base::Str(None));
        assert_eq!(map_pg_type("time(3) without time zone", "b"), Base::Time);
        assert_eq!(map_pg_type("timestamp without time zone", "b"), Base::DateTime);
        assert_eq!(map_pg_type("jsonb", "b"), Base::Json);
        assert_eq!(map_pg_type("timestamp(3) with time zone", "b"), Base::DateTimeTz);
        for other in ["json", "character(5)", "integer[]", "time with time zone", "money"] {
            assert_eq!(map_pg_type(other, "b"), Base::Unmappable(other.to_string()));
        }
        // a domain or a composite type, whatever its name says
        assert_eq!(map_pg_type("integer", "d"), Base::Unmappable("integer".to_string()));
    }

    #[test]
    fn refuses_other_snapshots() {
        assert!(schema_from_snapshot(&serde_json::json!({ "yqlc_schema": 2, "dialect": "postgres" })).is_err());
        let old = serde_json::json!({ "yqlc_schema": 1, "dialect": "postgres", "server_version": 150004 });
        assert!(schema_from_snapshot(&old).unwrap_err().contains("PostgreSQL 15"));
    }
}
