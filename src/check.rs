//! Name resolution, strict type checking and the query safety rules (docs/SPEC.md §3, §4, §7, §8, §9).
use crate::ast::*;
use crate::decimal::Dec;
use crate::diag::{Applicability, Diagnostic, Lint, Span, did_you_mean};
use crate::ir::*;
use crate::schema::{Schema, Table};
use crate::types::{Base, Ty};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

/// Loads the schema for `#Name = dialect("conn")`.
pub trait SchemaLoader {
    fn load(&self, dialect: &str, conn: &str) -> Result<Schema, String>;
}

const MAX_ALIAS_DEPTH: usize = 32;
const DIALECTS: &[&str] = &["sqlite", "postgres", "mysql", "tsql"];
const QUERY_METHODS: &[&str] = &["all_rows", "all_cols", "where", "select", "order_by", "limit", "offset", "distinct", "first"];
const FUTURE_QUERY_METHODS: &[&str] = &[
    "join", "left_join", "right_join", "full_join", "cross_join", "group_by", "insert", "update", "delete", "returning", "on_conflict", "union",
    "union_all", "intersect", "except", "exists", "drop", "truncate", "add_column", "rename_column", "drop_column", "add_index",
];
const SCALAR_METHODS: &[&str] = &["is_null", "is_some", "len", "lower", "upper", "trim", "contains", "starts_with", "ends_with", "like", "truncate", "in", "between"];
const FUTURE_SCALAR_METHODS: &[&str] = &["substr", "repeat", "year", "month", "day", "hour", "minute", "second", "date", "diff_days", "over"];
const FUNCTIONS: &[&str] = &["i32", "i64", "f64", "Decimal", "String", "abs"];
const FUTURE_FUNCTIONS: &[&str] = &[
    "count", "sum", "avg", "min", "max", "now", "today", "days", "hours", "minutes", "seconds", "months", "years", "ceil", "floor", "round",
    "greatest", "least", "row_number", "raw", "Date", "Time", "DateTime", "bool", "Bytes", "Uuid", "Json",
];

struct DbEntry {
    dialect: String,
    conn: String,
    tables: Option<HashMap<String, Rc<Table>>>,
    index: usize,
    span: Span,
    used: Cell<bool>,
}

struct AliasEntry<'p> {
    value: &'p Expr,
    index: usize,
    span: Span,
    used: Cell<bool>,
}

#[derive(Clone)]
struct Row {
    table: Rc<Table>,
    /// The row's database is SQLite (no exact decimals, ASCII-only case mapping).
    sqlite: bool,
}

#[derive(Clone)]
struct QState {
    db: String,
    table: Rc<Table>,
    source_span: Span,
    /// Set when the query comes from an alias whose body already applied methods.
    via_alias: Option<String>,
    all_rows: Option<Span>,
    first_where: Option<Span>,
    wheres: Vec<TExpr>,
    select: Option<(Vec<OutCol>, Span)>,
    all_cols: Option<Span>,
    order: Option<(Vec<OrderKey>, Span)>,
    limit: Option<(i64, Span)>,
    offset: Option<(i64, Span)>,
    distinct: Option<Span>,
    first: Option<Span>,
}

impl QState {
    fn new(db: String, table: Rc<Table>, source_span: Span) -> Self {
        Self {
            db,
            table,
            source_span,
            via_alias: None,
            all_rows: None,
            first_where: None,
            wheres: Vec::new(),
            select: None,
            all_cols: None,
            order: None,
            limit: None,
            offset: None,
            distinct: None,
            first: None,
        }
    }

    fn has_any_method(&self) -> bool {
        self.first_where.is_some()
            || self.select.is_some()
            || self.all_cols.is_some()
            || self.order.is_some()
            || self.limit.is_some()
            || self.offset.is_some()
            || self.distinct.is_some()
            || self.first.is_some()
    }

    /// The first already-applied clause that must come after `where`, if any.
    fn after_filter_clause(&self) -> Option<(&'static str, Span)> {
        let cands = [
            ("select", self.select.as_ref().map(|s| s.1.clone())),
            ("all_cols", self.all_cols.clone()),
            ("order_by", self.order.as_ref().map(|o| o.1.clone())),
            ("limit", self.limit.as_ref().map(|l| l.1.clone())),
            ("offset", self.offset.as_ref().map(|o| o.1.clone())),
            ("distinct", self.distinct.clone()),
            ("first", self.first.clone()),
        ];
        cands.into_iter().filter_map(|(n, s)| s.map(|s| (n, s))).min_by_key(|(_, s)| s.start)
    }

    fn row_limiting_clause(&self) -> Option<(&'static str, Span)> {
        let cands = [("limit", self.limit.as_ref().map(|l| l.1.clone())), ("offset", self.offset.as_ref().map(|o| o.1.clone())), ("first", self.first.clone())];
        cands.into_iter().filter_map(|(n, s)| s.map(|s| (n, s))).min_by_key(|(_, s)| s.start)
    }
}

#[derive(Clone)]
enum Val {
    Scalar(TExpr),
    Query(Box<QState>),
    Db(String),
    Table { db: String, table: Rc<Table>, span: Span },
    Error,
}

pub struct Checked {
    pub stmts: Vec<Stmt>,
    /// Declared databases in declaration order: (name, dialect, connection string).
    pub dbs: Vec<(String, String, String)>,
    pub diags: Vec<Diagnostic>,
    /// Lint level attributes: file-wide ones and item-scoped ones.
    pub file_lints: Vec<(Lint, crate::diag::Level)>,
    pub item_lints: HashMap<usize, Vec<(Lint, crate::diag::Level)>>,
}

pub struct Checker<'p, 'l> {
    src: &'p str,
    loader: &'l dyn SchemaLoader,
    dbs: HashMap<String, DbEntry>,
    db_order: Vec<String>,
    aliases: HashMap<String, AliasEntry<'p>>,
    diags: Vec<Diagnostic>,
    /// Only items with an index below this are visible (no forward references; alias hygiene).
    visible: usize,
    /// Aliases currently being expanded with their use-site spans.
    expanding: Vec<(String, Span, usize)>,
    /// Names defined by unsupported items (already reported); uses are silently poisoned.
    poisoned: std::collections::HashSet<String>,
    file_lints: Vec<(Lint, crate::diag::Level)>,
    item_lints: HashMap<usize, Vec<(Lint, crate::diag::Level)>>,
}

/// A did-you-mean that only fixes letter case is certainly right; other edits may change meaning.
fn certainty(written: &str, suggested: &str) -> Applicability {
    if written.eq_ignore_ascii_case(suggested) { Applicability::MachineApplicable } else { Applicability::MaybeIncorrect }
}

fn is_lit(e: &TExpr) -> bool {
    matches!(
        e.kind,
        TKind::Int(_) | TKind::Float(_) | TKind::Decimal(_) | TKind::Str(_) | TKind::Date(_) | TKind::Time(_) | TKind::DateTime(_) | TKind::Uuid(_) | TKind::Bytes(_) | TKind::Bool(_)
    )
}

fn texpr(kind: TKind, ty: Ty, span: Span) -> TExpr {
    TExpr { kind, ty, span }
}

impl<'p, 'l> Checker<'p, 'l> {
    pub fn new(src: &'p str, loader: &'l dyn SchemaLoader) -> Self {
        Self {
            src,
            loader,
            dbs: HashMap::new(),
            db_order: Vec::new(),
            aliases: HashMap::new(),
            diags: Vec::new(),
            visible: 0,
            expanding: Vec::new(),
            poisoned: std::collections::HashSet::new(),
            file_lints: Vec::new(),
            item_lints: HashMap::new(),
        }
    }

    fn text(&self, span: &Span) -> &'p str {
        self.src.get(span.clone()).unwrap_or("")
    }

    fn emit(&mut self, mut d: Diagnostic) {
        if let Some((name, use_span, _)) = self.expanding.first() {
            // Errors inside an alias body point at the body; show where it was used too.
            if d.labels.iter().all(|l| l.span != *use_span) {
                d = d.secondary(use_span.clone(), format!("in this use of alias `{name}`"));
            }
        }
        // lints follow the attributes of the item where the code is written
        if let Some((_, _, index)) = self.expanding.last() {
            d.item = Some(*index);
        }
        self.diags.push(d);
    }

    /// `syntax_errors`: statements may have been skipped, so "never used" lints would be unreliable.
    pub fn check_program(mut self, prog: &'p Program, syntax_errors: bool) -> Checked {
        let mut stmts = Vec::new();
        for (i, item) in prog.items.iter().enumerate() {
            self.visible = i;
            let before = self.diags.len();
            self.lint_attrs(i, &item.attrs);
            match &item.kind {
                ItemKind::Db { name, dialect, conn, conn_span } => self.db_item(i, name, dialect, conn, conn_span),
                ItemKind::FileLint(attr) => {
                    if let Some(l) = self.lint_attr(attr) {
                        self.file_lints.push(l);
                    }
                }
                ItemKind::Alias { name, value } => self.alias_item(i, name, value),
                ItemKind::Fire { expr, bang } => {
                    if let Some(sel) = self.fire(expr, bang) {
                        stmts.push(Stmt { db: sel.0, select: sel.1, item: i });
                    }
                }
                ItemKind::Bare { expr } => self.bare(expr),
                ItemKind::Unsupported { name } => {
                    if let Some(n) = name {
                        self.poisoned.insert(n.name.clone());
                    }
                }
            }
            for d in &mut self.diags[before..] {
                d.item.get_or_insert(i);
            }
        }
        // unused bindings
        let mut unused: Vec<(usize, Diagnostic)> = Vec::new();
        let (aliases, dbs) = if syntax_errors { (HashMap::new(), HashMap::new()) } else { (std::mem::take(&mut self.aliases), std::mem::take(&mut self.dbs)) };
        for (name, a) in &aliases {
            if !a.used.get() {
                let mut d = Diagnostic::lint(Lint::UnusedAlias, format!("alias `{name}` is never used"))
                    .primary(a.span.clone(), "defined here")
                    .help("remove it, or use it in a fired statement");
                d.item = Some(a.index);
                unused.push((a.span.start, d));
            }
        }
        for (name, db) in &dbs {
            if !db.used.get() {
                let mut d = Diagnostic::lint(Lint::UnusedDb, format!("database `{name}` is declared but never used")).primary(db.span.clone(), "declared here");
                d.item = Some(db.index);
                unused.push((db.span.start, d));
            }
        }
        unused.sort_by_key(|(s, _)| *s);
        self.diags.extend(unused.into_iter().map(|(_, d)| d));
        let all_dbs = if syntax_errors { &self.dbs } else { &dbs };
        let dbs = self.db_order.iter().map(|n| (n.clone(), all_dbs[n].dialect.clone(), all_dbs[n].conn.clone())).collect();
        Checked { stmts, dbs, diags: self.diags, file_lints: self.file_lints, item_lints: self.item_lints }
    }

    fn lint_attrs(&mut self, item: usize, attrs: &[LintAttr]) {
        for a in attrs {
            if let Some(l) = self.lint_attr(a) {
                self.item_lints.entry(item).or_default().push(l);
            }
        }
    }

    fn lint_attr(&mut self, a: &LintAttr) -> Option<(Lint, crate::diag::Level)> {
        use crate::diag::Level;
        let level = match a.level.name.as_str() {
            "allow" => Level::Allow,
            "warn" => Level::Warn,
            _ => Level::Deny,
        };
        let Some(lint) = Lint::from_name(&a.lint.name) else {
            let mut d = Diagnostic::error("E0702", format!("unknown lint `{}`", a.lint.name)).primary(a.lint.span.clone(), "no lint with this name");
            if let Some(s) = did_you_mean(&a.lint.name, crate::diag::ALL_LINTS.iter().map(|l| l.name())) {
                d = d.suggest(format!("did you mean `{s}`?"), a.lint.span.clone(), s, Applicability::MachineApplicable);
            }
            self.emit(d);
            return None;
        };
        if level == Level::Allow && a.reason.as_deref().is_none_or(|r| r.trim().is_empty()) {
            let at = a.lint.span.end;
            self.emit(
                Diagnostic::error("E0701", format!("`#allow({})` needs a reason", a.lint.name))
                    .primary(a.span.clone(), "silencing a lint must be justified")
                    .note("reasons are copied into the build manifest so reviewers can audit them")
                    .suggest("add a reason", at..at, ", \"<why this is fine>\"", Applicability::HasPlaceholders),
            );
            return None;
        }
        Some((lint, level))
    }

    fn duplicate_name(&mut self, name: &Ident) -> bool {
        let prev = self.dbs.get(&name.name).map(|d| d.span.clone()).or_else(|| self.aliases.get(&name.name).map(|a| a.span.clone()));
        if let Some(prev) = prev {
            self.emit(
                Diagnostic::error("E0205", format!("`{}` is defined more than once", name.name))
                    .primary(name.span.clone(), "redefined here")
                    .secondary(prev, "first defined here")
                    .help("bindings are immutable; pick a different name"),
            );
            return true;
        }
        false
    }

    fn db_item(&mut self, index: usize, name: &Ident, dialect: &Ident, conn: &str, conn_span: &Span) {
        if self.duplicate_name(name) {
            return;
        }
        let mut tables = None;
        if dialect.name == "sqlite" {
            match self.loader.load(&dialect.name, conn) {
                Ok(schema) => tables = Some(schema.tables.into_iter().map(|t| (t.name.clone(), Rc::new(t))).collect()),
                Err(e) => self.emit(
                    Diagnostic::error("E0501", format!("cannot read the schema of `{}`", name.name))
                        .primary(conn_span.clone(), e)
                        .note("yqlc reads the schema at compile time to type-check queries")
                        .help("relative paths are resolved from the directory of the .yql file"),
                ),
            }
        }
        else if DIALECTS.contains(&dialect.name.as_str()) {
            self.emit(
                Diagnostic::error("E0110", format!("the `{}` dialect is not supported yet", dialect.name))
                    .primary(dialect.span.clone(), "only `sqlite` is implemented in this version")
                    .note("postgres, mysql and tsql are planned (docs/SPEC.md §2)"),
            );
        }
        else {
            let mut d = Diagnostic::error("E0207", format!("unknown dialect `{}`", dialect.name))
                .primary(dialect.span.clone(), "not a dialect")
                .note("dialects are `sqlite`, `postgres`, `mysql` and `tsql`");
            if let Some(s) = did_you_mean(&dialect.name, DIALECTS.iter().copied()) {
                d = d.suggest(format!("did you mean `{s}`?"), dialect.span.clone(), s, Applicability::MachineApplicable);
            }
            self.emit(d);
        }
        self.db_order.push(name.name.clone());
        self.dbs.insert(name.name.clone(), DbEntry { dialect: dialect.name.clone(), conn: conn.to_string(), tables, index, span: name.span.clone(), used: Cell::new(false) });
    }

    fn alias_item(&mut self, index: usize, name: &Ident, value: &'p Expr) {
        if self.duplicate_name(name) {
            return;
        }
        self.aliases.insert(name.name.clone(), AliasEntry { value, index, span: name.span.clone(), used: Cell::new(false) });
    }

    fn bare(&mut self, expr: &'p Expr) {
        let v = self.expr(expr, None);
        let end = expr.span.end;
        let d = match v {
            Val::Query(_) | Val::Table { .. } => Diagnostic::error("E0105", "this query is never run")
                .primary(expr.span.clone(), "a query does nothing until it is fired")
                .suggest("fire it with `!`", end..end, "!", Applicability::MachineApplicable),
            Val::Error => return,
            _ => Diagnostic::error("E0105", "this statement has no effect").primary(expr.span.clone(), "the value is computed and discarded"),
        };
        self.emit(d);
    }

    // ----- statements -------------------------------------------------------------------------

    fn fire(&mut self, expr: &'p Expr, bang: &Span) -> Option<(String, Select)> {
        let v = self.expr(expr, None);
        let q = match v {
            Val::Query(q) => *q,
            Val::Table { db, table, span } => QState::new(db, table, span),
            Val::Error => return None,
            Val::Scalar(_) | Val::Db(_) => {
                self.emit(
                    Diagnostic::error("E0312", "only queries can be fired")
                        .primary(expr.span.clone(), "this is not a query")
                        .secondary(bang.clone(), "fired here"),
                );
                return None;
            }
        };
        let mut ok = true;
        if q.first_where.is_none() && q.all_rows.is_none() {
            ok = false;
            let at = q.source_span.end;
            let mut d = Diagnostic::error("E0304", "a query without a filter needs `.all_rows()`")
                .primary(q.source_span.clone(), format!("this reads every row of `{}`", q.table.name))
                .note("reading, updating or deleting a whole table must be explicit");
            d = match &q.via_alias {
                None => d
                    .suggest("if you really mean every row, say so", at..at, ".all_rows()", Applicability::MachineApplicable)
                    .suggest("or add a filter", at..at, ".where(<condition>)", Applicability::HasPlaceholders),
                Some(a) => d
                    .help(format!("alias `{a}` already applies methods, so `.all_rows()` must go directly after the table inside the alias"))
                    .suggest("or add a filter here", at..at, ".where(<condition>)", Applicability::HasPlaceholders),
            };
            self.emit(d);
        }
        if q.select.is_none() && q.all_cols.is_none() {
            ok = false;
            let at = bang.start;
            let mut d = Diagnostic::error("E0305", "a query without `.select(...)` needs `.all_cols()`")
                .primary(expr.span.clone(), format!("this returns every column of `{}`", q.table.name))
                .note("selecting all columns must be explicit")
                .suggest("if you really want every column, say so", at..at, ".all_cols()", Applicability::MachineApplicable);
            let some: Vec<String> = q.table.columns.iter().take(2).map(|c| format!(".{}", c.name)).collect();
            if !some.is_empty() {
                d = d.suggest("or pick the columns you need", at..at, format!(".select({})", some.join(", ")), Applicability::HasPlaceholders);
            }
            self.emit(d);
        }
        if !ok {
            return None;
        }
        let cols = match q.select {
            Some((cols, _)) => cols,
            None => {
                let span = q.all_cols.clone().unwrap_or(q.source_span.clone());
                let bad: Vec<&crate::schema::Column> = q.table.columns.iter().filter(|c| matches!(c.ty.base, Base::Unmappable(_))).collect();
                if !bad.is_empty() {
                    let list = bad.iter().map(|c| format!("`{}` ({})", c.name, if c.decl.is_empty() { "no declared type" } else { &c.decl })).collect::<Vec<_>>().join(", ");
                    self.emit(
                        Diagnostic::error("E0502", format!("`{}` has columns whose type yqlc cannot map", q.table.name))
                            .primary(span, format!("includes {list}"))
                            .help("list the columns you need with `.select(...)` instead"),
                    );
                    return None;
                }
                q.table
                    .columns
                    .iter()
                    .map(|c| OutCol { expr: texpr(TKind::Column { table: q.table.name.clone(), name: c.name.clone() }, c.ty.clone(), span.clone()), name: c.name.clone() })
                    .collect()
            }
        };
        let (limit, offset) = (q.limit.map(|l| l.0).or(q.first.as_ref().map(|_| 1)), q.offset.map(|o| o.0));
        Some((
            q.db,
            Select {
                table: q.table.name.clone(),
                distinct: q.distinct.is_some(),
                cols,
                wheres: q.wheres,
                order: q.order.map(|o| o.0).unwrap_or_default(),
                limit,
                offset,
                one: q.first.is_some(),
            },
        ))
    }

    // ----- expressions ------------------------------------------------------------------------

    fn expr(&mut self, e: &'p Expr, row: Option<&Row>) -> Val {
        match &e.kind {
            ExprKind::Error => Val::Error,
            ExprKind::Paren(inner) => match self.expr(inner, row) {
                Val::Scalar(mut t) => {
                    t.span = e.span.clone();
                    Val::Scalar(t)
                }
                v => v,
            },
            ExprKind::Name(id) => self.name(id, row),
            ExprKind::Member { recv, name } => self.member(e, recv, name, row),
            ExprKind::Method { recv, name, args, call_span } => {
                let rv = self.expr(recv, row);
                match rv {
                    Val::Error => Val::Error,
                    Val::Table { db, table, span } => self.query_method(QState::new(db, table, span), name, args, call_span),
                    Val::Query(q) => self.query_method(*q, name, args, call_span),
                    Val::Scalar(t) => self.scalar_method(t, name, args, e, row),
                    Val::Db(db) => {
                        self.emit(
                            Diagnostic::error("E0206", format!("`{db}` is a database, it has no method `{}`", name.name))
                                .primary(name.span.clone(), "unknown method")
                                .help(format!("access a table with `{db}.TableName`")),
                        );
                        Val::Error
                    }
                }
            }
            _ => match self.scalar(e, row) {
                Some(t) => Val::Scalar(t),
                None => Val::Error,
            },
        }
    }

    /// Checks an expression that must be a scalar value. Returns None after reporting an error.
    fn scalar(&mut self, e: &'p Expr, row: Option<&Row>) -> Option<TExpr> {
        let sp = e.span.clone();
        match &e.kind {
            ExprKind::Number(text) => self.number(text, &sp, false),
            ExprKind::Str(s) => {
                if s.contains('\0') {
                    self.emit(Diagnostic::error("E0313", "string literals cannot contain NUL characters").primary(sp, "contains `\\0`"));
                    return None;
                }
                let n = s.chars().count() as u64;
                Some(texpr(TKind::Str(s.clone()), Ty::new(Base::Str(Some(n))), sp))
            }
            ExprKind::Date(s) => self.date_lit(s, sp),
            ExprKind::Time(s) => self.time_lit(s, sp),
            ExprKind::DateTime(s) => self.datetime_lit(s, sp),
            ExprKind::Uuid(s) => self.uuid_lit(s, sp),
            ExprKind::Bytes(s) => Some(texpr(TKind::Bytes(s.as_bytes().to_vec()), Ty::new(Base::Bytes), sp)),
            ExprKind::Bool(b) => Some(texpr(TKind::Bool(*b), Ty::bool(), sp)),
            ExprKind::Null => {
                self.emit(
                    Diagnostic::error("E0302", "`null` can only be used where a nullable value is expected")
                        .primary(sp, "no nullable value is expected here")
                        .help("to test for NULL use `.is_null()` / `.is_some()`; to replace NULL use `x ?? default`"),
                );
                None
            }
            ExprKind::Column(id) => self.column(id, &sp, row),
            ExprKind::Unary { op, expr } => self.unary(*op, expr, sp, row),
            ExprKind::Binary { op, lhs, rhs } => self.binary(*op, lhs, rhs, sp, row),
            ExprKind::Call { name, args } => self.call(name, args, sp, row),
            ExprKind::List(_) => {
                self.emit(
                    Diagnostic::error("E0312", "list literals can only be used with `.in([...])`")
                        .primary(sp, "unexpected list")
                        .help("e.g. `.TrackId.in([1, 2, 3])`"),
                );
                None
            }
            _ => match self.expr(e, row) {
                Val::Scalar(t) => Some(t),
                Val::Error => None,
                Val::Query(_) | Val::Table { .. } => {
                    self.emit(Diagnostic::error("E0312", "expected a value, found a query").primary(sp, "this is a query").note("subqueries are not supported yet"));
                    None
                }
                Val::Db(name) => {
                    self.emit(Diagnostic::error("E0312", format!("expected a value, found database `{name}`")).primary(sp, "this is a database handle"));
                    None
                }
            },
        }
    }

    fn number(&mut self, text: &str, sp: &Span, negated: bool) -> Option<TExpr> {
        let (digits, suffix) = match text.find(|c: char| c.is_ascii_alphabetic()) {
            Some(i) => (&text[..i], &text[i..]),
            None => (text, ""),
        };
        let is_float = digits.contains('.');
        let sign = if negated { "-" } else { "" };
        match suffix {
            "" | "i64" | "i32" if !is_float => {
                let v: Option<i128> = digits.parse::<i128>().ok().map(|v| if negated { -v } else { v });
                let (lo, hi, base) = if suffix == "i32" { (i32::MIN as i128, i32::MAX as i128, Base::I32) } else { (i64::MIN as i128, i64::MAX as i128, Base::I64) };
                match v {
                    Some(v) if v >= lo && v <= hi => Some(texpr(TKind::Int(v as i64), Ty::new(base), sp.clone())),
                    _ => {
                        self.emit(
                            Diagnostic::error("E0313", format!("integer literal `{sign}{digits}` is out of range for `{base}`"))
                                .primary(sp.clone(), format!("`{base}` holds {lo} ..= {hi}")),
                        );
                        None
                    }
                }
            }
            "" | "f64" => {
                let lit = if is_float { format!("{sign}{digits}") } else { format!("{sign}{digits}.0") };
                if !lit.parse::<f64>().is_ok_and(f64::is_finite) {
                    self.emit(Diagnostic::error("E0313", "float literal is out of range for `f64`").primary(sp.clone(), "too large"));
                    return None;
                }
                Some(texpr(TKind::Float(lit), Ty::new(Base::F64), sp.clone()))
            }
            "d" => Some(texpr(TKind::Decimal(format!("{sign}{digits}")), Ty::new(Base::Decimal), sp.clone())),
            _ => {
                self.emit(
                    Diagnostic::error("E0313", format!("`{suffix}` suffix cannot be used on `{digits}`"))
                        .primary(sp.clone(), "integer suffix on a fractional number")
                        .help(format!("use `{digits}` (f64) or `{digits}d` (Decimal)")),
                );
                None
            }
        }
    }

    fn date_parts(s: &str) -> Option<(u32, u32, u32)> {
        let b = s.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let y: u32 = s[0..4].parse().ok()?;
        let m: u32 = s[5..7].parse().ok()?;
        let d: u32 = s[8..10].parse().ok()?;
        if !s[0..4].bytes().all(|c| c.is_ascii_digit()) || !s[5..7].bytes().all(|c| c.is_ascii_digit()) || !s[8..10].bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let leap = (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
        let dim = match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        (1..=dim).contains(&d).then_some((y, m, d))
    }

    fn time_ok(s: &str) -> bool {
        let (hms, frac) = match s.split_once('.') {
            Some((a, f)) => (a, Some(f)),
            None => (s, None),
        };
        let b = hms.as_bytes();
        if b.len() != 8 || b[2] != b':' || b[5] != b':' || !hms.bytes().enumerate().all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit()) {
            return false;
        }
        let h: u32 = hms[0..2].parse().unwrap_or(99);
        let m: u32 = hms[3..5].parse().unwrap_or(99);
        let sec: u32 = hms[6..8].parse().unwrap_or(99);
        let frac_ok = frac.is_none_or(|f| !f.is_empty() && f.len() <= 9 && f.bytes().all(|c| c.is_ascii_digit()));
        h < 24 && m < 60 && sec < 60 && frac_ok
    }

    fn bad_literal(&mut self, kind: &str, sp: Span, expected: &str) -> Option<TExpr> {
        self.emit(Diagnostic::error("E0006", format!("invalid {kind} literal")).primary(sp, format!("expected {expected}")));
        None
    }

    fn date_lit(&mut self, s: &str, sp: Span) -> Option<TExpr> {
        match Self::date_parts(s) {
            Some(_) => Some(texpr(TKind::Date(s.to_string()), Ty::new(Base::Date), sp)),
            None => self.bad_literal("date", sp, "a real calendar date as `YYYY-MM-DD`"),
        }
    }

    /// Canonical text for a time: trailing zeros of the fraction are removed (`12:00:00.500` ->
    /// `12:00:00.5`, `12:00:00.000` -> `12:00:00`) so equal instants compare equal as text.
    fn canonical_time(s: &str) -> String {
        match s.split_once('.') {
            Some((hms, frac)) => {
                let f = frac.trim_end_matches('0');
                if f.is_empty() { hms.to_string() } else { format!("{hms}.{f}") }
            }
            None => s.to_string(),
        }
    }

    fn time_lit(&mut self, s: &str, sp: Span) -> Option<TExpr> {
        if Self::time_ok(s) { Some(texpr(TKind::Time(Self::canonical_time(s)), Ty::new(Base::Time), sp)) } else { self.bad_literal("time", sp, "`HH:MM:SS` or `HH:MM:SS.fff` (24-hour)") }
    }

    fn datetime_lit(&mut self, s: &str, sp: Span) -> Option<TExpr> {
        let ok = s.len() > 11 && matches!(s.as_bytes()[10], b'T' | b' ') && Self::date_parts(&s[..10]).is_some() && Self::time_ok(&s[11..]);
        if ok {
            let norm = format!("{} {}", &s[..10], Self::canonical_time(&s[11..]));
            Some(texpr(TKind::DateTime(norm), Ty::new(Base::DateTime), sp))
        }
        else {
            self.bad_literal("datetime", sp, "`YYYY-MM-DDTHH:MM:SS` (a space instead of `T` also works)")
        }
    }

    fn uuid_lit(&mut self, s: &str, sp: Span) -> Option<TExpr> {
        let groups: Vec<&str> = s.split('-').collect();
        let ok = groups.len() == 5 && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| g.len() == n && g.bytes().all(|c| c.is_ascii_hexdigit()));
        if ok { Some(texpr(TKind::Uuid(s.to_string()), Ty::new(Base::Uuid), sp)) } else { self.bad_literal("uuid", sp, "`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (hex)") }
    }

    fn column(&mut self, id: &Ident, sp: &Span, row: Option<&Row>) -> Option<TExpr> {
        let Some(row) = row else {
            self.emit(
                Diagnostic::error("E0314", format!("`.{}` is a column, but there is no row here", id.name))
                    .primary(sp.clone(), "column outside of a query")
                    .help("columns can be used inside query methods such as `.where(...)` and `.select(...)`"),
            );
            return None;
        };
        let t = &row.table;
        match t.column(&id.name) {
            Some(c) => {
                if let Base::Unmappable(decl) = &c.ty.base {
                    let declared = if decl.is_empty() { "no declared type".to_string() } else { format!("declared as `{decl}`") };
                    self.emit(
                        Diagnostic::error("E0502", format!("column `{}.{}` has a type yqlc cannot map", t.name, c.name))
                            .primary(sp.clone(), declared)
                            .note("supported column types are listed in docs/SPEC.md §7"),
                    );
                    return None;
                }
                Some(texpr(TKind::Column { table: t.name.clone(), name: c.name.clone() }, c.ty.clone(), sp.clone()))
            }
            None => {
                let mut d = Diagnostic::error("E0202", format!("unknown column `{}` on `{}`", id.name, t.name)).primary(id.span.clone(), "no such column");
                if let Some(s) = did_you_mean(&id.name, t.columns.iter().map(|c| c.name.as_str())) {
                    d = d.suggest(format!("did you mean `{s}`?"), id.span.clone(), s, certainty(&id.name, s));
                }
                else {
                    let cols: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
                    d = d.note(format!("`{}` has columns: {}", t.name, cols.join(", ")));
                }
                self.emit(d);
                None
            }
        }
    }

    fn name(&mut self, id: &Ident, row: Option<&Row>) -> Val {
        if self.poisoned.contains(&id.name) && !self.dbs.contains_key(&id.name) && !self.aliases.contains_key(&id.name) {
            return Val::Error;
        }
        if let Some(db) = self.dbs.get(&id.name) {
            db.used.set(true);
            if db.index >= self.visible {
                self.emit(
                    Diagnostic::error("E0203", format!("`{}` is used before it is declared", id.name))
                        .primary(id.span.clone(), "used here")
                        .secondary(db.span.clone(), "declared later here")
                        .help("move the declaration above its first use"),
                );
                return Val::Error;
            }
            return Val::Db(id.name.clone());
        }
        if let Some(a) = self.aliases.get(&id.name) {
            a.used.set(true);
            if a.index >= self.visible {
                let span = a.span.clone();
                self.emit(
                    Diagnostic::error("E0203", format!("alias `{}` is used before it is defined", id.name))
                        .primary(id.span.clone(), "used here")
                        .secondary(span, "defined later here")
                        .help("aliases must be defined above their first use"),
                );
                return Val::Error;
            }
            let (value, index) = (a.value, a.index);
            if self.expanding.len() >= MAX_ALIAS_DEPTH {
                self.emit(
                    Diagnostic::error("E0322", format!("aliases are nested too deeply (more than {MAX_ALIAS_DEPTH} levels)"))
                        .primary(id.span.clone(), "expanding this alias exceeds the limit")
                        .help("flatten the chain of aliases"),
                );
                return Val::Error;
            }
            let saved = self.visible;
            self.visible = index;
            self.expanding.push((id.name.clone(), id.span.clone(), index));
            let v = self.expr(value, row);
            self.expanding.pop();
            self.visible = saved;
            return match v {
                // keep pointing at the alias' body for its own errors, but at the use site for the caller
                Val::Scalar(mut t) => {
                    t.span = id.span.clone();
                    Val::Scalar(t)
                }
                Val::Table { db, table, .. } => Val::Table { db, table, span: id.span.clone() },
                Val::Query(mut q) => {
                    q.source_span = id.span.clone();
                    q.via_alias = Some(id.name.clone());
                    Val::Query(q)
                }
                other => other,
            };
        }
        let candidates: Vec<&str> = self
            .dbs
            .iter()
            .filter(|(_, d)| d.index < self.visible)
            .map(|(n, _)| n.as_str())
            .chain(self.aliases.iter().filter(|(_, a)| a.index < self.visible).map(|(n, _)| n.as_str()))
            .collect();
        let mut d = Diagnostic::error("E0203", format!("cannot find `{}`", id.name)).primary(id.span.clone(), "not found in this scope");
        if let Some(s) = did_you_mean(&id.name, candidates) {
            let s = s.to_string();
            d = d.suggest(format!("did you mean `{s}`?"), id.span.clone(), s, Applicability::MaybeIncorrect);
        }
        else if row.is_some() && id.name.chars().next().is_some_and(|c| c.is_uppercase()) {
            d = d.help(format!("to use a column, write `.{}`", id.name));
        }
        self.emit(d);
        Val::Error
    }

    fn member(&mut self, e: &'p Expr, recv: &'p Expr, name: &Ident, row: Option<&Row>) -> Val {
        if let ExprKind::Column(c) = &recv.kind
            && row.is_some() {
                self.emit(
                    Diagnostic::error("E0110", format!("qualified column `.{}.{}` is not supported yet", c.name, name.name))
                        .primary(e.span.clone(), "joins are planned for a later milestone"),
                );
                return Val::Error;
            }
        match self.expr(recv, row) {
            Val::Error => Val::Error,
            Val::Db(db) => {
                let entry = &self.dbs[&db];
                let Some(tables) = &entry.tables else { return Val::Error };
                match tables.get(&name.name) {
                    Some(t) => Val::Table { db, table: t.clone(), span: e.span.clone() },
                    None => {
                        let mut d = Diagnostic::error("E0201", format!("unknown table `{}` in `{db}`", name.name)).primary(name.span.clone(), "no such table");
                        if let Some(s) = did_you_mean(&name.name, tables.keys().map(|k| k.as_str())) {
                            d = d.suggest(format!("did you mean `{s}`?"), name.span.clone(), s, certainty(&name.name, s));
                        }
                        self.emit(d);
                        Val::Error
                    }
                }
            }
            Val::Scalar(t) => {
                let mut d = Diagnostic::error("E0206", format!("`{}` has no field `{}`", t.ty, name.name)).primary(name.span.clone(), "unknown field");
                if SCALAR_METHODS.contains(&name.name.as_str()) {
                    let at = name.span.end;
                    d = d.suggest("it is a method; call it", at..at, "()", Applicability::MachineApplicable);
                }
                self.emit(d);
                Val::Error
            }
            Val::Query(_) | Val::Table { .. } => {
                let mut d = Diagnostic::error("E0206", format!("queries have no field `{}`", name.name)).primary(name.span.clone(), "unknown field");
                if QUERY_METHODS.contains(&name.name.as_str()) {
                    let at = name.span.end;
                    d = d.suggest("it is a method; call it", at..at, "()", Applicability::MachineApplicable);
                }
                self.emit(d);
                Val::Error
            }
        }
    }

    // ----- query methods ----------------------------------------------------------------------

    fn arg_count(&mut self, name: &Ident, args: &[Arg], n: usize, call: &Span) -> bool {
        if args.len() != n {
            let what = match n {
                0 => "no arguments".to_string(),
                1 => "1 argument".to_string(),
                n => format!("{n} arguments"),
            };
            self.emit(
                Diagnostic::error("E0308", format!("`.{}()` takes {what} but {} were given", name.name, args.len()))
                    .primary(call.clone(), format!("expected {what}")),
            );
            return false;
        }
        true
    }

    fn no_as(&mut self, name: &Ident, args: &[Arg]) -> bool {
        let mut ok = true;
        for a in args {
            if let Some(al) = &a.alias {
                let sp = a.expr.span.end..al.span.end;
                self.emit(
                    Diagnostic::error("E0106", format!("`as` can only name columns in `.select(...)`, not in `.{}(...)`", name.name))
                        .primary(sp.clone(), "unexpected `as`")
                        .suggest("remove it", sp, "", Applicability::MachineApplicable),
                );
                ok = false;
            }
        }
        ok
    }

    fn clause_order(&mut self, name: &Ident, call: &Span, earlier: (&'static str, Span), why: &str) {
        self.emit(
            Diagnostic::error("E0310", format!("`.{}()` must come before `.{}()`", name.name, earlier.0))
                .primary(call.clone(), format!("`.{}()` here", name.name))
                .secondary(earlier.1, format!("`.{}()` was applied first", earlier.0))
                .note(why.to_string())
                .help(format!("move `.{}(...)` before `.{}(...)`", name.name, earlier.0)),
        );
    }

    fn duplicate_clause(&mut self, name: &Ident, call: &Span, prev: Span, help: &str) {
        self.emit(
            Diagnostic::error("E0311", format!("`.{}()` is applied twice", name.name))
                .primary(call.clone(), "second call")
                .secondary(prev, "first call")
                .help(help.to_string()),
        );
    }

    fn redundant(&mut self, marker: &str, marker_span: Span, because: Span, because_msg: &str) {
        self.emit(
            Diagnostic::error("E0306", format!("redundant `.{marker}()`"))
                .primary(marker_span.clone(), format!("`.{marker}()` is not needed"))
                .secondary(because, because_msg.to_string())
                .note("safety markers are only allowed where they acknowledge something; a redundant one is an error")
                .suggest(format!("remove `.{marker}()`"), marker_span, "", Applicability::MachineApplicable),
        );
    }

    fn query_method(&mut self, mut q: QState, name: &Ident, args: &'p [Arg], call: &Span) -> Val {
        let row = Row { table: q.table.clone(), sqlite: self.dbs.get(&q.db).is_some_and(|d| d.dialect == "sqlite") };
        let m = name.name.as_str();
        if !QUERY_METHODS.contains(&m) {
            if FUTURE_QUERY_METHODS.contains(&m) {
                self.emit(Diagnostic::error("E0110", format!("`.{m}()` is not supported yet")).primary(name.span.clone(), "planned for a later milestone"));
            }
            else {
                let mut d = Diagnostic::error("E0206", format!("queries have no method `{m}`")).primary(name.span.clone(), "unknown method");
                if let Some(s) = did_you_mean(m, QUERY_METHODS.iter().copied()) {
                    d = d.suggest(format!("did you mean `.{s}()`?"), name.span.clone(), s, Applicability::MaybeIncorrect);
                }
                else if SCALAR_METHODS.contains(&m) {
                    d = d.help(format!("`.{m}()` works on values; use it on a column, e.g. `.where(.Name.{m}(...))`"));
                }
                self.emit(d);
            }
            return Val::Error;
        }
        if m != "select" && !self.no_as(name, args) {
            return Val::Error;
        }
        // methods that only make sense before row limiting
        if let Some(first) = q.first.clone()
            && !matches!(m, "select" | "all_cols") {
                self.emit(
                    Diagnostic::error("E0310", format!("`.{m}()` cannot follow `.first()`"))
                        .primary(call.clone(), "applied after `.first()`")
                        .secondary(first, "`.first()` must be the last row operation")
                        .help("only `.select(...)` / `.all_cols()` may come after `.first()`"),
                );
                return Val::Error;
            }
        match m {
            "all_rows" => {
                if !self.arg_count(name, args, 0, call) {
                    return Val::Error;
                }
                if let Some(prev) = q.all_rows.clone() {
                    self.duplicate_clause(name, call, prev, "remove the second `.all_rows()`");
                    return Val::Error;
                }
                if let Some(w) = q.first_where.clone() {
                    self.redundant("all_rows", call.clone(), w, "the query is filtered here");
                    return Val::Error;
                }
                if q.has_any_method() {
                    self.emit(
                        Diagnostic::error("E0309", "`.all_rows()` must be called directly on the table")
                            .primary(call.clone(), "called after other methods")
                            .secondary(q.source_span.clone(), "the table")
                            .help(format!("write `{}.all_rows()` and chain the other methods after it", self.text(&q.source_span))),
                    );
                    return Val::Error;
                }
                q.all_rows = Some(call.clone());
            }
            "where" => {
                if !self.arg_count(name, args, 1, call) {
                    return Val::Error;
                }
                let mut ok = true;
                if let Some(c) = q.after_filter_clause() {
                    self.clause_order(name, call, c, "filters run before projection, ordering and limits; YQL requires them first so the code reads in execution order");
                    ok = false;
                }
                if let Some(ar) = q.all_rows.clone() {
                    self.redundant("all_rows", ar, call.clone(), "the query is filtered here");
                    ok = false;
                }
                if !ok {
                    return Val::Error;
                }
                let Some(p) = self.scalar(&args[0].expr, Some(&row)) else { return Val::Error };
                if !self.expect_bool(&p, "a `.where(...)` condition") || !self.row_dependent(&p, "a `.where(...)` condition") {
                    return Val::Error;
                }
                let mut folded = p.clone();
                crate::optimizer::expr(&mut folded);
                match folded.always() {
                    Some(true) => {
                        self.emit(
                            Diagnostic::error("E0321", "this condition is always true, so the query reads every row")
                                .primary(p.span.clone(), "true for every row")
                                .note("a filter that filters nothing would bypass the `.all_rows()` safety rule")
                                .help("if you mean every row, remove the `.where(...)` and call `.all_rows()` on the table"),
                        );
                        return Val::Error;
                    }
                    Some(false) => self.emit(
                        Diagnostic::lint(Lint::Contradiction, "this condition is never true")
                            .primary(p.span.clone(), "false for every row")
                            .note("the query always returns no rows"),
                    ),
                    None => {}
                }
                q.first_where.get_or_insert(call.clone());
                q.wheres.push(p);
            }
            "select" => {
                if args.is_empty() {
                    self.emit(Diagnostic::error("E0308", "`.select()` needs at least one column").primary(call.clone(), "nothing selected"));
                    return Val::Error;
                }
                if let Some(ac) = q.all_cols.clone() {
                    self.redundant("all_cols", ac, call.clone(), "columns are selected here");
                    return Val::Error;
                }
                if let Some((_, prev)) = q.select.clone() {
                    self.duplicate_clause(name, call, prev, "list all columns in a single `.select(...)`");
                    return Val::Error;
                }
                let mut cols: Vec<OutCol> = Vec::new();
                let mut ok = true;
                for a in args {
                    let Some(t) = self.scalar(&a.expr, Some(&row)) else {
                        ok = false;
                        continue;
                    };
                    let out_name = match (&a.alias, &a.expr.kind) {
                        (Some(al), _) => Some((al.name.clone(), al.span.clone())),
                        (None, ExprKind::Column(c)) => Some((c.name.clone(), a.expr.span.clone())),
                        _ => None,
                    };
                    let Some((n, nspan)) = out_name else {
                        let at = a.expr.span.end;
                        self.emit(
                            Diagnostic::error("E0315", "computed columns need a name")
                                .primary(a.expr.span.clone(), "this column has no name")
                                .suggest("name it with `as`", at..at, " as <name>", Applicability::HasPlaceholders),
                        );
                        ok = false;
                        continue;
                    };
                    if let Some(prev) = cols.iter().find(|c| c.name == n) {
                        let prev_span = prev.expr.span.clone();
                        self.emit(
                            Diagnostic::error("E0315", format!("the column name `{n}` is used twice"))
                                .primary(nspan, "second column with this name")
                                .secondary(prev_span, "first one")
                                .help("rename one of them with `as`"),
                        );
                        ok = false;
                        continue;
                    }
                    cols.push(OutCol { expr: t, name: n });
                }
                if !ok {
                    return Val::Error;
                }
                q.select = Some((cols, call.clone()));
            }
            "all_cols" => {
                if !self.arg_count(name, args, 0, call) {
                    return Val::Error;
                }
                if let Some(prev) = q.all_cols.clone() {
                    self.duplicate_clause(name, call, prev, "remove the second `.all_cols()`");
                    return Val::Error;
                }
                if let Some((_, s)) = q.select.clone() {
                    self.redundant("all_cols", call.clone(), s, "columns are already selected here");
                    return Val::Error;
                }
                q.all_cols = Some(call.clone());
            }
            "order_by" => {
                if args.is_empty() {
                    self.emit(Diagnostic::error("E0308", "`.order_by()` needs at least one key").primary(call.clone(), "nothing to order by"));
                    return Val::Error;
                }
                if let Some((_, prev)) = q.order.clone() {
                    self.duplicate_clause(name, call, prev, "pass every key to one call: `.order_by(.A, .B.desc())`");
                    return Val::Error;
                }
                if let Some(c) = q.row_limiting_clause() {
                    self.clause_order(name, call, c, "ordering after limiting would sort an arbitrary subset of rows");
                    return Val::Error;
                }
                let mut keys = Vec::new();
                let mut ok = true;
                for a in args {
                    match self.order_key(&a.expr, &row) {
                        Some(k) => keys.push(k),
                        None => ok = false,
                    }
                }
                if !ok {
                    return Val::Error;
                }
                q.order = Some((keys, call.clone()));
            }
            "limit" | "offset" => {
                if !self.arg_count(name, args, 1, call) {
                    return Val::Error;
                }
                let prev = if m == "limit" { q.limit.as_ref().map(|l| l.1.clone()) } else { q.offset.as_ref().map(|o| o.1.clone()) };
                if let Some(prev) = prev {
                    self.duplicate_clause(name, call, prev, &format!("keep a single `.{m}(...)`"));
                    return Val::Error;
                }
                let Some(n) = self.count_arg(&args[0].expr, Some(&row)) else { return Val::Error };
                if m == "limit" {
                    q.limit = Some((n, call.clone()));
                }
                else {
                    q.offset = Some((n, call.clone()));
                }
            }
            "distinct" => {
                if !self.arg_count(name, args, 0, call) {
                    return Val::Error;
                }
                if let Some(prev) = q.distinct.clone() {
                    self.duplicate_clause(name, call, prev, "remove the second `.distinct()`");
                    return Val::Error;
                }
                if let Some(c) = q.row_limiting_clause() {
                    self.clause_order(name, call, c, "removing duplicates after limiting would return fewer rows than the limit");
                    return Val::Error;
                }
                q.distinct = Some(call.clone());
            }
            "first" => {
                if !self.arg_count(name, args, 0, call) {
                    return Val::Error;
                }
                if let Some((_, l)) = q.limit.clone() {
                    self.emit(
                        Diagnostic::error("E0311", "`.first()` cannot be combined with `.limit(...)`")
                            .primary(call.clone(), "`.first()` already limits to one row")
                            .secondary(l.clone(), "limit set here")
                            .suggest("remove the `.limit(...)`", l, "", Applicability::MachineApplicable),
                    );
                    return Val::Error;
                }
                q.first = Some(call.clone());
            }
            _ => unreachable!("checked against QUERY_METHODS"),
        }
        Val::Query(Box::new(q))
    }

    fn count_arg(&mut self, e: &'p Expr, row: Option<&Row>) -> Option<i64> {
        let t = self.scalar(e, row)?;
        match t.kind {
            TKind::Int(n) if t.ty.base == Base::I64 && n >= 0 => Some(n),
            TKind::Int(_) if t.ty.base == Base::I64 => {
                self.emit(Diagnostic::error("E0313", "row counts cannot be negative").primary(t.span, "negative"));
                None
            }
            _ if t.ty.is_error() => None,
            _ if t.ty.base == Base::I64 => {
                self.emit(
                    Diagnostic::error("E0110", "only integer literals are supported here for now")
                        .primary(t.span, "expected an integer literal")
                        .note("fn parameters (bound placeholders) are planned for a later milestone"),
                );
                None
            }
            _ => {
                self.emit(Diagnostic::error("E0301", format!("expected `i64`, found `{}`", t.ty)).primary(t.span, "row counts are `i64`"));
                None
            }
        }
    }

    fn order_key(&mut self, e: &'p Expr, row: &Row) -> Option<OrderKey> {
        let (inner, desc) = match &e.kind {
            ExprKind::Method { recv, name, args, .. } if (name.name == "desc" || name.name == "asc") && args.is_empty() => (&**recv, name.name == "desc"),
            _ => (e, false),
        };
        let t = self.scalar(inner, Some(row))?;
        if t.ty.is_error() || !self.row_dependent(&t, "an ordering key") {
            return None;
        }
        if !t.ty.base.is_orderable() {
            self.emit(
                Diagnostic::error("E0316", format!("cannot order by a value of type `{}`", t.ty))
                    .primary(t.span.clone(), "not orderable")
                    .note("orderable types are numbers, strings, dates and times"),
            );
            return None;
        }
        Some(OrderKey { expr: t, desc })
    }

    // ----- scalars ----------------------------------------------------------------------------

    /// Filters and ordering keys must depend on the row; constants are mistakes (and in SQL,
    /// `ORDER BY 1` would even mean "the first output column").
    fn row_dependent(&mut self, t: &TExpr, what: &str) -> bool {
        if t.has_column() {
            return true;
        }
        self.emit(
            Diagnostic::error("E0320", format!("{what} does not depend on the row"))
                .primary(t.span.clone(), "this is the same for every row")
                .help("use a column, e.g. `.TrackId`"),
        );
        false
    }

    fn expect_bool(&mut self, t: &TExpr, what: &str) -> bool {
        if t.ty.is_error() {
            return false;
        }
        if t.ty.base != Base::Bool {
            self.emit(Diagnostic::error("E0301", format!("{what} must be `bool`, found `{}`", t.ty)).primary(t.span.clone(), format!("this is `{}`", t.ty)));
            return false;
        }
        if t.ty.nullable {
            let sp = t.span.clone();
            let txt = self.text(&sp).to_string();
            self.emit(
                Diagnostic::error("E0302", format!("{what} must be `bool`, found `bool?`"))
                    .primary(sp.clone(), "may be NULL")
                    .note("in SQL a NULL condition silently drops the row; YQL makes you decide")
                    .suggest("treat NULL as false", sp, format!("({txt} ?? false)"), Applicability::MaybeIncorrect),
            );
            return false;
        }
        true
    }

    /// Reports a nullable operand where a non-null one is required.
    fn not_null(&mut self, t: &TExpr, ctx: &str) -> bool {
        if !t.ty.nullable || t.ty.is_error() {
            return true;
        }
        let sp = t.span.clone();
        let txt = self.text(&sp).to_string();
        let base = t.ty.base.clone();
        let default = match base {
            Base::I32 | Base::I64 => "0",
            Base::F64 => "0.0",
            Base::Decimal => "0d",
            Base::Str(_) => "\"\"",
            Base::Bool => "false",
            _ => "<default>",
        };
        let app = if default == "<default>" { Applicability::HasPlaceholders } else { Applicability::MaybeIncorrect };
        self.emit(
            Diagnostic::error("E0302", format!("`{}` may be NULL and cannot be used {ctx}", t.ty))
                .primary(sp.clone(), format!("this is `{}`", t.ty))
                .note("NULL never compares equal to anything in SQL, so rows would silently disappear or produce NULL")
                .suggest("provide a default for NULL", sp, format!("({txt} ?? {default})"), app)
                .help("or filter NULLs out first with `.is_some()`"),
        );
        false
    }

    /// Suggests a typed literal when a literal's type does not match the other operand.
    fn literal_fix(&self, lit: &TExpr, want: &Base) -> Option<String> {
        match (&lit.kind, want) {
            (TKind::Int(v), Base::Decimal) => Some(format!("{v}d")),
            (TKind::Float(f), Base::Decimal) => Some(format!("{}d", f.strip_suffix(".0").unwrap_or(f))),
            (TKind::Int(v), Base::F64) => Some(format!("{v}.0")),
            (TKind::Int(v), Base::I32) if i32::try_from(*v).is_ok() => Some(format!("{v}i32")),
            (TKind::Int(v), Base::I64) => Some(v.to_string()),
            (TKind::Decimal(d), Base::I64) if !d.contains('.') => Some(d.clone()),
            (TKind::Decimal(d), Base::I32) if !d.contains('.') && d.parse::<i32>().is_ok() => Some(format!("{d}i32")),
            (TKind::Decimal(d), Base::F64) => Some(if d.contains('.') { d.clone() } else { format!("{d}.0") }),
            _ => None,
        }
    }

    fn mismatch(&mut self, op: BinOp, l: &TExpr, r: &TExpr) {
        let mut d = Diagnostic::error("E0301", format!("mismatched types: `{}` {} `{}`", l.ty, op.symbol(), r.ty))
            .primary(r.span.clone(), format!("this is `{}`", r.ty))
            .secondary(l.span.clone(), format!("this is `{}`", l.ty))
            .note("YQL never converts types implicitly");
        let fix = if is_lit(r) { self.literal_fix(r, &l.ty.base).map(|f| (r.span.clone(), f)) } else { None }
            .or_else(|| if is_lit(l) { self.literal_fix(l, &r.ty.base).map(|f| (l.span.clone(), f)) } else { None });
        match fix {
            Some((s, f)) => d = d.suggest(format!("write the literal as `{f}`"), s, f, Applicability::MachineApplicable),
            None => {
                if l.ty.base.is_numeric() && r.ty.base.is_numeric() {
                    let ctor = match &l.ty.base {
                        Base::I32 => "i32",
                        Base::I64 => "i64",
                        Base::F64 => "f64",
                        _ => "Decimal",
                    };
                    let rt = self.text(&r.span).to_string();
                    d = d.suggest(format!("convert explicitly with `{ctor}(...)`"), r.span.clone(), format!("{ctor}({rt})"), Applicability::MaybeIncorrect);
                }
            }
        }
        self.emit(d);
    }

    /// Decimal `+ - *` on constants is computed exactly here, at every optimizer level. Decimal
    /// arithmetic that involves a column runs in floating point on SQLite, so it gets a warning.
    fn decimal_arith(&mut self, e: TExpr, row: Option<&Row>) -> TExpr {
        let TKind::Binary { op, lhs, rhs } = &e.kind else { return e };
        if e.ty.base != Base::Decimal || !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
            return e;
        }
        if let (TKind::Decimal(a), TKind::Decimal(b)) = (&lhs.kind, &rhs.kind) {
            let (a, b) = (Dec::parse(a), Dec::parse(b));
            let exact = a.zip(b).and_then(|(a, b)| match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                _ => None,
            });
            if let Some(v) = exact {
                return texpr(TKind::Decimal(v.to_text()), e.ty.clone(), e.span.clone());
            }
        }
        let inner_warned = |x: &TExpr| matches!(&x.kind, TKind::Binary { op, .. } if x.ty.base == Base::Decimal && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div));
        if row.is_some_and(|r| r.sqlite) && !inner_warned(lhs) && !inner_warned(rhs) {
            self.emit(
                Diagnostic::lint(Lint::InexactDecimal, "this `Decimal` arithmetic is not exact on SQLite")
                    .primary(e.span.clone(), "the result might not be the one you are expecting")
                    .note("SQLite has no exact decimal type and computes this in floating point, e.g. 0.1 + 0.2 = 0.30000000000000004")
                    .note("constant expressions like `0.1d + 0.2d` are computed exactly by yqlc; only values from columns are affected")
                    .help("for money, store whole cents in an `i64` column and divide only for display")
                    .help("compare results with a tolerance, e.g. `.between(x - 0.005d, x + 0.005d)`, instead of `==`")
                    .help("if small rounding errors are fine here, silence this with `#allow(inexact_decimal, \"<why>\")`"),
            );
        }
        e
    }

    /// Integer constant expressions must not overflow their type: SQLite would silently switch
    /// to floating point.
    fn const_fits(&mut self, e: &TExpr) -> bool {
        let ok = match e.const_int() {
            None => true,
            Some(None) => false,
            Some(Some(v)) => e.ty.base != Base::I32 || i32::try_from(v).is_ok(),
        };
        if !ok {
            self.emit(Diagnostic::error("E0313", "integer overflow in constant expression").primary(e.span.clone(), format!("does not fit in `{}`", e.ty.base)));
        }
        ok
    }

    fn unary(&mut self, op: UnOp, inner: &'p Expr, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        if op == UnOp::Neg
            && let ExprKind::Number(text) = &inner.kind {
                return self.number(text, &sp, true);
            }
        let t = self.scalar(inner, row)?;
        if t.ty.is_error() {
            return None;
        }
        match op {
            UnOp::Neg => {
                if !t.ty.base.is_numeric() {
                    self.emit(Diagnostic::error("E0316", format!("cannot negate `{}`", t.ty)).primary(t.span.clone(), "not a number"));
                    return None;
                }
                if !self.not_null(&t, "in arithmetic") {
                    return None;
                }
            }
            UnOp::Not => {
                if !self.expect_bool(&t, "the operand of `!`") {
                    return None;
                }
            }
        }
        let ty = t.ty.clone();
        if let (UnOp::Neg, TKind::Decimal(d)) = (op, &t.kind)
            && let Some(n) = Dec::parse(d).and_then(Dec::checked_neg) {
                return Some(texpr(TKind::Decimal(n.to_text()), ty, sp));
            }
        let out = texpr(TKind::Unary { op, expr: Box::new(t) }, ty, sp);
        if !self.const_fits(&out) {
            return None;
        }
        Some(out)
    }

    fn binary(&mut self, op: BinOp, le: &'p Expr, re: &'p Expr, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        if op == BinOp::Coalesce {
            return self.coalesce(le, re, sp, row);
        }
        if op.is_comparison() && matches!(op, BinOp::Eq | BinOp::Neq)
            && let Some(d) = self.null_comparison(op, le, re, &sp) {
                self.emit(d);
                return None;
            }
        let l = self.scalar(le, row);
        let r = self.scalar(re, row);
        let (l, r) = (l?, r?);
        if l.ty.is_error() || r.ty.is_error() {
            return None;
        }
        let ty = match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod => {
                for t in [&l, &r] {
                    if !t.ty.base.is_numeric() {
                        let mut d = Diagnostic::error("E0316", format!("`{}` cannot be used with `{}`", t.ty, op.symbol())).primary(t.span.clone(), "not a number");
                        if op == BinOp::Add && l.ty.base.is_str() && r.ty.base.is_str() {
                            let os = self.op_span(&l, &r, "+");
                            d = d.suggest("strings are concatenated with `++`", os, "++", Applicability::MachineApplicable);
                        }
                        self.emit(d);
                        return None;
                    }
                }
                if !l.ty.base.same_kind(&r.ty.base) {
                    self.mismatch(op, &l, &r);
                    return None;
                }
                if matches!(op, BinOp::FloorDiv | BinOp::Mod) && !l.ty.base.is_integer() {
                    let mut d = Diagnostic::error("E0316", format!("`{}` only works on integers, found `{}`", op.symbol(), l.ty.base)).primary(sp.clone(), "not an integer operation");
                    if op == BinOp::FloorDiv {
                        let os = self.op_span(&l, &r, "//");
                        d = d.suggest("use `/` for fractional division", os, "/", Applicability::MaybeIncorrect);
                    }
                    self.emit(d);
                    return None;
                }
                if !self.not_null(&l, "in arithmetic") | !self.not_null(&r, "in arithmetic") {
                    return None;
                }
                let mut nullable = false;
                if matches!(op, BinOp::Div | BinOp::FloorDiv | BinOp::Mod) {
                    let zero = match &r.kind {
                        TKind::Float(f) | TKind::Decimal(f) => f.parse::<f64>().is_ok_and(|v| v == 0.0),
                        _ => r.const_int() == Some(Some(0)),
                    };
                    if zero {
                        self.emit(Diagnostic::error("E0317", "division by zero").primary(r.span.clone(), "this is zero"));
                        return None;
                    }
                    // SQL returns NULL when dividing by zero, so a divisor that is not a known
                    // nonzero constant makes the result nullable.
                    nullable = !(is_lit(&r) || r.const_int().is_some());
                }
                let out = texpr(TKind::Binary { op, lhs: Box::new(l.clone()), rhs: Box::new(r.clone()) }, Ty::new(l.ty.base.clone()), sp.clone());
                if !self.const_fits(&out) {
                    return None;
                }
                Ty { base: l.ty.base.clone(), nullable }
            }
            BinOp::Concat => {
                for t in [&l, &r] {
                    if !t.ty.base.is_str() {
                        self.emit(
                            Diagnostic::error("E0316", format!("`++` concatenates strings, found `{}`", t.ty))
                                .primary(t.span.clone(), "not a string")
                                .help("convert it first with `String(...)`"),
                        );
                        return None;
                    }
                }
                if !self.not_null(&l, "in `++`") | !self.not_null(&r, "in `++`") {
                    return None;
                }
                let len = match (&l.ty.base, &r.ty.base) {
                    (Base::Str(Some(a)), Base::Str(Some(b))) => a.checked_add(*b),
                    _ => None,
                };
                Ty::new(Base::Str(len))
            }
            BinOp::Eq | BinOp::Neq | BinOp::Lt | BinOp::Lte | BinOp::Gt | BinOp::Gte => {
                if !l.ty.base.same_kind(&r.ty.base) {
                    self.mismatch(op, &l, &r);
                    return None;
                }
                let ordering = !matches!(op, BinOp::Eq | BinOp::Neq);
                if ordering && !l.ty.base.is_orderable() {
                    self.emit(
                        Diagnostic::error("E0316", format!("`{}` cannot be compared with `{}`", l.ty.base, op.symbol()))
                            .primary(sp.clone(), "not orderable")
                            .note("only numbers, strings, dates and times can be ordered"),
                    );
                    return None;
                }
                if l.ty.base == Base::Json {
                    self.emit(Diagnostic::error("E0316", "`Json` values cannot be compared").primary(sp.clone(), "comparison of Json"));
                    return None;
                }
                if !self.not_null(&l, "in a comparison") | !self.not_null(&r, "in a comparison") {
                    return None;
                }
                if !ordering && l.ty.base == Base::F64 {
                    self.emit(
                        Diagnostic::lint(Lint::FloatEquality, format!("comparing `f64` values with `{}`", op.symbol()))
                            .primary(sp.clone(), "floating point values are rarely exactly equal")
                            .help("compare with a tolerance, e.g. `abs(a - b) < 0.000001`, or use `Decimal`"),
                    );
                }
                Ty::bool()
            }
            BinOp::And | BinOp::Or => {
                let what = if op == BinOp::And { "an operand of `&&`" } else { "an operand of `||`" };
                if !self.expect_bool(&l, what) | !self.expect_bool(&r, what) {
                    return None;
                }
                Ty::bool()
            }
            BinOp::Coalesce => unreachable!("handled above"),
        };
        let e = texpr(TKind::Binary { op, lhs: Box::new(l), rhs: Box::new(r) }, ty, sp);
        Some(self.decimal_arith(e, row))
    }

    /// Span of the operator token between two operands (for fix-its).
    fn op_span(&self, l: &TExpr, r: &TExpr, op: &str) -> Span {
        let between = self.text(&(l.span.end..r.span.start));
        match between.find(op) {
            Some(i) => l.span.end + i..l.span.end + i + op.len(),
            None => l.span.end..r.span.start,
        }
    }

    fn null_comparison(&self, op: BinOp, le: &Expr, re: &Expr, sp: &Span) -> Option<Diagnostic> {
        let other = match (&le.kind, &re.kind) {
            (_, ExprKind::Null) => le,
            (ExprKind::Null, _) => re,
            _ => return None,
        };
        let txt = self.text(&other.span);
        let txt = if is_atomic_syntax(other) { txt.to_string() } else { format!("({txt})") };
        let (method, means) = if op == BinOp::Eq { ("is_null", "is NULL") } else { ("is_some", "is not NULL") };
        Some(
            Diagnostic::error("E0302", format!("comparing with `null` using `{}`", op.symbol()))
                .primary(sp.clone(), "in SQL this is never true")
                .suggest(format!("to check whether the value {means}, use `.{method}()`"), sp.clone(), format!("{txt}.{method}()"), Applicability::MachineApplicable),
        )
    }

    fn coalesce(&mut self, le: &'p Expr, re: &'p Expr, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        if matches!(re.kind, ExprKind::Null) {
            self.emit(Diagnostic::error("E0302", "`?? null` has no effect").primary(re.span.clone(), "the default is NULL").help("remove `?? null`"));
            return None;
        }
        let l = self.scalar(le, row);
        let r = self.scalar(re, row);
        let (l, r) = (l?, r?);
        if l.ty.is_error() || r.ty.is_error() {
            return None;
        }
        if !l.ty.base.same_kind(&r.ty.base) {
            self.mismatch(BinOp::Coalesce, &l, &r);
            return None;
        }
        if !l.ty.nullable {
            let os = self.op_span(&l, &r, "??");
            self.emit(
                Diagnostic::lint(Lint::UselessDefault, format!("`??` on a value that is never NULL (`{}`)", l.ty))
                    .primary(l.span.clone(), "this can never be NULL")
                    .suggest("remove the default", os.start..r.span.end, "", Applicability::MachineApplicable),
            );
        }
        let base = match (&l.ty.base, &r.ty.base) {
            (Base::Str(Some(a)), Base::Str(Some(b))) => Base::Str(Some(*a.max(b))),
            (Base::Str(_), Base::Str(_)) => Base::Str(None),
            (b, _) => b.clone(),
        };
        let ty = Ty { base, nullable: r.ty.nullable };
        Some(texpr(TKind::Binary { op: BinOp::Coalesce, lhs: Box::new(l), rhs: Box::new(r) }, ty, sp))
    }

    fn call(&mut self, name: &Ident, args: &'p [Arg], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let n = name.name.as_str();
        if !FUNCTIONS.contains(&n) {
            if FUTURE_FUNCTIONS.contains(&n) {
                self.emit(Diagnostic::error("E0110", format!("`{n}(...)` is not supported yet")).primary(name.span.clone(), "planned for a later milestone"));
            }
            else {
                let mut d = Diagnostic::error("E0203", format!("cannot find function `{n}`")).primary(name.span.clone(), "unknown function");
                if let Some(s) = did_you_mean(n, FUNCTIONS.iter().copied()) {
                    d = d.suggest(format!("did you mean `{s}`?"), name.span.clone(), s, Applicability::MaybeIncorrect);
                }
                self.emit(d);
            }
            return None;
        }
        if !self.no_as(name, args) || !self.arg_count(name, args, 1, &sp) {
            return None;
        }
        let t = self.scalar(&args[0].expr, row)?;
        if t.ty.is_error() {
            return None;
        }
        if n == "abs" {
            if !t.ty.base.is_numeric() {
                self.emit(Diagnostic::error("E0316", format!("`abs` needs a number, found `{}`", t.ty)).primary(t.span.clone(), "not a number"));
                return None;
            }
            if !self.not_null(&t, "in `abs`") {
                return None;
            }
            let min = if t.ty.base == Base::I32 { i64::from(i32::MIN) } else { i64::MIN };
            if t.const_int() == Some(Some(min)) {
                self.emit(Diagnostic::error("E0313", "integer overflow in constant expression").primary(sp, format!("`abs` of the smallest `{}` does not fit", t.ty.base)));
                return None;
            }
            let ty = t.ty.clone();
            return Some(texpr(TKind::Func { func: Func::Abs, args: vec![t] }, ty, sp));
        }
        let to = match n {
            "i32" => Base::I32,
            "i64" => Base::I64,
            "f64" => Base::F64,
            "Decimal" => Base::Decimal,
            _ => Base::Str(None),
        };
        if t.ty.base.same_kind(&to) {
            let inner = self.text(&args[0].expr.span).to_string();
            let inner = if is_atomic_syntax(&args[0].expr) { inner } else { format!("({inner})") };
            self.emit(
                Diagnostic::error("E0319", format!("`{}` is already `{}`", self.text(&args[0].expr.span), t.ty.base))
                    .primary(sp.clone(), "redundant conversion")
                    .suggest("remove the conversion", sp, inner, Applicability::MachineApplicable),
            );
            return None;
        }
        let from = &t.ty.base;
        let allowed = match &to {
            Base::Str(_) => !matches!(from, Base::Bytes | Base::Json | Base::Bool),
            Base::I32 => false,
            _ => from.is_numeric(),
        };
        if !allowed {
            let why = match (&to, from) {
                (Base::I32, _) => "narrowing to `i32` is not supported yet: SQLite cannot detect the overflow",
                (_, Base::Str(_)) => "parsing strings into numbers is not supported: SQLite silently turns invalid text into 0",
                _ => "these types cannot be converted",
            };
            self.emit(Diagnostic::error("E0316", format!("cannot convert `{}` to `{to}`", t.ty)).primary(sp, "unsupported conversion").note(why));
            return None;
        }
        let ty = Ty { base: to.clone(), nullable: t.ty.nullable };
        Some(texpr(TKind::Cast { expr: Box::new(t), to }, ty, sp))
    }

    fn scalar_method(&mut self, t: TExpr, name: &Ident, args: &'p [Arg], whole: &'p Expr, row: Option<&Row>) -> Val {
        match self.scalar_method_inner(t, name, args, whole, row) {
            Some(t) => Val::Scalar(t),
            None => Val::Error,
        }
    }

    fn scalar_method_inner(&mut self, t: TExpr, name: &Ident, args: &'p [Arg], whole: &'p Expr, row: Option<&Row>) -> Option<TExpr> {
        let m = name.name.as_str();
        let sp = whole.span.clone();
        if t.ty.is_error() {
            return None;
        }
        if !SCALAR_METHODS.contains(&m) {
            if m == "desc" || m == "asc" {
                self.emit(Diagnostic::error("E0312", format!("`.{m}()` can only be used inside `.order_by(...)`")).primary(name.span.clone(), "not in an ordering"));
            }
            else if FUTURE_SCALAR_METHODS.contains(&m) {
                self.emit(Diagnostic::error("E0110", format!("`.{m}()` is not supported yet")).primary(name.span.clone(), "planned for a later milestone"));
            }
            else if m == "unwrap" || m == "expect" {
                self.emit(
                    Diagnostic::error("E0206", format!("there is no `.{m}()` in YQL"))
                        .primary(name.span.clone(), "nullable values cannot be unwrapped")
                        .help("use `x ?? default`, or filter with `.is_some()` first"),
                );
            }
            else {
                let mut d = Diagnostic::error("E0206", format!("`{}` has no method `{m}`", t.ty)).primary(name.span.clone(), "unknown method");
                if let Some(s) = did_you_mean(m, SCALAR_METHODS.iter().copied()) {
                    d = d.suggest(format!("did you mean `.{s}()`?"), name.span.clone(), s, Applicability::MaybeIncorrect);
                }
                else if QUERY_METHODS.contains(&m) {
                    d = d.help(format!("`.{m}()` is a query method, but this is a value"));
                }
                self.emit(d);
            }
            return None;
        }
        if !self.no_as(name, args) {
            return None;
        }
        let call = whole.span.clone();
        let want_str = |s: &mut Self, t: &TExpr| -> bool {
            if t.ty.base.is_str() {
                true
            }
            else {
                s.emit(Diagnostic::error("E0316", format!("`.{m}()` works on strings, found `{}`", t.ty)).primary(t.span.clone(), "not a string"));
                false
            }
        };
        match m {
            "is_null" | "is_some" => {
                if !self.arg_count(name, args, 0, &call) {
                    return None;
                }
                if !t.ty.nullable {
                    self.emit(
                        Diagnostic::lint(Lint::UselessNullCheck, format!("`.{m}()` on a value that is never NULL (`{}`)", t.ty))
                            .primary(t.span.clone(), "this can never be NULL")
                            .note(format!("the check is always {}", if m == "is_null" { "false" } else { "true" })),
                    );
                }
                Some(texpr(TKind::IsNull { expr: Box::new(t), negated: m == "is_some" }, Ty::bool(), sp))
            }
            "len" | "lower" | "upper" | "trim" => {
                if !self.arg_count(name, args, 0, &call) || !want_str(self, &t) || !self.not_null(&t, &format!("with `.{m}()`")) {
                    return None;
                }
                let ascii_literal = matches!(&t.kind, TKind::Str(v) if v.is_ascii());
                if matches!(m, "lower" | "upper") && row.is_some_and(|r| r.sqlite) && !ascii_literal {
                    self.emit(
                        Diagnostic::lint(Lint::AsciiCaseMapping, format!("`.{m}()` only changes ASCII letters on SQLite"))
                            .primary(name.span.clone(), "non-ASCII letters are left unchanged")
                            .note(format!("on SQLite, `\"É\".{m}()` keeps `É` as it is, unlike Postgres and MySQL"))
                            .help("if the text is ASCII-only, silence this with `#allow(ascii_case_mapping, \"<why>\")`"),
                    );
                }
                let (func, ty) = match m {
                    "len" => (Func::Length, Ty::new(Base::I64)),
                    "lower" => (Func::Lower, t.ty.clone()),
                    "upper" => (Func::Upper, t.ty.clone()),
                    _ => (Func::Trim, t.ty.clone()),
                };
                Some(texpr(TKind::Func { func, args: vec![t] }, ty, sp))
            }
            "contains" | "starts_with" | "ends_with" => {
                if !self.arg_count(name, args, 1, &call) || !want_str(self, &t) || !self.not_null(&t, &format!("with `.{m}()`")) {
                    return None;
                }
                let p = self.scalar(&args[0].expr, row)?;
                if p.ty.is_error() || !want_str(self, &p) || !self.not_null(&p, &format!("as the argument of `.{m}()`")) {
                    return None;
                }
                let kind = match m {
                    "contains" => StrMatch::Contains,
                    "starts_with" => StrMatch::StartsWith,
                    _ => StrMatch::EndsWith,
                };
                Some(texpr(TKind::StrMatch { kind, expr: Box::new(t), pat: Box::new(p) }, Ty::bool(), sp))
            }
            "like" => {
                if !self.arg_count(name, args, 1, &call) || !want_str(self, &t) || !self.not_null(&t, "with `.like()`") {
                    return None;
                }
                let p = self.scalar(&args[0].expr, row)?;
                let TKind::Str(pattern) = &p.kind else {
                    if !p.ty.is_error() {
                        self.emit(
                            Diagnostic::error("E0110", "`.like()` with a non-literal pattern is not supported yet")
                                .primary(p.span.clone(), "expected a string literal")
                                .help("use `.contains(...)`, `.starts_with(...)` or `.ends_with(...)`; they escape their argument"),
                        );
                    }
                    return None;
                };
                if let Some(bad) = like_pattern_error(pattern) {
                    self.emit(Diagnostic::error("E0006", "invalid like pattern").primary(p.span.clone(), bad).note("in patterns `%` matches any text, `_` one character, and `\\` escapes `%`, `_` or `\\`"));
                    return None;
                }
                Some(texpr(TKind::Like { expr: Box::new(t), pattern: pattern.clone() }, Ty::bool(), sp))
            }
            "truncate" => {
                if !self.arg_count(name, args, 1, &call) || !want_str(self, &t) || !self.not_null(&t, "with `.truncate()`") {
                    return None;
                }
                let n = self.count_arg(&args[0].expr, row)?;
                let len = n as u64;
                Some(texpr(TKind::Truncate { expr: Box::new(t), len }, Ty::new(Base::Str(Some(len))), sp))
            }
            "in" => {
                if !self.arg_count(name, args, 1, &call) || !self.not_null(&t, "with `.in()`") {
                    return None;
                }
                let ExprKind::List(items) = &args[0].expr.kind else {
                    self.emit(
                        Diagnostic::error("E0110", "`.in(...)` only accepts a list literal for now")
                            .primary(args[0].expr.span.clone(), "expected `[a, b, ...]`")
                            .note("subqueries are planned for a later milestone"),
                    );
                    return None;
                };
                if items.is_empty() {
                    self.emit(Diagnostic::error("E0318", "`.in([])` with an empty list is always false").primary(args[0].expr.span.clone(), "empty list"));
                    return None;
                }
                if t.ty.base == Base::Json {
                    self.emit(Diagnostic::error("E0316", "`Json` values cannot be compared").primary(t.span.clone(), "Json"));
                    return None;
                }
                let mut out = Vec::new();
                let mut ok = true;
                for it in items {
                    let Some(v) = self.scalar(it, row) else {
                        ok = false;
                        continue;
                    };
                    if v.ty.is_error() {
                        ok = false;
                    }
                    else if !v.ty.base.same_kind(&t.ty.base) {
                        self.mismatch(BinOp::Eq, &t, &v);
                        ok = false;
                    }
                    else if !self.not_null(&v, "in an `.in([...])` list") {
                        ok = false;
                    }
                    else {
                        out.push(v);
                    }
                }
                if !ok {
                    return None;
                }
                if t.ty.base == Base::F64 {
                    self.emit(
                        Diagnostic::lint(Lint::FloatEquality, "comparing `f64` values with `.in([...])`")
                            .primary(sp.clone(), "floating point values are rarely exactly equal")
                            .help("use `Decimal`, or compare ranges with `.between(lo, hi)`"),
                    );
                }
                Some(texpr(TKind::InList { expr: Box::new(t), items: out }, Ty::bool(), sp))
            }
            "between" => {
                if !self.arg_count(name, args, 2, &call) {
                    return None;
                }
                let lo = self.scalar(&args[0].expr, row);
                let hi = self.scalar(&args[1].expr, row);
                let (lo, hi) = (lo?, hi?);
                if lo.ty.is_error() || hi.ty.is_error() {
                    return None;
                }
                if !t.ty.base.is_orderable() {
                    self.emit(Diagnostic::error("E0316", format!("`{}` is not orderable", t.ty)).primary(t.span.clone(), "cannot use `.between()`"));
                    return None;
                }
                for b in [&lo, &hi] {
                    if !b.ty.base.same_kind(&t.ty.base) {
                        self.mismatch(BinOp::Gte, &t, b);
                        return None;
                    }
                }
                if !self.not_null(&t, "with `.between()`") | !self.not_null(&lo, "as a bound") | !self.not_null(&hi, "as a bound") {
                    return None;
                }
                Some(texpr(TKind::Between { expr: Box::new(t), lo: Box::new(lo), hi: Box::new(hi) }, Ty::bool(), sp))
            }
            _ => unreachable!("checked against SCALAR_METHODS"),
        }
    }
}

/// Syntax that binds tighter than any operator, so it can be used as an operand without parentheses.
fn is_atomic_syntax(e: &Expr) -> bool {
    !matches!(e.kind, ExprKind::Binary { .. } | ExprKind::Unary { .. })
}

/// Validates a YQL like pattern: `\` may only escape `%`, `_` or `\`.
pub fn like_pattern_error(p: &str) -> Option<String> {
    let mut it = p.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('%' | '_' | '\\') => {}
                Some(o) => return Some(format!("`\\{o}` is not a valid escape")),
                None => return Some("pattern ends with a lone `\\`".to_string()),
            }
        }
    }
    None
}

pub fn check(src: &str, prog: &Program, loader: &dyn SchemaLoader, syntax_errors: bool) -> Checked {
    Checker::new(src, loader).check_program(prog, syntax_errors)
}
