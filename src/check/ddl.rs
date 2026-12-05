//! Schema changes (docs/SPEC.md §10): `create table`, `.add_column(...)`, `.rename_column(...)`,
//! `.drop_column(...)`, `.add_index(...)`, `.drop()` and `.truncate()`.
//!
//! Each change is checked against the schema model. When it is fired, the model is updated, so
//! later statements see the new shape (and earlier ones never do).
use super::query::Dml;
use super::*;
use crate::schema::{Column, ForeignKey};

const COLUMN_ATTRS: &[&str] = &["pk", "auto", "unique", "ref", "on_delete", "on_update", "check"];
const TABLE_ATTRS: &[&str] = &["pk", "unique", "index", "check", "strict"];
const FK_ACTIONS: &[&str] = &["cascade", "restrict", "set_null", "set_default", "no_action"];

/// A name the tokenizer reads as one identifier, so `.Name` can refer to it.
fn is_identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_alphabetic() || c == '_') && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The model's foreign key for a `@ref` on column `from`.
fn foreign_key(from: &str) -> impl Fn(&ForeignRef) -> ForeignKey + '_ {
    move |r| ForeignKey { from: vec![from.to_string()], table: r.table.clone(), to: vec![r.column.clone()], follows_deletes: matches!(r.on_delete, Some(FkAction::Cascade | FkAction::SetNull | FkAction::SetDefault)) }
}

impl Dml {
    pub(super) fn ddl_verb(d: &Ddl) -> &'static str {
        match d {
            Ddl::CreateTable(_) => "create table",
            Ddl::AddColumn { .. } => "add_column",
            Ddl::RenameColumn { .. } => "rename_column",
            Ddl::RenameTable { .. } => "rename",
            Ddl::DropColumn { .. } => "drop_column",
            Ddl::AddIndex { .. } => "add_index",
            Ddl::Drop { .. } | Ddl::DropView { .. } => "drop",
            Ddl::Truncate { .. } => "truncate",
            Ddl::CreateView { temp: false, .. } => "let view",
            Ddl::CreateView { .. } => "let temp",
            Ddl::CreateTrigger(_) => "let trigger",
            Ddl::DropTrigger { .. } => "drop",
        }
    }
}

/// A column definition being checked: its spec and where it was written.
struct Checked<'p> {
    spec: ColumnSpec,
    def: &'p ColumnDef,
}

impl<'p, 'l> Checker<'p, 'l> {
    /// The tables of a database in the schema model (None if it could not be loaded).
    fn model(&self, db: &str) -> Option<&HashMap<String, Rc<Table>>> {
        self.dbs.get(db).and_then(|e| e.tables.as_ref())
    }

    /// A table of the model, matched like SQLite matches names: ignoring ASCII case.
    fn model_table_ci(&self, db: &str, name: &str) -> Option<Rc<Table>> {
        self.model(db)?.values().find(|t| t.name.eq_ignore_ascii_case(name)).cloned()
    }

    /// `Db.create table Name { … }`, fired.
    pub(super) fn create_table(&mut self, ct: &'p CreateTable) -> Option<(String, StmtKind, bool)> {
        let r = self.create_table_inner(ct);
        if r.is_none()
            && let ExprKind::Name(d) = &ct.db.kind
        {
            self.failed_tables.push((d.name.clone(), ct.name.name.clone()));
        }
        r
    }

    fn create_table_inner(&mut self, ct: &'p CreateTable) -> Option<(String, StmtKind, bool)> {
        let db = match self.expr(&ct.db, None) {
            Val::Db(db) => db,
            Val::Error => return None,
            _ => {
                self.emit(Diagnostic::error("E0312", "`create table` needs a database").primary(ct.db.span.clone(), "not a database").help("write `Music.create table Name { … }`"));
                return None;
            }
        };
        if !self.ddl_allowed(&ct.head_span) {
            return None;
        }
        let name = &ct.name.name;
        let mut ok = true;
        if let Some(existing) = self.model_table_ci(&db, name) {
            let what = if existing.is_view { "a view" } else { "a table" };
            let mut d = Diagnostic::error("E0346", format!("`{db}` already has {what} named `{}`", existing.name)).primary(ct.name.span.clone(), "this name is taken");
            if existing.name != *name {
                d = d.note("SQLite table names ignore letter case");
            }
            self.emit(d.help("choose another name; to change the existing table, use `.add_column(...)`, `.rename_column(...)` or `.drop_column(...)`"));
            ok = false;
        }
        else if let Some(l) = self.ctes.keys().find(|k| k.eq_ignore_ascii_case(name)) {
            // in SQL the `let` (a CTE) would hide the table
            self.emit(Diagnostic::error("E0346", format!("`{l}` is already the name of a `let`")).primary(ct.name.span.clone(), "this name is taken").note("SQLite table names ignore letter case"));
            ok = false;
        }
        if name.to_ascii_lowercase().starts_with("sqlite_") {
            self.emit(Diagnostic::error("E0347", "names starting with `sqlite_` are reserved").primary(ct.name.span.clone(), "reserved by SQLite"));
            ok = false;
        }
        if ct.columns.is_empty() {
            self.emit(Diagnostic::error("E0347", "a table needs at least one column").primary(ct.head_span.clone(), "no columns"));
            return None;
        }
        // first the columns themselves, then the references, which may point at this table
        let mut cols: Vec<Checked<'p>> = Vec::new();
        for def in &ct.columns {
            if let Some(prev) = cols.iter().find(|c| c.spec.name.eq_ignore_ascii_case(&def.name.name)) {
                self.emit(
                    Diagnostic::error("E0346", format!("the column `{}` is defined twice", def.name.name))
                        .primary(def.name.span.clone(), "second definition")
                        .secondary(prev.def.name.span.clone(), "first definition")
                        .note("SQLite column names ignore letter case"),
                );
                ok = false;
                continue;
            }
            match self.column_spec(&db, def, false) {
                Some(spec) => cols.push(Checked { spec, def }),
                None => ok = false,
            }
        }
        // table attributes
        let mut strict = false;
        let mut pk: Vec<String> = Vec::new();
        let mut uniques: Vec<Vec<String>> = Vec::new();
        let mut indexes: Vec<(String, Vec<String>)> = Vec::new();
        // where each key or index was written, for duplicate errors
        let mut key_spans: Vec<(Vec<String>, &str, Span)> = Vec::new();
        let mut pk_attr: Option<Span> = None;
        for a in &ct.attrs {
            let n = a.name.name.as_str();
            if !TABLE_ATTRS.contains(&n) {
                let mut d = Diagnostic::error("E0347", format!("unknown table attribute `@{n}`")).primary(a.name.span.clone(), "not a table attribute");
                if COLUMN_ATTRS.contains(&n) {
                    d = d.note(format!("`@{n}` is a column attribute; write it after the column's type"));
                }
                else if let Some(s) = did_you_mean(n, TABLE_ATTRS.iter().copied()) {
                    d = d.suggest(format!("did you mean `@{s}`?"), a.name.span.clone(), s, Applicability::MaybeIncorrect);
                }
                self.emit(d.note("table attributes are `@pk(a, b)`, `@unique(a, b)`, `@index(a, b)`, `@check(cond)` and `@strict`"));
                ok = false;
                continue;
            }
            // checks need every column: below
            if n == "check" {
                continue;
            }
            if n == "strict" {
                if !a.args.is_empty() {
                    self.emit(Diagnostic::error("E0347", "`@strict` takes no arguments").primary(a.span.clone(), "remove the arguments"));
                    ok = false;
                }
                strict = true;
                continue;
            }
            let names: Vec<&ColumnDef> = ct.columns.iter().collect();
            let Some(list) = self.attr_columns(a, &names) else {
                ok = false;
                continue;
            };
            match n {
                "pk" => {
                    if let Some(prev) = &pk_attr {
                        self.emit(Diagnostic::error("E0347", "the table has two primary keys").primary(a.span.clone(), "second `@pk`").secondary(prev.clone(), "first `@pk`"));
                        ok = false;
                    }
                    pk_attr = Some(a.span.clone());
                    pk = list;
                }
                "unique" => {
                    key_spans.push((list.clone(), "`@unique(...)`", a.span.clone()));
                    uniques.push(list);
                }
                _ => {
                    let chosen: Vec<String> = indexes.iter().map(|(n, _)| n.clone()).collect();
                    let iname = self.fresh_index_name(&db, index_name(name, &list), &chosen);
                    key_spans.push((list.clone(), "`@index(...)`", a.span.clone()));
                    indexes.push((iname, list));
                }
            }
        }
        // the primary key: one `@pk` column, or `@pk(a, b)`
        let pk_cols: Vec<&Checked> = cols.iter().filter(|c| c.spec.pk).collect();
        if pk_cols.len() > 1 {
            let mut d = Diagnostic::error("E0347", "a table has one primary key").primary(pk_cols[1].def.span.clone(), "second `@pk` column").secondary(pk_cols[0].def.span.clone(), "first `@pk` column");
            let all: Vec<&str> = pk_cols.iter().map(|c| c.spec.name.as_str()).collect();
            d = d.help(format!("for a key made of several columns, remove `@pk` from the columns and add `@pk({})` after them", all.join(", ")));
            self.emit(d);
            ok = false;
        }
        if !pk.is_empty() && !pk_cols.is_empty() {
            self.emit(Diagnostic::error("E0347", "the table has two primary keys").primary(pk_attr.clone().expect("set with pk"), "`@pk(...)` here").secondary(pk_cols[0].def.span.clone(), "and `@pk` on this column"));
            ok = false;
        }
        for c in &mut cols {
            if pk.contains(&c.spec.name) {
                if c.spec.ty.nullable {
                    self.emit(Diagnostic::error("E0347", format!("primary-key column `{}` cannot be NULL", c.spec.name)).primary(c.def.ty.span.clone(), "nullable").help("remove the `?`"));
                    ok = false;
                }
                c.spec.pk = true;
            }
        }
        let single_pk = cols.iter().filter(|c| c.spec.pk).count() == 1;
        for c in &cols {
            if c.spec.auto && !single_pk {
                self.emit(Diagnostic::error("E0347", "`@auto` needs a primary key of one column").primary(c.def.span.clone(), "part of a composite key"));
                ok = false;
            }
        }
        // duplicate keys and indexes say the same thing twice
        let mut keys: Vec<(Vec<String>, &str, Span)> = Vec::new();
        let pk_list: Vec<String> = cols.iter().filter(|c| c.spec.pk).map(|c| c.spec.name.clone()).collect();
        if !pk_list.is_empty() {
            let at = pk_attr.clone().or_else(|| cols.iter().find(|c| c.spec.pk).map(|c| c.def.span.clone())).unwrap_or(ct.head_span.clone());
            keys.push((pk_list, "the primary key", at));
        }
        for c in cols.iter().filter(|c| c.spec.unique) {
            keys.push((vec![c.spec.name.clone()], "a `@unique` column", c.def.span.clone()));
        }
        keys.extend(key_spans);
        for i in 1..keys.len() {
            if let Some(j) = (0..i).find(|&j| keys[j].0 == keys[i].0) {
                self.emit(
                    Diagnostic::error("E0346", format!("({}) is indexed twice", keys[i].0.join(", ")))
                        .primary(keys[i].2.clone(), format!("{} covers the same columns as {}", keys[i].1, keys[j].1))
                        .secondary(keys[j].2.clone(), keys[j].1.to_string())
                        .note("a primary key and every unique column already have an index"),
                );
                ok = false;
                break;
            }
        }
        // references, now that every column of this table is known
        let mut specs: Vec<ColumnSpec> = cols.iter().map(|c| c.spec.clone()).collect();
        let this = self.table_from_specs(name, &specs, &pk, &uniques, &indexes, &[]);
        let mut table_checks: Vec<TExpr> = Vec::new();
        for a in ct.attrs.iter().filter(|a| a.name.name == "check") {
            match self.check_attr(&db, &this, a, None) {
                Some(t) => table_checks.push(t),
                None => ok = false,
            }
        }
        for (i, c) in cols.iter().enumerate() {
            match self.column_ref(&db, c.def, &c.spec, Some(&this)) {
                Ok(r) => specs[i].refs = r,
                Err(()) => ok = false,
            }
        }
        if !ok {
            return None;
        }
        let pk = if pk_attr.is_some() { pk } else { Vec::new() };
        if strict {
            for c in &mut specs {
                c.strict = true;
            }
        }
        let spec = TableSpec { name: name.clone(), columns: specs, pk, uniques, indexes, checks: table_checks, strict };
        // a default that a check of the table rejects
        let model = self.table_from_specs(name, &spec.columns, &spec.pk, &spec.uniques, &spec.indexes, &spec.checks);
        for (c, def) in spec.columns.iter().zip(&ct.columns) {
            if !self.default_passes(&model, c, def) {
                return None;
            }
        }
        self.failed_tables.retain(|(d, t)| !(*d == db && t == name));
        self.emptied.retain(|(d, t)| !(*d == db && t == name));
        self.apply_ddl(&db, &Ddl::CreateTable(spec.clone()));
        Some((db, StmtKind::Ddl(Ddl::CreateTable(spec)), false))
    }

    /// `base`, or `base_2`, `base_3` … if the name is taken. Index names share one namespace with
    /// tables and other indexes in a SQLite database.
    fn fresh_index_name(&self, db: &str, base: String, also: &[String]) -> String {
        let taken = |n: &str| {
            also.iter().any(|x| x.eq_ignore_ascii_case(n)) || self.model(db).is_some_and(|m| m.values().any(|t| t.name.eq_ignore_ascii_case(n) || t.index_names.iter().any(|x| x.eq_ignore_ascii_case(n))))
        };
        if !taken(&base) {
            return base;
        }
        (2..).map(|i| format!("{base}_{i}")).find(|n| !taken(n)).expect("an unbounded range has a free name")
    }

    /// After a change to `table` that removes or renames something: views and `let`s that read
    /// the table (directly or through other views and `let`s) were checked against the old shape.
    fn invalidate(&mut self, db: &str, table: &str, at: &Span, what: &str) {
        let key = |n: &str| (db.to_string(), n.to_string());
        loop {
            let stale = &self.stale;
            let reads = |tables: &[String]| tables.iter().any(|t| t == table || stale.contains_key(&key(t)));
            let mut more: Vec<String> = self.model(db).map(|m| m.values().filter(|t| t.is_view && !stale.contains_key(&key(&t.name)) && reads(&t.view_reads)).map(|t| t.name.clone()).collect()).unwrap_or_default();
            more.extend(self.ctes.iter().filter(|(n, c)| c.db == db && !stale.contains_key(&key(n)) && reads(&c.select.tables())).map(|(n, _)| n.clone()));
            if more.is_empty() {
                return;
            }
            for n in more {
                self.stale.insert(key(&n), (at.clone(), what.to_string()));
            }
        }
    }

    /// "Unknown table / column" errors about a name a schema change removed get a note saying so.
    pub(super) fn note_history(&mut self) {
        if self.history.is_empty() {
            return;
        }
        for i in 0..self.diags.len() {
            if !matches!(self.diags[i].code_str().as_str(), "E0201" | "E0202") {
                continue;
            }
            let Some(sp) = self.diags[i].primary_span() else { continue };
            let written = self.text(&sp).trim_start_matches('.').to_string();
            if let Some((_, _, at, what)) = self.history.iter().rev().find(|(_, n, _, _)| *n == written) {
                let d = self.diags[i].clone().secondary(at.clone(), format!("`{written}` was {what}"));
                self.diags[i] = d;
            }
        }
    }

    /// Schema changes are statements of the script, not exported fns.
    pub(super) fn ddl_allowed(&mut self, span: &Span) -> bool {
        if self.exporting {
            self.emit(
                Diagnostic::error("E0349", "a schema change cannot be an exported fn")
                    .primary(span.clone(), "a schema change")
                    .note("exported fns are prepared statements that the application runs many times; a schema change runs once")
                    .help("fire it as a statement of the script instead"),
            );
            return false;
        }
        true
    }

    /// The column names an attribute lists: `@index(a, b)`.
    fn attr_columns(&mut self, a: &'p Attr, cols: &[&ColumnDef]) -> Option<Vec<String>> {
        if a.args.is_empty() {
            self.emit(Diagnostic::error("E0308", format!("`@{}(...)` needs at least one column", a.name.name)).primary(a.span.clone(), "no columns"));
            return None;
        }
        let mut out: Vec<String> = Vec::new();
        for e in &a.args {
            let ExprKind::Name(id) = &e.kind else {
                self.emit(Diagnostic::error("E0347", "expected a column name").primary(e.span.clone(), "not a column of this table").help("list columns by name, e.g. `@index(name, owner_id)`"));
                return None;
            };
            let Some(c) = cols.iter().find(|c| c.name.name == id.name) else {
                let mut d = Diagnostic::error("E0202", format!("this table has no column `{}`", id.name)).primary(id.span.clone(), "unknown column");
                if let Some(s) = did_you_mean(&id.name, cols.iter().map(|c| c.name.name.as_str())) {
                    d = d.suggest(format!("did you mean `{s}`?"), id.span.clone(), s, certainty(&id.name, s));
                }
                self.emit(d);
                return None;
            };
            if out.contains(&c.name.name) {
                self.emit(Diagnostic::error("E0346", format!("`{}` is listed twice", id.name)).primary(id.span.clone(), "listed again"));
                return None;
            }
            out.push(c.name.name.clone());
        }
        Some(out)
    }

    /// Checks one column definition, apart from `@ref`. `adding` is `.add_column(...)` on an
    /// existing table, which SQLite restricts.
    fn column_spec(&mut self, db: &str, def: &'p ColumnDef, adding: bool) -> Option<ColumnSpec> {
        let mut ok = true;
        let ty = match self.resolve_type(&def.ty) {
            Some(PType::Value(t)) => t,
            Some(PType::Query { .. } | PType::Record(_)) => {
                self.emit(Diagnostic::error("E0347", "a column holds values, not queries").primary(def.ty.span.clone(), "a query type"));
                return None;
            }
            None => return None,
        };
        if self.dialect(db) == Some(Dialect::Sqlite) && ty.base == Base::I32 {
            let at = def.ty.path[0].span.clone();
            self.emit(
                Diagnostic::error("E0347", "SQLite has no 32-bit integer columns")
                    .primary(at.clone(), "`i32`")
                    .note("SQLite stores every integer as 64 bits, so the column would read back as `i64`")
                    .suggest("use `i64`", at, "i64", Applicability::MachineApplicable),
            );
            ok = false;
        }
        if self.dialect(db) == Some(Dialect::Sqlite) && ty.base == Base::DateTimeTz {
            self.emit(
                Diagnostic::error("E0603", "`DateTimeTz` needs PostgreSQL")
                    .primary(def.ty.span.clone(), "this table is in a SQLite database")
                    .note("SQLite has no type for a moment in time; a `DateTime` there is a date and a time without a zone"),
            );
            ok = false;
        }
        if ty.base == Base::Str(Some(0)) {
            self.emit(Diagnostic::error("E0347", "a `String<0>` column can only hold empty strings").primary(def.ty.span.clone(), "length 0"));
            ok = false;
        }
        if ty.base == Base::F64 {
            self.lint_float_money(&def.name.name, def.name.span.clone(), "the column holds", Some(def.ty.span.clone()));
        }
        let mut spec = ColumnSpec { name: def.name.name.clone(), ty: ty.clone(), pk: false, auto: false, unique: false, default: None, refs: None, checks: Vec::new(), strict: false };
        let mut seen: Vec<&str> = Vec::new();
        for a in &def.attrs {
            let n = a.name.name.as_str();
            if !COLUMN_ATTRS.contains(&n) {
                let mut d = Diagnostic::error("E0347", format!("unknown column attribute `@{n}`")).primary(a.name.span.clone(), "not a column attribute");
                if TABLE_ATTRS.contains(&n) {
                    d = d.note(format!("`@{n}(...)` is a table attribute; write it after the columns, e.g. `@{n}({})`", def.name.name));
                }
                else if let Some(s) = did_you_mean(n, COLUMN_ATTRS.iter().copied()) {
                    d = d.suggest(format!("did you mean `@{s}`?"), a.name.span.clone(), s, Applicability::MaybeIncorrect);
                }
                self.emit(d.note("column attributes are `@pk`, `@auto`, `@unique`, `@ref(Db.Table.Col)`, `@on_delete(...)`, `@on_update(...)` and `@check(cond)`"));
                ok = false;
                continue;
            }
            if seen.contains(&n) && n != "check" {
                self.emit(Diagnostic::error("E0347", format!("`@{n}` is given twice")).primary(a.span.clone(), "repeated"));
                ok = false;
                continue;
            }
            seen.push(n);
            if n == "check" {
                continue;
            }
            let takes_args = matches!(n, "ref" | "on_delete" | "on_update");
            if !takes_args && !a.args.is_empty() {
                let mut d = Diagnostic::error("E0308", format!("`@{n}` takes no arguments")).primary(a.span.clone(), "remove the arguments");
                if n != "auto" {
                    d = d.note(format!("for a key over several columns, write `@{n}(a, b)` after the columns"));
                }
                self.emit(d);
                ok = false;
                continue;
            }
            if takes_args && a.args.len() != 1 {
                self.emit(Diagnostic::error("E0308", format!("`@{n}(...)` takes one argument")).primary(a.span.clone(), format!("{} given", a.args.len())));
                ok = false;
                continue;
            }
            match n {
                "pk" => spec.pk = true,
                "auto" => spec.auto = true,
                "unique" => spec.unique = true,
                _ => {}
            }
        }
        let attr_span = |name: &str| def.attrs.iter().find(|a| a.name.name == name).map(|a| a.span.clone());
        if spec.pk && ty.nullable {
            self.emit(Diagnostic::error("E0347", format!("primary-key column `{}` cannot be NULL", spec.name)).primary(def.ty.span.clone(), "nullable").help("remove the `?`"));
            ok = false;
        }
        if spec.auto {
            if !spec.pk || ty.base != Base::I64 {
                self.emit(
                    Diagnostic::error("E0347", "`@auto` is for an `i64` primary key")
                        .primary(attr_span("auto").expect("seen"), "not an `i64 @pk` column")
                        .note("`id: i64 @pk @auto` is filled in by the database on insert"),
                );
                ok = false;
            }
            if let Some(d) = &def.default {
                self.emit(Diagnostic::error("E0347", "an `@auto` column cannot have a default").primary(d.span.clone(), "the database fills it in"));
                ok = false;
            }
        }
        if spec.pk && spec.unique {
            self.emit(Diagnostic::error("E0347", "a primary key is already unique").primary(attr_span("unique").expect("seen"), "redundant").suggest("remove `@unique`", attr_span("unique").expect("seen"), "", Applicability::MaybeIncorrect));
            ok = false;
        }
        if adding {
            for (attr, why) in [("pk", "a primary key"), ("unique", "a unique column")] {
                if let Some(s) = attr_span(attr) {
                    self.emit(
                        Diagnostic::error("E0347", format!("SQLite cannot add {why} to an existing table"))
                            .primary(s, "not allowed in `.add_column(...)`")
                            .help("create a new table with the column, and copy the rows into it"),
                    );
                    ok = false;
                }
            }
        }
        // the default
        if let Some(e) = &def.default {
            match self.default_value(e, &spec, adding) {
                Some(v) => spec.default = Some(v),
                None => ok = false,
            }
        }
        if ok {
            let this = Table::default();
            for a in def.attrs.iter().filter(|a| a.name.name == "check") {
                match self.check_attr(db, &this, a, Some(&spec)) {
                    Some(t) => spec.checks.push(t),
                    None => ok = false,
                }
            }
        }
        if adding && !ty.nullable && spec.default.is_none() {
            self.emit(
                Diagnostic::error("E0347", "a new NOT NULL column needs a default")
                    .primary(def.span.clone(), "no value for the existing rows")
                    .help("give it a default with `= value`, or make it nullable with `?`"),
            );
            ok = false;
        }
        ok.then_some(spec)
    }

    /// `= value` of a column: a constant of the column's type, or `now()` / `today()`.
    fn default_value(&mut self, e: &'p Expr, spec: &ColumnSpec, adding: bool) -> Option<DefaultValue> {
        if let ExprKind::Call { name, args } = &e.kind
            && matches!(name.name.as_str(), "now" | "today")
        {
            if !args.is_empty() {
                self.emit(Diagnostic::error("E0308", format!("`{}()` takes no arguments", name.name)).primary(e.span.clone(), "remove the arguments"));
                return None;
            }
            let (want, value) = if name.name == "now" { (Base::DateTime, DefaultValue::CurrentTimestamp) } else { (Base::Date, DefaultValue::CurrentDate) };
            if spec.ty.base != want {
                self.emit(Diagnostic::error("E0301", format!("`{}()` is `{want}`, but `{}` is `{}`", name.name, spec.name, spec.ty)).primary(e.span.clone(), format!("this is `{want}`")));
                return None;
            }
            if adding {
                self.emit(
                    Diagnostic::error("E0347", format!("SQLite cannot add a column with a `{}()` default to an existing table", name.name))
                        .primary(e.span.clone(), "not a constant")
                        .help("add the column as nullable without a default, then fill it with an update"),
                );
                return None;
            }
            return Some(value);
        }
        if matches!(e.kind, ExprKind::Null) {
            if !spec.ty.nullable {
                self.emit(Diagnostic::error("E0302", format!("`{}` cannot be NULL", spec.name)).primary(e.span.clone(), format!("the column is `{}`", spec.ty)));
                return None;
            }
            return Some(DefaultValue::Value(texpr(TKind::Null, spec.ty.clone(), e.span.clone())));
        }
        let mut t = self.scalar(e, None)?;
        if t.ty.is_error() {
            return None;
        }
        // `"a" ++ "b"`, `!false`: a default is stored as a constant, so constant parts are folded
        crate::optimizer::expr(&mut t);
        let constant = matches!(t.kind, TKind::Int(_) | TKind::Float(_) | TKind::Decimal(_) | TKind::Str(_) | TKind::Bool(_) | TKind::Date(_) | TKind::Time(_) | TKind::DateTime(_) | TKind::Uuid(_) | TKind::Bytes(_));
        if !constant {
            self.emit(
                Diagnostic::error("E0347", "a default must be a constant")
                    .primary(e.span.clone(), "not a constant")
                    .note("defaults are literals such as `0`, `\"none\"` or `false`, or `now()` / `today()`"),
            );
            return None;
        }
        let want = Ty { nullable: false, ..spec.ty.clone() };
        if want.base.members().is_some() {
            return self.enum_value(&t, &want, &format!("`{}`", spec.name)).then_some(DefaultValue::Value(t));
        }
        if !fits(&t.ty, &want) {
            let msg = if t.ty.base.same_kind(&want.base) { format!("the default `{}` is too long for `{}`", t.ty, spec.ty) } else { format!("the default is `{}`, but `{}` is `{}`", t.ty, spec.name, spec.ty) };
            let code = if t.ty.base.same_kind(&want.base) { "E0303" } else { "E0301" };
            let mut d = Diagnostic::error(code, msg).primary(e.span.clone(), format!("this is `{}`", t.ty));
            if let Some(f) = self.literal_fix(&t, &want.base) {
                d = d.suggest(format!("write the literal as `{f}`"), e.span.clone(), f, Applicability::MachineApplicable);
            }
            self.emit(d);
            return None;
        }
        Some(DefaultValue::Value(t))
    }

    /// `@ref(Db.Table.Col)` with `@on_delete(...)` / `@on_update(...)`. `this` is the table being
    /// created, which a column may refer to (a tree of rows).
    fn column_ref(&mut self, db: &str, def: &'p ColumnDef, spec: &ColumnSpec, this: Option<&Table>) -> Result<Option<ForeignRef>, ()> {
        let attr = |n: &str| def.attrs.iter().find(|a| a.name.name == n && a.args.len() == 1);
        let Some(r) = attr("ref") else {
            for n in ["on_delete", "on_update"] {
                if let Some(a) = attr(n) {
                    self.emit(Diagnostic::error("E0347", format!("`@{n}` needs `@ref(...)`")).primary(a.span.clone(), "the column refers to nothing"));
                    return Err(());
                }
            }
            return Ok(None);
        };
        let target = &r.args[0];
        // Db.Table.Col
        let path = match &target.kind {
            ExprKind::Member { recv, name: col } => match &recv.kind {
                ExprKind::Member { recv: dbe, name: table } => match &dbe.kind {
                    ExprKind::Name(d) => Some((d, table, col)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let Some((d, table, col)) = path else {
            self.emit(Diagnostic::error("E0347", "expected `@ref(Db.Table.Column)`").primary(target.span.clone(), "not a column of a table"));
            return Err(());
        };
        let d_db = self.same_dbs.get(&d.name).map_or_else(|| d.name.clone(), |s| s.db.clone());
        if d_db != db {
            let code = if self.dbs.contains_key(&d_db) { "E0204" } else { "E0203" };
            let msg = if code == "E0204" { format!("a column of `{db}` cannot refer to `{}`", d.name) } else { format!("cannot find database `{}`", d.name) };
            self.emit(Diagnostic::error(code, msg).primary(d.span.clone(), format!("expected `{db}`")));
            return Err(());
        }
        let parent: Rc<Table> = match this.filter(|t| t.name == table.name) {
            Some(t) => Rc::new(t.clone()),
            None => match self.model(db).and_then(|m| m.get(&table.name)).cloned() {
                Some(t) => t,
                None => {
                    let mut dg = Diagnostic::error("E0201", format!("unknown table `{}` in `{db}`", table.name)).primary(table.span.clone(), "no such table");
                    let names: Vec<String> = self.model(db).map(|m| m.keys().cloned().collect()).unwrap_or_default();
                    if let Some(s) = did_you_mean(&table.name, names.iter().map(String::as_str)) {
                        dg = dg.suggest(format!("did you mean `{s}`?"), table.span.clone(), s, certainty(&table.name, s));
                    }
                    self.emit(dg);
                    return Err(());
                }
            },
        };
        if parent.is_view {
            self.emit(Diagnostic::error("E0347", format!("`{}` is a view; a foreign key needs a table", parent.name)).primary(table.span.clone(), "a view"));
            return Err(());
        }
        let Some(pc) = parent.column(&col.name) else {
            let mut dg = Diagnostic::error("E0202", format!("`{}` has no column `{}`", parent.name, col.name)).primary(col.span.clone(), "unknown column");
            if let Some(s) = did_you_mean(&col.name, parent.columns.iter().map(|c| c.name.as_str())) {
                dg = dg.suggest(format!("did you mean `{s}`?"), col.span.clone(), s, certainty(&col.name, s));
            }
            self.emit(dg);
            return Err(());
        };
        if !parent.unique_keys.iter().any(|k| k.len() == 1 && k[0] == pc.name) {
            self.emit(
                Diagnostic::error("E0347", format!("`{}.{}` is not a primary key or unique column", parent.name, pc.name))
                    .primary(col.span.clone(), "not unique")
                    .note("a foreign key must point at exactly one row; SQLite rejects every write to the table otherwise (\"foreign key mismatch\")"),
            );
            return Err(());
        }
        if !spec.ty.base.same_kind(&pc.ty.base) || (matches!(spec.ty.base, Base::Str(_)) && !fits(&Ty { nullable: false, ..pc.ty.clone() }, &Ty { nullable: false, ..spec.ty.clone() })) {
            self.emit(
                Diagnostic::error("E0301", format!("`{}` is `{}`, but `{}.{}` is `{}`", spec.name, spec.ty, parent.name, pc.name, pc.ty))
                    .primary(def.ty.span.clone(), "the types must match")
                    .secondary(target.span.clone(), "the referenced column"),
            );
            return Err(());
        }
        let mut fk = ForeignRef { table: parent.name.clone(), column: pc.name.clone(), on_delete: None, on_update: None };
        for n in ["on_delete", "on_update"] {
            let Some(a) = attr(n) else { continue };
            let arg = &a.args[0];
            let action = match &arg.kind {
                ExprKind::Name(id) => FkAction::from_name(&id.name).ok_or(id),
                _ => {
                    self.emit(Diagnostic::error("E0347", format!("`@{n}(...)` takes an action")).primary(arg.span.clone(), "expected `cascade`, `restrict`, `set_null`, `set_default` or `no_action`"));
                    return Err(());
                }
            };
            let action = match action {
                Ok(a) => a,
                Err(id) => {
                    let mut dg = Diagnostic::error("E0347", format!("unknown action `{}`", id.name)).primary(id.span.clone(), "expected `cascade`, `restrict`, `set_null`, `set_default` or `no_action`");
                    if let Some(s) = did_you_mean(&id.name, FK_ACTIONS.iter().copied()) {
                        dg = dg.suggest(format!("did you mean `{s}`?"), id.span.clone(), s, certainty(&id.name, s));
                    }
                    self.emit(dg);
                    return Err(());
                }
            };
            if action == FkAction::SetNull && !spec.ty.nullable {
                self.emit(Diagnostic::error("E0347", format!("`set_null` needs a nullable column, but `{}` is `{}`", spec.name, spec.ty)).primary(arg.span.clone(), "would set NULL").help("make the column nullable with `?`, or choose another action"));
                return Err(());
            }
            if action == FkAction::SetDefault && spec.default.is_none() {
                self.emit(
                    Diagnostic::error("E0347", format!("`set_default` needs a default value, but `{}` has none", spec.name))
                        .primary(arg.span.clone(), "would set the default")
                        .note("without a default SQLite sets NULL; say `set_null` if that is meant")
                        .help(format!("give the column a default: `{}: {} = <value>`", spec.name, spec.ty)),
                );
                return Err(());
            }
            if n == "on_delete" { fk.on_delete = Some(action) } else { fk.on_update = Some(action) }
        }
        Ok(Some(fk))
    }

    /// Whether the constant default of column `c` passes the checks of `table` that only depend on
    /// it; reports it otherwise.
    fn default_passes(&mut self, table: &Table, c: &ColumnSpec, def: &ColumnDef) -> bool {
        let Some(DefaultValue::Value(v)) = &c.default else { return true };
        let Some(lit) = constraints::lit_of(v) else { return true };
        let value = |n: &str| (n == c.name).then(|| lit.clone());
        let Some(k) = table.checks.iter().find(|k| k.rule.eval(&value) == Some(false)) else { return true };
        let at = def.default.as_ref().map_or(def.span.clone(), |d| d.span.clone());
        self.emit(
            Diagnostic::error("E0360", format!("the default of `{}` breaks a CHECK constraint", c.name))
                .primary(at, format!("`{}` = {lit}", c.name))
                .note(format!("the constraint: CHECK ({})", k.rule))
                .note("every row that does not set the column would be rejected"),
        );
        false
    }

    /// The model's view of a table built from column specs, as introspection would read it back.
    fn table_from_specs(&self, name: &str, cols: &[ColumnSpec], pk: &[String], uniques: &[Vec<String>], indexes: &[(String, Vec<String>)], checks: &[TExpr]) -> Table {
        let pk_cols: Vec<String> = if pk.is_empty() { cols.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect() } else { pk.to_vec() };
        let single = pk_cols.len() == 1;
        let columns = cols
            .iter()
            .map(|c| {
                let is_pk = pk_cols.contains(&c.name);
                let decl = if c.strict { crate::types::sqlite_strict_decl(&c.ty.base, c.auto, is_pk && single).unwrap_or_default().to_string() } else { crate::types::sqlite_decl(&c.ty.base, c.auto, is_pk && single).unwrap_or_default() };
                Column { name: c.name.clone(), ty: c.ty.clone(), decl, pk: is_pk, has_default: c.default.is_some(), generated: false, rowid_alias: c.auto, format_checked: is_date(&c.ty.base), length_checked: matches!(c.ty.base, Base::Str(Some(_))), type_checked: true, collation: "BINARY".into(), range: None }
            })
            .collect();
        let fks = cols.iter().filter_map(|c| c.refs.as_ref().map(foreign_key(&c.name))).collect();
        let mut idx: Vec<Vec<String>> = Vec::new();
        let mut unique_keys: Vec<Vec<String>> = Vec::new();
        if !pk_cols.is_empty() {
            idx.push(pk_cols.clone());
            unique_keys.push(pk_cols);
        }
        for c in cols.iter().filter(|c| c.unique) {
            idx.push(vec![c.name.clone()]);
            unique_keys.push(vec![c.name.clone()]);
        }
        for u in uniques {
            idx.push(u.clone());
            unique_keys.push(u.clone());
        }
        idx.extend(indexes.iter().map(|(_, c)| c.clone()));
        let index_names = indexes.iter().map(|(n, _)| n.clone()).collect();
        let mut columns: Vec<Column> = columns;
        // the checks as introspection reads them back from the SQL that creates the table
        let single = pk_cols_len(cols, pk) == 1;
        let mut rules = Vec::new();
        for c in cols {
            rules.extend(crate::facts::parse_checks(&crate::transpiler::Gen::new(crate::types::Dialect::Sqlite).column_sql(c, false, c.pk && single), &columns));
        }
        for k in checks {
            rules.extend(crate::facts::parse_checks(&crate::transpiler::Gen::new(crate::types::Dialect::Sqlite).table_check_sql(k), &columns));
        }
        crate::facts::apply(&mut columns, &rules);
        Table { name: name.to_string(), columns, fks, indexes: idx, unique_keys, index_names, checks: rules, ..Default::default() }
    }

    /// Applies a fired schema change to the model.
    pub(super) fn apply_ddl(&mut self, db: &str, ddl: &Ddl) {
        // a view's values are checked by its own SQL, unless the file trusts its data
        let checked = !self.trusts_types();
        let new_table = match ddl {
            Ddl::CreateTable(t) => Some(Table { strict: t.strict, ..self.table_from_specs(&t.name, &t.columns, &t.pk, &t.uniques, &t.indexes, &t.checks) }),
            Ddl::CreateView { name, select, .. } => Some(Table {
                name: name.clone(),
                columns: select
                    .cols
                    .iter()
                    .map(|c| Column {
                        name: c.name.clone(),
                        ty: c.expr.ty.clone(),
                        decl: String::new(),
                        pk: false,
                        has_default: false,
                        generated: false,
                        rowid_alias: false,
                        format_checked: checked,
                        length_checked: checked,
                        type_checked: checked,
                        collation: "BINARY".into(),
                        range: None,
                    })
                    .collect(),
                is_view: true,
                view_reads: select.tables(),
                temp_view: matches!(ddl, Ddl::CreateView { temp: true, .. }),
                ..Default::default()
            }),
            _ => None,
        };
        let Some(tables) = self.dbs.get_mut(db).and_then(|e| e.tables.as_mut()) else { return };
        let edit = |tables: &mut HashMap<String, Rc<Table>>, name: &str, f: &mut dyn FnMut(&mut Table)| {
            if let Some(t) = tables.get_mut(name) {
                f(Rc::make_mut(t));
            }
        };
        match ddl {
            Ddl::CreateTable(t) => {
                tables.insert(t.name.clone(), Rc::new(new_table.expect("built above")));
            }
            Ddl::CreateView { name, .. } => {
                tables.insert(name.clone(), Rc::new(new_table.expect("built above")));
            }
            Ddl::AddColumn { table, col } => edit(tables, table, &mut |t| {
                let decl = if col.strict { crate::types::sqlite_strict_decl(&col.ty.base, false, false).unwrap_or_default().to_string() } else { crate::types::sqlite_decl(&col.ty.base, false, false).unwrap_or_default() };
                t.columns.push(Column { name: col.name.clone(), ty: col.ty.clone(), decl, pk: false, has_default: col.default.is_some(), generated: false, rowid_alias: false, format_checked: is_date(&col.ty.base), length_checked: matches!(col.ty.base, Base::Str(Some(_))), type_checked: true, collation: "BINARY".into(), range: None });
                if let Some(r) = &col.refs {
                    t.fks.push(foreign_key(&col.name)(r));
                }
                let rules = crate::facts::parse_checks(&crate::transpiler::Gen::new(crate::types::Dialect::Sqlite).column_sql(col, false, false), &t.columns);
                t.checks.extend(rules);
                let checks = t.checks.clone();
                crate::facts::apply(&mut t.columns, &checks);
            }),
            Ddl::RenameColumn { table, from, to } => {
                let rename = |v: &mut Vec<String>| v.iter_mut().filter(|c| *c == from).for_each(|c| *c = to.clone());
                edit(tables, table, &mut |t| {
                    for c in t.columns.iter_mut().filter(|c| c.name == *from) {
                        c.name = to.clone();
                    }
                    t.fks.iter_mut().for_each(|fk| rename(&mut fk.from));
                    crate::facts::rename(&mut t.checks, from, to);
                    t.indexes.iter_mut().for_each(rename);
                    t.unique_keys.iter_mut().for_each(rename);
                });
                // foreign keys of other tables (and of this one) that point at the column
                for t in tables.values_mut() {
                    if t.fks.iter().any(|fk| fk.table == *table && fk.to.contains(from)) {
                        for fk in Rc::make_mut(t).fks.iter_mut().filter(|fk| fk.table == *table) {
                            rename(&mut fk.to);
                        }
                    }
                }
            }
            Ddl::RenameTable { table, to } => {
                if let Some(t) = tables.remove(table) {
                    let mut t = (*t).clone();
                    t.name = to.clone();
                    tables.insert(to.clone(), Rc::new(t));
                }
                // SQLite rewrites the foreign keys that point at the table (its own too)
                for t in tables.values_mut() {
                    if t.fks.iter().any(|fk| fk.table == *table) {
                        for fk in Rc::make_mut(t).fks.iter_mut().filter(|fk| fk.table == *table) {
                            fk.table = to.clone();
                        }
                    }
                    if t.view_reads.contains(table) {
                        Rc::make_mut(t).view_reads.push(to.clone());
                    }
                }
            }
            Ddl::DropColumn { table, column } => edit(tables, table, &mut |t| {
                t.columns.retain(|c| c.name != *column);
                // the column's own constraints go with it
                t.checks.retain(|k| k.on_column.as_deref() != Some(column.as_str()));
            }),
            Ddl::AddIndex { table, name, cols } => edit(tables, table, &mut |t| {
                t.indexes.push(cols.clone());
                t.index_names.push(name.clone());
            }),
            Ddl::Drop { table } | Ddl::DropView { name: table } => {
                tables.remove(table);
            }
            Ddl::Truncate { .. } => {}
            Ddl::CreateTrigger(t) => edit(tables, &t.table, &mut |x| x.triggers.push(crate::schema::Trigger { name: t.name.clone(), timing: t.timing, event: t.event, of: t.of.clone() })),
            Ddl::DropTrigger { name, table } => edit(tables, table, &mut |x| x.triggers.retain(|g| g.name != *name)),
        }
    }

    // ----- schema changes on a table -----------------------------------------------------------

    /// A schema change applies to a table as a whole: no joins, projections or filters.
    /// `.drop()` and `.truncate()` need `.all_rows()`; the others must not have it.
    fn ddl_target(&mut self, q: &QState, name: &Ident, call: &Span, removes_rows: bool) -> bool {
        let m = name.name.as_str();
        if let Some((c, span)) = q.read_only_clause() {
            self.emit(
                Diagnostic::error("E0332", format!("cannot `.{m}()` a query that uses `.{c}()`"))
                    .primary(call.clone(), format!("`.{m}()` here"))
                    .secondary(span, format!("`.{c}()` applied here"))
                    .note("a schema change applies to a table, e.g. `Music.Track.add_index(.Name)`"),
            );
            return false;
        }
        if let Some(w) = q.first_where.clone() {
            let help = if removes_rows { "to remove some rows, use `.where(...).delete()`" } else { "remove the `.where(...)`" };
            self.emit(
                Diagnostic::error("E0332", format!("`.{m}()` applies to the whole table and cannot be filtered"))
                    .primary(w, "a filter")
                    .secondary(call.clone(), format!("`.{m}()` here"))
                    .help(help),
            );
            return false;
        }
        let t = &q.sources[0].table;
        // a view can be dropped (it holds no rows of its own); SQLite's catalog cannot
        let catalog = t.fn_args.is_some() || t.name.to_ascii_lowercase().starts_with("sqlite_");
        if t.is_view && (catalog || !(m == "drop" && !t.is_cte)) {
            let what = if t.is_cte { "a `let`" } else { "a view" };
            self.emit(Diagnostic::error("E0336", format!("`.{m}()` changes a table, and `{}` is {what}", t.name)).primary(call.clone(), "not a table").note("schema changes apply to tables of the database"));
            return false;
        }
        if (!removes_rows || t.is_view) && let Some(ar) = q.all_rows.clone() {
            self.redundant("all_rows", ar, call.clone(), if t.is_view { "a view holds no rows of its own, so dropping it removes none" } else { "a schema change does not read or remove rows" });
            return false;
        }
        true
    }

    fn ddl_column(&mut self, table: &Table, e: &'p Expr) -> Option<String> {
        let ExprKind::Column(id) = &e.kind else {
            self.emit(Diagnostic::error("E0347", "expected a column such as `.Name`").primary(e.span.clone(), "not a column"));
            return None;
        };
        match table.column(&id.name) {
            Some(c) => Some(c.name.clone()),
            None => {
                let mut d = Diagnostic::error("E0202", format!("`{}` has no column `{}`", table.name, id.name)).primary(id.span.clone(), "unknown column");
                if let Some(s) = did_you_mean(&id.name, table.columns.iter().map(|c| c.name.as_str())) {
                    d = d.suggest(format!("did you mean `{s}`?"), id.span.clone(), s, certainty(&id.name, s));
                }
                self.emit(d);
                None
            }
        }
    }

    /// Foreign keys of the database that point at `table` (optionally at one of its columns).
    /// `deleting`: only those whose rows would dangle when the referenced rows are deleted (not
    /// `ON DELETE CASCADE` / `SET NULL`).
    fn referenced_by(&self, db: &str, table: &str, column: Option<&str>, deleting: bool) -> Vec<String> {
        let Some(m) = self.model(db) else { return Vec::new() };
        let mut out: Vec<String> = m
            .values()
            .filter(|t| t.name != table)
            .flat_map(|t| {
                t.fks
                    .iter()
                    .filter(|fk| fk.table == table && column.is_none_or(|c| fk.to.iter().any(|x| x == c)) && !(deleting && fk.follows_deletes))
                    .map(move |fk| format!("{}.{}", t.name, fk.from.join(", ")))
            })
            .collect();
        out.sort();
        out
    }

    /// `.add_column(name: T @attr = default)`
    pub(super) fn m_add_column(&mut self, q: &mut QState, col: &'p ColumnDef, call: &Span) -> bool {
        let name = Ident { name: "add_column".to_string(), span: call.clone() };
        if !self.ddl_target(q, &name, call, false) {
            return false;
        }
        let table = q.sources[0].table.clone();
        if let Some(c) = table.columns.iter().find(|c| c.name.eq_ignore_ascii_case(&col.name.name)) {
            self.emit(Diagnostic::error("E0346", format!("`{}` already has a column `{}`", table.name, c.name)).primary(col.name.span.clone(), "this name is taken").note("SQLite column names ignore letter case"));
            return false;
        }
        let Some(mut spec) = self.column_spec(&q.db, col, true) else { return false };
        // a STRICT table's column gets a STRICT type, and its YQL type in a comment
        spec.strict = table.strict;
        // the existing rows get the default: it must pass the column's checks
        let mut cols = table.columns.clone();
        cols.push(Column { name: spec.name.clone(), ty: spec.ty.clone(), collation: "BINARY".into(), ..Default::default() });
        let model = Table { checks: crate::facts::parse_checks(&crate::transpiler::Gen::new(crate::types::Dialect::Sqlite).column_sql(&spec, false, false), &cols), columns: cols, ..Default::default() };
        if !self.default_passes(&model, &spec, col) {
            return false;
        }
        let db = q.db.clone();
        match self.column_ref(&db, col, &spec, None) {
            Ok(r) => spec.refs = r,
            Err(()) => return false,
        }
        if spec.refs.is_some() && !matches!(spec.default, None | Some(DefaultValue::Value(TExpr { kind: TKind::Null, .. }))) {
            self.emit(
                Diagnostic::error("E0347", "SQLite cannot add a foreign-key column with a non-NULL default")
                    .primary(col.span.clone(), "the existing rows would refer to nothing")
                    .help("add it as a nullable column without a default, then fill it with an update"),
            );
            return false;
        }
        q.dml = Some((Dml::Ddl(Box::new(Ddl::AddColumn { table: table.name.clone(), col: spec })), call.clone()));
        true
    }

    /// `.rename_column(.Old, "New")`
    pub(super) fn m_rename_column(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.ddl_target(q, name, call, false) || !self.arg_count(name, args, 2, call) {
            return false;
        }
        let table = q.sources[0].table.clone();
        let Some(from) = self.ddl_column(&table, &args[0].expr) else { return false };
        let ExprKind::Str(to) = &args[1].expr.kind else {
            self.emit(Diagnostic::error("E0347", "the new name must be a string literal").primary(args[1].expr.span.clone(), "expected e.g. `\"Title\"`"));
            return false;
        };
        let sp = args[1].expr.span.clone();
        if !is_identifier(to) {
            self.emit(Diagnostic::error("E0347", format!("`{to}` is not a valid column name")).primary(sp, "use letters, digits and `_`, not starting with a digit"));
            return false;
        }
        if *to == from {
            self.emit(Diagnostic::error("E0347", format!("the column is already called `{to}`")).primary(sp, "same name"));
            return false;
        }
        if let Some(c) = table.columns.iter().find(|c| c.name.eq_ignore_ascii_case(to) && c.name != from) {
            self.emit(Diagnostic::error("E0346", format!("`{}` already has a column `{}`", table.name, c.name)).primary(sp, "this name is taken").note("SQLite column names ignore letter case"));
            return false;
        }
        q.dml = Some((Dml::Ddl(Box::new(Ddl::RenameColumn { table: table.name.clone(), from, to: to.clone() })), call.clone()));
        true
    }

    /// `.rename("New")`: the table gets a new name.
    pub(super) fn m_rename_table(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.ddl_target(q, name, call, false) || !self.arg_count(name, args, 1, call) {
            return false;
        }
        let table = q.sources[0].table.clone();
        let ExprKind::Str(to) = &args[0].expr.kind else {
            self.emit(Diagnostic::error("E0347", "the new name must be a string literal").primary(args[0].expr.span.clone(), "expected e.g. `\"Tracks\"`"));
            return false;
        };
        let sp = args[0].expr.span.clone();
        if !is_identifier(to) || to.to_ascii_lowercase().starts_with("sqlite_") {
            self.emit(Diagnostic::error("E0347", format!("`{to}` is not a valid table name")).primary(sp, "use letters, digits and `_`, not starting with a digit or `sqlite_`"));
            return false;
        }
        if *to == table.name {
            self.emit(Diagnostic::error("E0347", format!("the table is already called `{to}`")).primary(sp, "same name"));
            return false;
        }
        let taken = self.dbs.get(&q.db).and_then(|e| e.tables.as_ref()).and_then(|m| m.keys().find(|k| k.eq_ignore_ascii_case(to) && **k != table.name).cloned());
        if let Some(k) = taken {
            self.emit(Diagnostic::error("E0346", format!("`{}` already has a table or view `{k}`", q.db)).primary(sp, "this name is taken").note("SQLite table names ignore letter case"));
            return false;
        }
        q.dml = Some((Dml::Ddl(Box::new(Ddl::RenameTable { table: table.name.clone(), to: to.clone() })), call.clone()));
        true
    }

    /// `.drop_column(.Col)`
    pub(super) fn m_drop_column(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.ddl_target(q, name, call, false) || !self.arg_count(name, args, 1, call) {
            return false;
        }
        let table = q.sources[0].table.clone();
        let Some(column) = self.ddl_column(&table, &args[0].expr) else { return false };
        let sp = args[0].expr.span.clone();
        let mut why: Vec<String> = Vec::new();
        if table.columns.len() == 1 {
            why.push("it is the table's only column".to_string());
        }
        if table.columns.iter().any(|c| c.name == column && c.pk) {
            why.push("it is part of the primary key".to_string());
        }
        if table.unique_keys.iter().any(|k| k.contains(&column)) && !table.columns.iter().any(|c| c.name == column && c.pk) {
            why.push("it is part of a unique key".to_string());
        }
        if table.indexes.iter().any(|k| k.contains(&column)) && !table.unique_keys.iter().any(|k| k.contains(&column)) {
            why.push("it is indexed".to_string());
        }
        if table.fks.iter().any(|fk| fk.from.contains(&column)) {
            why.push("it is a foreign key".to_string());
        }
        if table.checks.iter().any(|k| k.cols.contains(&column) && k.on_column.as_deref() != Some(column.as_str())) {
            why.push("a CHECK constraint of another column or of the table uses it".to_string());
        }
        let refs = self.referenced_by(&q.db, &table.name, Some(&column), false);
        if !refs.is_empty() {
            why.push(format!("it is referenced by {}", refs.join(", ")));
        }
        if !why.is_empty() {
            let mut d = Diagnostic::error("E0348", format!("cannot drop `{}.{column}`", table.name)).primary(sp, why[0].clone());
            for w in &why[1..] {
                d = d.note(format!("also, {w}"));
            }
            self.emit(d.note("SQLite refuses to drop such a column; remove what depends on it first"));
            return false;
        }
        q.dml = Some((Dml::Ddl(Box::new(Ddl::DropColumn { table: table.name.clone(), column })), call.clone()));
        true
    }

    /// `.add_index(.A, .B)`
    pub(super) fn m_add_index(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.ddl_target(q, name, call, false) {
            return false;
        }
        if args.is_empty() {
            self.emit(Diagnostic::error("E0308", "`.add_index()` needs at least one column").primary(call.clone(), "no columns"));
            return false;
        }
        let table = q.sources[0].table.clone();
        // `name: "idx"` names the index (a string literal shaped like an identifier)
        let mut given: Option<String> = None;
        for a in args.iter().filter(|a| a.name.is_some()) {
            let n = a.name.as_ref().expect("filtered");
            let sp = a.expr.span.clone();
            match (&n.name[..], &a.expr.kind) {
                ("name", ExprKind::Str(s)) if is_identifier(s) && !s.to_ascii_lowercase().starts_with("sqlite_") && given.is_none() => {
                    let taken = self.model(&q.db).is_some_and(|m| m.values().any(|t| t.name.eq_ignore_ascii_case(s) || t.index_names.iter().any(|x| x.eq_ignore_ascii_case(s))));
                    if taken {
                        self.emit(Diagnostic::error("E0346", format!("the name `{s}` is taken")).primary(sp, "an index or table of this database has it").note("index names are unique in a database, and SQLite ignores letter case"));
                        return false;
                    }
                    given = Some(s.clone());
                }
                ("name", ExprKind::Str(s)) if given.is_none() => {
                    self.emit(Diagnostic::error("E0347", format!("`{s}` is not a valid index name")).primary(sp, "use letters, digits and `_`, not starting with a digit or `sqlite_`"));
                    return false;
                }
                ("name", _) if given.is_none() => {
                    self.emit(Diagnostic::error("E0347", "the index name must be a string literal").primary(sp, "expected e.g. `name: \"track_by_name\"`"));
                    return false;
                }
                _ => {
                    self.emit(Diagnostic::error("E0308", format!("`.add_index(...)` takes columns and `name:`, not `{}:`", n.name)).primary(n.span.clone(), "unknown or repeated argument name"));
                    return false;
                }
            }
        }
        let mut cols: Vec<String> = Vec::new();
        for a in args.iter().filter(|a| a.name.is_none()) {
            let Some(c) = self.ddl_column(&table, &a.expr) else { return false };
            if cols.contains(&c) {
                self.emit(Diagnostic::error("E0346", format!("`{c}` is listed twice")).primary(a.expr.span.clone(), "listed again"));
                return false;
            }
            cols.push(c);
        }
        if table.indexes.contains(&cols) {
            self.emit(
                Diagnostic::error("E0346", format!("`{}` already has an index on ({})", table.name, cols.join(", ")))
                    .primary(call.clone(), "a second index on the same columns")
                    .note("a primary key and every unique column already have an index"),
            );
            return false;
        }
        if cols.is_empty() {
            self.emit(Diagnostic::error("E0308", "`.add_index()` needs at least one column").primary(call.clone(), "no columns"));
            return false;
        }
        let iname = given.unwrap_or_else(|| self.fresh_index_name(&q.db, index_name(&table.name, &cols), &[]));
        q.dml = Some((Dml::Ddl(Box::new(Ddl::AddIndex { table: table.name.clone(), name: iname, cols })), call.clone()));
        true
    }

    /// `.all_rows().drop()` and `.all_rows().truncate()`
    pub(super) fn m_drop_or_truncate(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if name.name == "truncate" && !args.is_empty() {
            self.emit(
                Diagnostic::error("E0308", "`.truncate()` on a table takes no arguments: it deletes every row")
                    .primary(call.clone(), "on a table")
                    .help("to cut a string to n characters, call `.truncate(n)` on a column, e.g. `.Name.truncate(20)`"),
            );
            return false;
        }
        if !self.ddl_target(q, name, call, true) || !self.arg_count(name, args, 0, call) {
            return false;
        }
        let table = q.sources[0].table.name.clone();
        if q.sources[0].table.is_view {
            q.dml = Some((Dml::Ddl(Box::new(Ddl::DropView { name: table })), call.clone()));
            return true;
        }
        let verb = name.name.as_str();
        // rows of other tables would point at nothing: with foreign keys on, SQLite refuses;
        // with them off, the rows are left dangling. Referring tables truncated earlier are fine.
        let refs: Vec<String> = self
            .referenced_by(&q.db, &table, None, verb == "truncate")
            .into_iter()
            .filter(|r| verb == "drop" || !self.emptied.iter().any(|(d, t)| *d == q.db && r.split('.').next() == Some(t.as_str())))
            .collect();
        if !refs.is_empty() {
            let help = if verb == "drop" { "drop the referring tables first" } else { "truncate the referring tables first (earlier in this file), or give their references `@on_delete(cascade)`" };
            self.emit(
                Diagnostic::error("E0348", format!("cannot {verb} `{table}`: other tables refer to it"))
                    .primary(call.clone(), format!("referenced by {}", refs.join(", ")))
                    .note("their rows would point at rows that no longer exist")
                    .help(help),
            );
            return false;
        }
        let ddl = if name.name == "drop" { Ddl::Drop { table } } else { Ddl::Truncate { table } };
        q.dml = Some((Dml::Ddl(Box::new(ddl)), call.clone()));
        true
    }

    /// The end of a fired schema change on a table.
    pub(super) fn finish_ddl(&mut self, q: QState, ddl: Ddl, dspan: Span) -> Option<(StmtKind, bool)> {
        if !self.ddl_allowed(&dspan) {
            return None;
        }
        if matches!(ddl, Ddl::Drop { .. } | Ddl::Truncate { .. }) && q.all_rows.is_none() {
            let (what, every) = if matches!(ddl, Ddl::Drop { .. }) { ("dropping a table", "this drops") } else { ("truncating a table", "this removes every row of") };
            self.missing_all_rows(&q, what, every, false);
            return None;
        }
        if matches!(ddl, Ddl::Drop { .. } | Ddl::Truncate { .. } | Ddl::DropColumn { .. }) && !self.in_tx {
            let verb = Dml::ddl_verb(&ddl);
            self.emit(
                Diagnostic::lint(Lint::DropInScript, format!("`.{verb}()` outside a transaction"))
                    .primary(dspan.clone(), "destroys data")
                    .note("inside `Db.tx { … }` a failing later statement undoes it")
                    .help("wrap it in `Db.tx { … }`, or silence this with `#allow(drop_in_script, \"<why>\")`"),
            );
        }
        let db = q.db.clone();
        match &ddl {
            Ddl::Truncate { table } => self.emptied.push((db.clone(), table.clone())),
            Ddl::RenameColumn { table, from, to } => {
                self.invalidate(&db, table, &dspan, &format!("`{table}.{from}` is renamed to `{to}` here"));
                self.history.push((db.clone(), from.clone(), dspan.clone(), format!("renamed to `{to}` here")));
            }
            Ddl::RenameTable { table, to } => {
                self.invalidate(&db, table, &dspan, &format!("`{table}` is renamed to `{to}` here"));
                self.history.push((db.clone(), table.clone(), dspan.clone(), format!("renamed to `{to}` here")));
                // what is known about the table's rows goes with it
                for (d, t) in &mut self.emptied {
                    if *d == db && t == table {
                        *t = to.clone();
                    }
                }
            }
            Ddl::DropColumn { table, column } => {
                self.invalidate(&db, table, &dspan, &format!("`{table}.{column}` is dropped here"));
                self.history.push((db.clone(), column.clone(), dspan.clone(), "dropped here".to_string()));
            }
            Ddl::Drop { table } | Ddl::DropView { name: table } => {
                self.invalidate(&db, table, &dspan, &format!("`{table}` is dropped here"));
                self.history.push((db.clone(), table.clone(), dspan.clone(), "dropped here".to_string()));
                self.emptied.retain(|(d, t)| !(*d == db && t == table));
            }
            _ => {}
        }
        self.apply_ddl(&db, &ddl);
        Some((StmtKind::Ddl(ddl), false))
    }
}

/// Date columns made by YQL get a CHECK constraint on their format (see the transpiler).
fn is_date(b: &Base) -> bool {
    matches!(b, Base::Date | Base::Time | Base::DateTime)
}

/// The number of primary-key columns: `@pk(a, b)`, or the columns marked `@pk`.
fn pk_cols_len(cols: &[ColumnSpec], pk: &[String]) -> usize {
    if pk.is_empty() { cols.iter().filter(|c| c.pk).count() } else { pk.len() }
}
