//! Name resolution, strict type checking and the query safety rules (docs/SPEC.md §3, §4, §6, §7, §8, §9).
//!
//! - `mod.rs`: items, scopes, names, functions
//! - `query.rs`: query methods, joins, grouping, firing
//! - `scalar.rs`: literals, operators, functions and methods on values
mod query;
mod scalar;

use crate::ast::*;
use crate::decimal::Dec;
use crate::diag::{Applicability, Diagnostic, Lint, Span, did_you_mean};
use crate::ir::*;
use crate::schema::{Schema, Table};
use crate::types::{Base, Ty};
use query::QState;
use scalar::is_atomic_syntax;
pub use scalar::like_pattern_error;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

/// Loads the schema for `#Name = dialect("conn")`.
pub trait SchemaLoader {
    fn load(&self, dialect: &str, conn: &str) -> Result<Schema, String>;

    /// Runs a read-only `SELECT COUNT(*) …` for the row-impact report (docs/SPEC.md §11).
    fn count(&self, _dialect: &str, _conn: &str, _sql: &str) -> Result<i64, String> {
        Err("counting rows is not supported for this database".to_string())
    }
}

const MAX_ALIAS_DEPTH: usize = 32;
const MAX_EXPANSION: usize = 100_000;
const DIALECTS: &[&str] = &["sqlite", "postgres", "mysql", "tsql"];
const QUERY_METHODS: &[&str] = &[
    "all_rows", "all_cols", "where", "select", "order_by", "limit", "offset", "distinct", "first", "join", "left_join", "right_join", "full_join", "cross_join",
    "group_by", "insert", "update", "delete", "returning", "on_conflict", "ignore",
];
const FUTURE_QUERY_METHODS: &[&str] = &["union", "union_all", "intersect", "except", "exists", "drop", "truncate", "add_column", "rename_column", "drop_column", "add_index"];
const SCALAR_METHODS: &[&str] = &["is_null", "is_some", "len", "lower", "upper", "trim", "contains", "starts_with", "ends_with", "like", "truncate", "in", "between"];
const FUTURE_SCALAR_METHODS: &[&str] = &["substr", "repeat", "year", "month", "day", "hour", "minute", "second", "date", "diff_days", "over"];
const AGGREGATES: &[&str] = &["count", "sum", "avg", "min", "max"];
const FUNCTIONS: &[&str] = &["i32", "i64", "f64", "Decimal", "String", "abs", "count", "sum", "avg", "min", "max"];
const FUTURE_FUNCTIONS: &[&str] = &[
    "now", "today", "days", "hours", "minutes", "seconds", "months", "years", "ceil", "floor", "round", "greatest", "least", "row_number", "raw", "Date", "Time",
    "DateTime", "bool", "Bytes", "Uuid", "Json",
];
const SCALAR_TYPES: &[&str] = &["i32", "i64", "f64", "Decimal", "bool", "String", "Date", "Time", "DateTime", "Bytes", "Uuid", "Json"];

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

struct FnEntry<'p> {
    def: &'p FnDef,
    index: usize,
    used: Cell<bool>,
}

/// A table in a query: `name` is how it is written in YQL, `alias` how it is named in SQL
/// (different when a table is joined twice).
#[derive(Clone)]
struct Source {
    name: String,
    alias: String,
    table: Rc<Table>,
    /// All columns are nullable because of an outer join.
    nullable: bool,
}

/// Whether aggregates may appear, and if so whether they run per group or over all rows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AggCtx {
    Forbidden(&'static str),
    Grouped,
    Whole,
}

/// What `.Col`, lambda parameters and aggregates refer to inside a query method.
#[derive(Clone)]
struct Row {
    sources: Vec<Source>,
    /// The query's database is SQLite (no exact decimals, ASCII-only case mapping).
    sqlite: bool,
    /// Lambda parameter name -> index into `sources`.
    lambda: Vec<(String, usize)>,
    /// Checking a join condition: `T? == T` between bare columns is allowed.
    on_cond: bool,
    agg: AggCtx,
    /// Output columns visible to a `.where` after `.group_by` (HAVING).
    outputs: Vec<OutCol>,
}

/// A parameter type: a value, or a query over one table.
#[derive(Clone)]
enum PType {
    Value(Ty),
    Query { db: String, table: Rc<Table> },
}

enum LocalKind<'p> {
    Value(TExpr),
    Query(Val),
    /// `alias` inside a fn body; `order` is its position, for define-before-use.
    Alias(&'p Expr, usize),
}

struct Local<'p> {
    kind: LocalKind<'p>,
    span: Span,
    used: Cell<bool>,
}

#[derive(Clone)]
enum Val {
    Scalar(TExpr),
    Query(Box<QState>),
    Db(String),
    Table { db: String, table: Rc<Table>, span: Span },
    /// A lambda parameter: one of the query's tables.
    RowRef(usize),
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
    /// Every `#allow(lint, "reason")`: (lint, reason, byte offset), for the manifest.
    pub allows: Vec<(String, String, usize)>,
    pub thresholds: Vec<Threshold>,
    /// `#impact on;` / `#impact off;`, if given.
    pub impact: Option<bool>,
}

pub struct Checker<'p, 'l> {
    src: &'p str,
    loader: &'l dyn SchemaLoader,
    dbs: HashMap<String, DbEntry>,
    db_order: Vec<String>,
    aliases: HashMap<String, AliasEntry<'p>>,
    fns: HashMap<String, FnEntry<'p>>,
    /// Parameters and local aliases of the fn being checked or expanded.
    locals: HashMap<String, Local<'p>>,
    /// While expanding a local alias, only local aliases defined before it are visible.
    local_alias_limit: usize,
    diags: Vec<Diagnostic>,
    /// Only items with an index below this are visible (no forward references; alias hygiene).
    visible: usize,
    /// Aliases and fns currently being expanded: (description such as "alias `x`", use-site
    /// span, item index).
    expanding: Vec<(String, Span, usize)>,
    /// Names defined by unsupported items (already reported); uses are silently poisoned.
    poisoned: std::collections::HashSet<String>,
    syntax_errors: Vec<usize>,
    /// Source span of the item being checked.
    item_span: Span,
    /// The current item used something whose definition already failed (reported there).
    poisoned_use: bool,
    /// Expression nodes copied by inlining in the current item (see `spend`).
    expansion: usize,
    expansion_reported: bool,
    any_expansion_cut: bool,
    file_lints: Vec<(Lint, crate::diag::Level)>,
    item_lints: HashMap<usize, Vec<(Lint, crate::diag::Level)>>,
    allows: Vec<(String, String, usize)>,
    thresholds: Vec<Threshold>,
    impact: Option<bool>,
}

/// The rows a statement returns, for checking return annotations.
struct ResultShape<'a> {
    cols: &'a [OutCol],
    one: bool,
}

/// `#warn rows > N;` / `#deny ratio > R;` (docs/SPEC.md §2, §11).
#[derive(Debug, Clone, PartialEq)]
pub struct Threshold {
    pub deny: bool,
    /// `rows` (absolute) or, if false, `ratio` (share of the table, 0..=1).
    pub rows: bool,
    pub value: f64,
    pub text: String,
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

/// Whether a value of type `actual` may be passed where `expected` is required: same type,
/// non-null into nullable is fine, and a shorter string fits a longer one.
fn fits(actual: &Ty, expected: &Ty) -> bool {
    if actual.nullable && !expected.nullable {
        return false;
    }
    match (&actual.base, &expected.base) {
        (Base::Str(a), Base::Str(e)) => match (a, e) {
            (_, None) => true,
            (Some(a), Some(e)) => a <= e,
            (None, Some(_)) => false,
        },
        (a, e) => a == e,
    }
}

impl<'p, 'l> Checker<'p, 'l> {
    pub fn new(src: &'p str, loader: &'l dyn SchemaLoader) -> Self {
        Self {
            src,
            loader,
            dbs: HashMap::new(),
            db_order: Vec::new(),
            aliases: HashMap::new(),
            fns: HashMap::new(),
            locals: HashMap::new(),
            local_alias_limit: usize::MAX,
            diags: Vec::new(),
            visible: 0,
            expanding: Vec::new(),
            poisoned: std::collections::HashSet::new(),
            syntax_errors: Vec::new(),
            item_span: 0..0,
            poisoned_use: false,
            expansion: 0,
            expansion_reported: false,
            any_expansion_cut: false,
            file_lints: Vec::new(),
            item_lints: HashMap::new(),
            allows: Vec::new(),
            thresholds: Vec::new(),
            impact: None,
        }
    }

    fn text(&self, span: &Span) -> &'p str {
        self.src.get(span.clone()).unwrap_or("")
    }

    fn emit(&mut self, mut d: Diagnostic) {
        if let Some((name, use_span, _)) = self.expanding.first() {
            // Errors inside an alias or fn body point at the body; show where it was used too.
            if d.labels.iter().all(|l| l.span != *use_span) {
                d = d.secondary(use_span.clone(), format!("in this use of {name}"));
            }
        }
        // lints follow the attributes of the item where the code is written
        if let Some((_, _, index)) = self.expanding.last() {
            d.item = Some(*index);
        }
        // A fix that edits code outside the current statement (inside a shared alias or fn body)
        // may be right for this use and wrong for another one, so it is never applied blindly.
        let item = self.item_span.clone();
        let inside = |s: &Span| s.start >= item.start && s.end <= item.end;
        for h in &mut d.helps {
            if let Some(s) = &mut h.suggestion
                && s.applicability == Applicability::MachineApplicable
                && (!self.expanding.is_empty() || !inside(&s.span))
            {
                s.applicability = Applicability::MaybeIncorrect;
            }
        }
        self.diags.push(d);
    }

    /// Inlining aliases and fns copies expressions; a statement may copy at most
    /// `MAX_EXPANSION` nodes, so nesting that doubles the size each level cannot explode.
    fn spend(&mut self, nodes: usize, at: &Span) -> bool {
        if self.expansion > MAX_EXPANSION {
            return false;
        }
        self.expansion += nodes;
        if self.expansion <= MAX_EXPANSION {
            return true;
        }
        self.any_expansion_cut = true;
        if !self.expansion_reported {
            self.expansion_reported = true;
            self.emit(
                Diagnostic::error("E0330", "this statement expands to too large an expression")
                    .primary(at.clone(), "the limit was exceeded while inlining this")
                    .note(format!("aliases and fns are copied where they are used; this statement would copy more than {MAX_EXPANSION} expression nodes"))
                    .help("an alias or fn that uses a parameter several times doubles in size with each nesting level; restructure it"),
            );
        }
        false
    }

    /// After an expansion limit was reported, expand nothing more in this statement.
    fn stop_expanding(&mut self) {
        self.expansion = MAX_EXPANSION + 1;
        self.expansion_reported = true;
        self.any_expansion_cut = true;
    }

    fn is_sqlite(&self, db: &str) -> bool {
        self.dbs.get(db).is_some_and(|d| d.dialect == "sqlite")
    }

    /// `syntax_errors`: offsets of lexer and parser errors. With any of them, statements may have
    /// been skipped, so "never used" lints would be unreliable.
    pub fn check_program(mut self, prog: &'p Program, syntax_errors: &[usize]) -> Checked {
        self.syntax_errors = syntax_errors.to_vec();
        let syntax_errors = !syntax_errors.is_empty();
        let mut stmts = Vec::new();
        for (i, item) in prog.items.iter().enumerate() {
            self.visible = i;
            self.expansion = 0;
            self.expansion_reported = false;
            self.poisoned_use = false;
            self.item_span = item.span.clone();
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
                ItemKind::Fire { expr, bang } => match self.fire(expr, bang) {
                    Some((db, kind, one)) => stmts.push(Stmt { db, kind, item: i, span: expr.span.clone(), export: None, tx: None, one }),
                    None => self.ensure_error(before, &item.span),
                },
                ItemKind::Tx { db, stmts: body, close } => self.tx_item(i, db, body, close, &mut stmts),
                ItemKind::Threshold { level, metric, value, value_span } => self.threshold_item(level, metric, value, value_span),
                ItemKind::Impact { on } => {
                    if self.impact.is_some() {
                        self.emit(Diagnostic::error("E0338", "`#impact` is set more than once").primary(item.span.clone(), "second `#impact`").help("keep one `#impact on;` or `#impact off;`"));
                    }
                    self.impact = Some(*on);
                }
                ItemKind::Bare { expr } => self.bare(expr),
                ItemKind::Unsupported { name } => {
                    if let Some(n) = name {
                        self.poisoned.insert(n.name.clone());
                    }
                }
                ItemKind::Fn(def) => match self.fn_item(i, def) {
                    Some(stmt) => stmts.push(stmt),
                    None if def.bang.is_some() => self.ensure_error(before, &item.span),
                    None => {}
                },
            }
            for d in &mut self.diags[before..] {
                d.item.get_or_insert(i);
            }
        }
        // unused bindings
        let mut unused: Vec<(usize, Diagnostic)> = Vec::new();
        // after a cut-off expansion, some definitions were never reached, so "unused" would be wrong
        if !syntax_errors && !self.any_expansion_cut {
            for (name, a) in &self.aliases {
                if !a.used.get() {
                    let mut d = Diagnostic::lint(Lint::UnusedAlias, format!("alias `{name}` is never used"))
                        .primary(a.span.clone(), "defined here")
                        .help("remove it, or use it in a fired statement");
                    d.item = Some(a.index);
                    unused.push((a.span.start, d));
                }
            }
            for (name, f) in &self.fns {
                if f.def.bang.is_none() && !f.used.get() {
                    let mut d = Diagnostic::lint(Lint::UnusedFn, format!("function `{name}` is never used"))
                        .primary(f.def.name.span.clone(), "defined here")
                        .help("a fn without `!` is only inlined where it is called; fire its body with `!` to export it as a prepared statement");
                    d.item = Some(f.index);
                    unused.push((f.def.name.span.start, d));
                }
            }
            for (name, db) in &self.dbs {
                if !db.used.get() {
                    let mut d = Diagnostic::lint(Lint::UnusedDb, format!("database `{name}` is declared but never used")).primary(db.span.clone(), "declared here");
                    d.item = Some(db.index);
                    unused.push((db.span.start, d));
                }
            }
        }
        unused.sort_by_key(|(s, _)| *s);
        self.diags.extend(unused.into_iter().map(|(_, d)| d));
        let dbs = self.db_order.iter().map(|n| (n.clone(), self.dbs[n].dialect.clone(), self.dbs[n].conn.clone())).collect();
        Checked { stmts, dbs, diags: self.diags, file_lints: self.file_lints, item_lints: self.item_lints, allows: self.allows, thresholds: self.thresholds, impact: self.impact }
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
        if let (Level::Allow, Some(r)) = (level, &a.reason) {
            self.allows.push((lint.name().to_string(), r.clone(), a.span.start));
        }
        Some((lint, level))
    }

    fn global_span(&self, name: &str) -> Option<Span> {
        self.dbs
            .get(name)
            .map(|d| d.span.clone())
            .or_else(|| self.aliases.get(name).map(|a| a.span.clone()))
            .or_else(|| self.fns.get(name).map(|f| f.def.name.span.clone()))
    }

    fn duplicate_name(&mut self, name: &Ident) -> bool {
        if let Some(prev) = self.global_span(&name.name) {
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

    /// Warns when a parameter or local hides a top-level name.
    fn check_shadow(&mut self, name: &Ident) {
        if let Some(prev) = self.global_span(&name.name) {
            self.emit(
                Diagnostic::lint(Lint::ShadowedBinding, format!("`{}` hides the top-level `{}`", name.name, name.name))
                    .primary(name.span.clone(), "this binding")
                    .secondary(prev, "hidden binding")
                    .help("rename it to avoid confusion"),
            );
        }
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

    // ----- types and functions ----------------------------------------------------------------

    /// Resolves a written type to a parameter type. Reports and returns None if invalid.
    fn resolve_type(&mut self, t: &TypeExpr) -> Option<PType> {
        let head = &t.path[0];
        if t.path.len() == 1 && head.name == "Query" {
            if t.nullable {
                self.emit(Diagnostic::error("E0208", "a query cannot be nullable").primary(t.span.clone(), "remove the `?`"));
                return None;
            }
            let [TypeArg::Ty(inner)] = t.args.as_slice() else {
                self.emit(Diagnostic::error("E0208", "`Query` takes one table, e.g. `Query<Track>`").primary(t.span.clone(), "expected one table name"));
                return None;
            };
            return self.query_type(inner);
        }
        if t.path.len() != 1 || !SCALAR_TYPES.contains(&head.name.as_str()) {
            let mut d = Diagnostic::error("E0208", format!("unknown type `{}`", t.path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join("."))).primary(t.span.clone(), "not a type");
            if let Some(s) = did_you_mean(&head.name, SCALAR_TYPES.iter().copied().chain(["Query"])) {
                d = d.suggest(format!("did you mean `{s}`?"), head.span.clone(), s, certainty(&head.name, s));
            }
            d = d.note("parameter types are `i32 i64 f64 Decimal bool String String<N> Date Time DateTime Bytes Uuid Json`, `T?`, and `Query<Table>`");
            self.emit(d);
            return None;
        }
        let base = match (head.name.as_str(), t.args.as_slice()) {
            ("String", [TypeArg::Num(n, _)]) => Base::Str(Some(*n)),
            ("String", []) => Base::Str(None),
            (_, []) => match head.name.as_str() {
                "i32" => Base::I32,
                "i64" => Base::I64,
                "f64" => Base::F64,
                "Decimal" => Base::Decimal,
                "bool" => Base::Bool,
                "Date" => Base::Date,
                "Time" => Base::Time,
                "DateTime" => Base::DateTime,
                "Bytes" => Base::Bytes,
                "Uuid" => Base::Uuid,
                _ => Base::Json,
            },
            _ => {
                self.emit(Diagnostic::error("E0208", format!("`{}` takes no type arguments here", head.name)).primary(t.span.clone(), "unexpected `<…>`").note("only `String<N>` and `Query<T>` take arguments"));
                return None;
            }
        };
        Some(PType::Value(Ty { base, nullable: t.nullable }))
    }

    /// `Track` (searched in every database declared so far) or `Music.Track`.
    fn query_type(&mut self, t: &TypeExpr) -> Option<PType> {
        if !t.args.is_empty() || t.nullable || t.path.len() > 2 {
            self.emit(Diagnostic::error("E0208", "expected a table name").primary(t.span.clone(), "e.g. `Query<Track>` or `Query<Music.Track>`"));
            return None;
        }
        let table_name = &t.path[t.path.len() - 1];
        let mut found: Vec<(String, Rc<Table>)> = Vec::new();
        let candidates: Vec<String> = if t.path.len() == 2 { vec![t.path[0].name.clone()] } else { self.db_order.clone() };
        for db in &candidates {
            let Some(entry) = self.dbs.get(db).filter(|d| d.index < self.visible) else {
                if t.path.len() == 2 {
                    self.emit(Diagnostic::error("E0203", format!("cannot find database `{db}`")).primary(t.path[0].span.clone(), "not declared above"));
                    return None;
                }
                continue;
            };
            entry.used.set(true);
            let Some(tables) = &entry.tables else {
                self.poisoned_use = true;
                return None;
            };
            if let Some(tb) = tables.get(&table_name.name) {
                found.push((db.clone(), tb.clone()));
            }
        }
        match found.len() {
            1 => {
                let (db, table) = found.pop().expect("one");
                Some(PType::Query { db, table })
            }
            0 => {
                self.emit(Diagnostic::error("E0201", format!("unknown table `{}`", table_name.name)).primary(table_name.span.clone(), "no database declared above has this table"));
                None
            }
            _ => {
                let dbs = found.iter().map(|(d, _)| format!("`{d}.{}`", table_name.name)).collect::<Vec<_>>().join(" or ");
                self.emit(Diagnostic::error("E0203", format!("`{}` exists in several databases", table_name.name)).primary(table_name.span.clone(), "ambiguous").help(format!("write {dbs}")));
                None
            }
        }
    }

    fn fn_item(&mut self, index: usize, def: &'p FnDef) -> Option<Stmt> {
        if self.duplicate_name(&def.name) {
            return None;
        }
        self.fns.insert(def.name.name.clone(), FnEntry { def, index, used: Cell::new(false) });
        // parameters
        let mut ok = true;
        let mut params: Vec<(PType, &Param)> = Vec::new();
        for (i, p) in def.params.iter().enumerate() {
            if let Some(prev) = def.params[..i].iter().find(|q| q.name.name == p.name.name) {
                self.emit(Diagnostic::error("E0205", format!("parameter `{}` is declared twice", p.name.name)).primary(p.name.span.clone(), "second one").secondary(prev.name.span.clone(), "first one"));
                ok = false;
            }
            self.check_shadow(&p.name);
            match self.resolve_type(&p.ty) {
                Some(t) => params.push((t, p)),
                None => ok = false,
            }
        }
        // return type annotation (checked against the body below)
        let ret = match &def.ret {
            Some(r) if def.bang.is_none() => match self.resolve_type(r) {
                Some(t) => Some(t),
                None => {
                    ok = false;
                    None
                }
            },
            _ => None,
        };
        if def.bang.is_none() {
            // A fn without `!` is a template: it is checked where it is called, with real
            // arguments, like an alias. Only its signature is validated here.
            let _ = ret;
            return None;
        }
        if !ok {
            return None;
        }
        // An exported fn: parameters become bound placeholders.
        let mut frame: HashMap<String, Local<'p>> = HashMap::new();
        let mut export_params = Vec::new();
        for (i, (t, p)) in params.iter().enumerate() {
            let PType::Value(ty) = t else {
                self.emit(
                    Diagnostic::error("E0328", "parameters of an exported fn must be values")
                        .primary(p.ty.span.clone(), "a query cannot be bound as a parameter")
                        .help("remove the `!` to make this a reusable query template instead"),
                );
                return None;
            };
            let value = texpr(TKind::Param { index: i, name: p.name.name.clone() }, ty.clone(), p.name.span.clone());
            frame.insert(p.name.name.clone(), Local { kind: LocalKind::Value(value), span: p.name.span.clone(), used: Cell::new(false) });
            export_params.push(ExportParam { name: p.name.name.clone(), ty: ty.clone() });
        }
        self.add_local_aliases(&mut frame, def);
        let saved = std::mem::replace(&mut self.locals, frame);
        let bang = def.bang.clone().expect("checked above");
        let before = self.diags.len();
        let fired = self.fire(&def.body, &bang);
        let frame = std::mem::replace(&mut self.locals, saved);
        // after an error the body may not have been checked completely
        if !self.errors_since(before) {
            self.unused_locals(&frame, def);
        }
        let (db, kind, one) = fired?;
        if self.is_sqlite(&db) {
            for (t, p) in &params {
                if let PType::Value(Ty { base: Base::Str(Some(n)), .. }) = t {
                    self.emit(
                        Diagnostic::lint(Lint::UnguardedLength, format!("SQLite cannot check that `{}` is at most {n} characters", p.name.name))
                            .primary(p.ty.span.clone(), "only enforced by the manifest")
                            .note("the limit is recorded in the JSON manifest so generated bindings can validate it; the SQL itself cannot reject longer values on SQLite")
                            .help("if the limit does not matter for this query, use `String`; otherwise silence this with `#allow(unguarded_length, \"<why>\")`".to_string()),
                    );
                }
            }
        }
        if def.doc.is_none() {
            self.emit(Diagnostic::lint(Lint::MissingDoc, format!("exported fn `{}` has no doc comment", def.name.name)).primary(def.name.span.clone(), "add `--- what it returns` above it"));
        }
        if let Some(r) = &def.ret {
            if kind.result_cols().is_empty() {
                self.emit(
                    Diagnostic::error("E0327", format!("`{}` returns no rows", def.name.name))
                        .primary(r.span.clone(), "remove the return type")
                        .help("to get rows back from a write, add `.returning(...)`"),
                );
                return None;
            }
            self.check_export_ret(r, kind.result_cols(), one, def);
        }
        let span = def.body.span.clone();
        Some(Stmt { db, kind, item: index, span, export: Some(Export { name: def.name.name.clone(), doc: def.doc.clone(), params: export_params }), tx: None, one })
    }

    /// `DB.tx { s1!; s2!; }`: statements that run in one transaction on one database.
    fn tx_item(&mut self, index: usize, db: &Ident, body: &'p [(Expr, Span)], close: &Span, out: &mut Vec<Stmt>) {
        let before = self.diags.len();
        // the statements are checked even when the database name is wrong, for complete diagnostics
        let db_name = match self.name(db, None) {
            Val::Db(n) => Some(n),
            Val::Error => None,
            _ => {
                self.emit(Diagnostic::error("E0312", format!("`{}` is not a database", db.name)).primary(db.span.clone(), "expected `DB.tx { … }` with a declared database"));
                None
            }
        };
        if body.is_empty() {
            self.emit(Diagnostic::error("E0105", "this transaction is empty").primary(close.clone(), "it has no statements"));
            return;
        }
        let mut stmts = Vec::new();
        for (expr, bang) in body {
            let n = self.diags.len();
            self.expansion = 0;
            self.expansion_reported = false;
            self.item_span = expr.span.clone();
            let Some((sdb, kind, one)) = self.fire(expr, bang) else {
                if !self.errors_since(n) {
                    self.ensure_error(n, &expr.span);
                }
                continue;
            };
            let Some(db_name) = &db_name else { continue };
            if sdb != *db_name {
                self.emit(
                    Diagnostic::error("E0204", format!("this statement runs on `{sdb}`, but the transaction is on `{db_name}`"))
                        .primary(expr.span.clone(), format!("a statement on `{sdb}`"))
                        .secondary(db.span.clone(), "the transaction's database")
                        .note("a transaction covers one database"),
                );
                continue;
            }
            if let StmtKind::Delete(d) = &kind
                && d.returning.is_empty()
            {
                self.emit(
                    Diagnostic::lint(Lint::DeleteWithoutReturningInTx, "this delete inside a transaction does not say what it removed")
                        .primary(expr.span.clone(), "deleted rows are not returned")
                        .help("add `.returning(...)` with the key columns, so the caller can see what was removed"),
                );
            }
            stmts.push(Stmt { db: sdb, kind, item: index, span: expr.span.clone(), export: None, tx: Some(index), one });
        }
        if !self.errors_since(before) {
            out.extend(stmts);
        }
    }

    fn threshold_item(&mut self, level: &Ident, metric: &Ident, value: &str, value_span: &Span) {
        let rows = match metric.name.as_str() {
            "rows" => true,
            "ratio" => false,
            _ => {
                self.emit(Diagnostic::error("E0338", format!("unknown threshold `{}`", metric.name)).primary(metric.span.clone(), "expected `rows` or `ratio`"));
                return;
            }
        };
        let v = value.parse::<f64>().ok().filter(|v| v.is_finite());
        let ok = match v {
            Some(v) if rows => v >= 0.0 && v.fract() == 0.0 && !value.contains('.'),
            Some(v) => (0.0..=1.0).contains(&v),
            None => false,
        };
        if !ok {
            let want = if rows { "a whole number of rows" } else { "a share between 0 and 1, e.g. `0.5`" };
            self.emit(Diagnostic::error("E0338", format!("invalid threshold `{value}`")).primary(value_span.clone(), format!("expected {want}")));
            return;
        }
        self.thresholds.push(Threshold { deny: level.name == "deny", rows, value: v.expect("checked"), text: format!("#{} {} > {value}", level.name, metric.name) });
    }

    fn add_local_aliases(&mut self, frame: &mut HashMap<String, Local<'p>>, def: &'p FnDef) {
        for (order, (name, value)) in def.locals.iter().enumerate() {
            if let Some(prev) = frame.get(&name.name) {
                let prev = prev.span.clone();
                self.emit(Diagnostic::error("E0205", format!("`{}` is defined more than once", name.name)).primary(name.span.clone(), "redefined here").secondary(prev, "first defined here"));
                continue;
            }
            self.check_shadow(name);
            frame.insert(name.name.clone(), Local { kind: LocalKind::Alias(value, order), span: name.span.clone(), used: Cell::new(false) });
        }
    }

    /// A statement that produced no SQL must have reported why. If not, that is a compiler bug,
    /// and it must fail loudly instead of silently dropping the statement.
    fn ensure_error(&mut self, before: usize, span: &Span) {
        let syntax = self.syntax_errors.iter().any(|o| span.contains(o) || *o == span.end);
        if !syntax && !self.poisoned_use && !self.errors_since(before) {
            self.emit(
                Diagnostic::error("E0999", "internal compiler error: this statement produced no SQL and no error")
                    .primary(span.clone(), "dropped statement")
                    .note("this is a bug in yqlc; please report it with this file"),
            );
        }
    }

    fn errors_since(&self, n: usize) -> bool {
        self.diags[n.min(self.diags.len())..].iter().any(|d| d.severity == crate::diag::Severity::Error)
    }

    fn unused_locals(&mut self, frame: &HashMap<String, Local<'p>>, def: &FnDef) {
        let mut unused: Vec<(&String, &Local)> = frame.iter().filter(|(_, l)| !l.used.get()).collect();
        unused.sort_by_key(|(_, l)| l.span.start);
        for (name, l) in unused {
            let (lint, what) = if matches!(l.kind, LocalKind::Alias(..)) { (Lint::UnusedAlias, "alias") } else { (Lint::UnusedParam, "parameter") };
            self.emit(Diagnostic::lint(lint, format!("{what} `{name}` of `{}` is never used", def.name.name)).primary(l.span.clone(), "defined here"));
        }
    }

    /// `-> Track?` on an exported fn: the result must be exactly the table's columns, and `?`
    /// must match `.first()`.
    fn check_export_ret(&mut self, r: &TypeExpr, cols: &[OutCol], one: bool, def: &FnDef) {
        let select = ResultShape { cols, one };
        let wrong = |s: &mut Self, msg: String| {
            s.emit(Diagnostic::error("E0327", format!("`{}` does not return `{}`", def.name.name, s.text(&r.span))).primary(r.span.clone(), msg));
        };
        let bare = TypeExpr { nullable: false, ..r.clone() };
        let saved_diags = self.diags.len();
        let scalar = bare.path.len() == 1 && SCALAR_TYPES.contains(&bare.path[0].name.as_str());
        let t = if scalar { self.resolve_type(&bare) } else { self.query_type(&bare) };
        self.diags.truncate(saved_diags);
        match t {
            // One value column: `T?` says the value may be missing, either because there may be no
            // row (`.first()`) or because the column is nullable. Many rows of a non-null column are `T`.
            Some(PType::Value(ty)) => {
                let col = select.cols.first().map(|c| c.expr.ty.clone());
                let ok = match (&col, select.cols.len()) {
                    (Some(c), 1) => c.base == ty.base && r.nullable == (select.one || c.nullable),
                    _ => false,
                };
                if !ok {
                    let got = select.cols.iter().map(|c| c.expr.ty.to_string()).collect::<Vec<_>>().join(", ");
                    let rows = if select.one { "at most one row" } else { "many rows" };
                    let want = col.filter(|_| select.cols.len() == 1).map(|c| format!("; write `-> {}{}`", c.base, if select.one || c.nullable { "?" } else { "" })).unwrap_or_default();
                    wrong(self, format!("the query returns {rows} of ({got}){want}"));
                }
            }
            Some(PType::Query { table, .. }) => {
                if r.nullable != select.one {
                    let msg = if select.one { "`.first()` returns at most one row, so the type must end in `?`" } else { "a query without `.first()` returns many rows; `?` means at most one row" };
                    wrong(self, msg.to_string());
                    return;
                }
                let same = select.cols.len() == table.columns.len()
                    && table.columns.iter().all(|c| select.cols.iter().any(|o| o.name == c.name && fits(&o.expr.ty, &c.ty) && fits(&c.ty, &o.expr.ty)));
                if !same {
                    wrong(self, format!("the result columns differ from the columns of `{}`", table.name));
                }
            }
            None => wrong(self, "unknown result type; use a table name or a value type".to_string()),
        }
    }

    /// Inlines a call of a fn without `!` (a template), like an alias with arguments.
    fn call_fn(&mut self, call: &'p Expr, name: &Ident, args: &'p [Arg], row: Option<&Row>) -> Val {
        if !self.spend(1, &call.span) {
            return Val::Error;
        }
        let Some(f) = self.fns.get(&name.name) else { return Val::Error };
        f.used.set(true);
        let (def, index) = (f.def, f.index);
        if index == self.visible {
            self.emit(
                Diagnostic::error("E0203", format!("`{}` cannot call itself", name.name))
                    .primary(name.span.clone(), "recursive call")
                    .note("fns are inlined where they are called, so recursion is not supported"),
            );
            return Val::Error;
        }
        if index > self.visible {
            self.emit(Diagnostic::error("E0203", format!("`{}` is used before it is defined", name.name)).primary(name.span.clone(), "used here").secondary(def.name.span.clone(), "defined later here"));
            return Val::Error;
        }
        if def.bang.is_some() {
            self.emit(
                Diagnostic::error("E0326", format!("`{}` is an exported statement and cannot be called", name.name))
                    .primary(call.span.clone(), "called here")
                    .secondary(def.bang.clone().expect("fired"), "the `!` makes it an exported statement")
                    .help("to reuse the query, define a fn without `!` and call that from both places"),
            );
            return Val::Error;
        }
        if !self.no_as(name, args) {
            return Val::Error;
        }
        if args.len() != def.params.len() {
            let n = def.params.len();
            self.emit(
                Diagnostic::error("E0308", format!("`{}` takes {n} argument{} but {} were given", name.name, if n == 1 { "" } else { "s" }, args.len()))
                    .primary(call.span.clone(), "wrong number of arguments")
                    .secondary(def.name.span.clone(), "defined here"),
            );
            return Val::Error;
        }
        if self.expanding.len() >= MAX_ALIAS_DEPTH {
            self.emit(Diagnostic::error("E0322", format!("aliases and fns are nested too deeply (more than {MAX_ALIAS_DEPTH} levels)")).primary(name.span.clone(), "expanding this exceeds the limit"));
        self.stop_expanding();
            return Val::Error;
        }
        // Signature types were already validated at the definition; resolve them again quietly.
        let saved_visible = self.visible;
        self.visible = index;
        let n_diags = self.diags.len();
        let types: Vec<Option<PType>> = def.params.iter().map(|p| self.resolve_type(&p.ty)).collect();
        let ret = def.ret.as_ref().map(|r| self.resolve_type(r));
        self.diags.truncate(n_diags);
        self.visible = saved_visible;
        let mut frame: HashMap<String, Local<'p>> = HashMap::new();
        let mut ok = true;
        for ((p, a), t) in def.params.iter().zip(args).zip(types) {
            let Some(t) = t else {
                // the parameter type is invalid; reported at the fn's definition
                self.poisoned_use = true;
                ok = false;
                continue;
            };
            let kind = match t {
                PType::Value(ty) if matches!(a.expr.kind, ExprKind::Null) && ty.nullable => Some(LocalKind::Value(texpr(TKind::Null, ty.clone(), a.expr.span.clone()))),
                PType::Value(ty) => match self.scalar(&a.expr, row) {
                    Some(v) if v.ty.is_error() => None,
                    // inside the body the parameter has its declared type, whatever the argument
                    Some(v) if fits(&v.ty, &ty) => Some(LocalKind::Value(TExpr { ty: ty.clone(), ..v })),
                    Some(v) => {
                        let mut d = Diagnostic::error("E0301", format!("argument `{}` of `{}` must be `{ty}`, found `{}`", p.name.name, name.name, v.ty))
                            .primary(v.span.clone(), format!("this is `{}`", v.ty))
                            .secondary(p.ty.span.clone(), "parameter declared here");
                        if is_lit(&v)
                            && let Some(f) = self.literal_fix(&v, &ty.base)
                        {
                            d = d.suggest(format!("write the literal as `{f}`"), v.span.clone(), f, Applicability::MachineApplicable);
                        }
                        if v.ty.nullable && !ty.nullable {
                            d = d.help("the argument may be NULL; provide a default with `??`");
                        }
                        self.emit(d);
                        None
                    }
                    None => None,
                },
                PType::Query { db, table } => match self.expr(&a.expr, row) {
                    Val::Error => None,
                    v @ (Val::Table { .. } | Val::Query(_)) => {
                        let (vdb, vtable, single) = match &v {
                            Val::Table { db, table, .. } => (db.clone(), table.name.clone(), true),
                            Val::Query(q) => (q.db.clone(), q.sources[0].table.name.clone(), q.sources.len() == 1),
                            _ => unreachable!("matched above"),
                        };
                        if vdb == db && vtable == table.name && single {
                            Some(LocalKind::Query(v))
                        }
                        else {
                            self.emit(
                                Diagnostic::error("E0301", format!("argument `{}` of `{}` must be a query over `{db}.{}`", p.name.name, name.name, table.name))
                                    .primary(a.expr.span.clone(), if single { format!("this queries `{vdb}.{vtable}`") } else { "this query joins several tables".to_string() })
                                    .secondary(p.ty.span.clone(), "parameter declared here"),
                            );
                            None
                        }
                    }
                    _ => {
                        self.emit(Diagnostic::error("E0301", format!("argument `{}` of `{}` must be a query", p.name.name, name.name)).primary(a.expr.span.clone(), "not a query"));
                        None
                    }
                },
            };
            match kind {
                Some(k) => {
                    frame.insert(p.name.name.clone(), Local { kind: k, span: p.name.span.clone(), used: Cell::new(false) });
                }
                None => ok = false,
            }
        }
        if !ok {
            return Val::Error;
        }
        self.add_local_aliases(&mut frame, def);
        // The body sees its own parameters and the caller's row, but not the caller's locals or
        // lambda parameters (hygiene).
        let inner_row = row.map(|r| Row { lambda: Vec::new(), ..r.clone() });
        let saved_locals = std::mem::replace(&mut self.locals, frame);
        let saved_limit = std::mem::replace(&mut self.local_alias_limit, usize::MAX);
        self.visible = index;
        self.expanding.push((format!("fn `{}`", name.name), call.span.clone(), index));
        let before = self.diags.len();
        let v = self.expr(&def.body, inner_row.as_ref());
        let frame = std::mem::replace(&mut self.locals, saved_locals);
        if !self.errors_since(before) {
            // still inside the expansion, so the fn's own lint attributes apply
            self.unused_locals(&frame, def);
        }
        self.expanding.pop();
        self.visible = saved_visible;
        self.local_alias_limit = saved_limit;
        let v = Self::at_use_site(v, &name.name, &call.span);
        // the declared return type
        if let (Some(Some(t)), Some(r)) = (ret, &def.ret) {
            let ok = match (&t, &v) {
                (PType::Value(ty), Val::Scalar(s)) => fits(&s.ty, ty),
                (PType::Query { db, table }, Val::Query(q)) => &q.db == db && q.sources.len() == 1 && q.sources[0].table.name == table.name,
                (PType::Query { db, table: t1 }, Val::Table { db: d2, table: t2, .. }) => db == d2 && t1.name == t2.name,
                (_, Val::Error) => true,
                _ => false,
            };
            if !ok {
                let got = match &v {
                    Val::Scalar(s) => format!("`{}`", s.ty),
                    Val::Query(_) | Val::Table { .. } => "a query".to_string(),
                    _ => "something else".to_string(),
                };
                self.emit(Diagnostic::error("E0327", format!("`{}` does not return `{}`", name.name, self.text(&r.span))).primary(def.body.span.clone(), format!("the body is {got}")).secondary(r.span.clone(), "declared here"));
                return Val::Error;
            }
        }
        v
    }

    /// After expanding an alias or fn, results point at the use site, not at the body.
    fn at_use_site(v: Val, name: &str, span: &Span) -> Val {
        match v {
            Val::Scalar(mut t) => {
                t.span = span.clone();
                Val::Scalar(t)
            }
            Val::Table { db, table, .. } => Val::Table { db, table, span: span.clone() },
            Val::Query(mut q) => {
                q.source_span = span.clone();
                q.via_alias = Some(name.to_string());
                Val::Query(q)
            }
            other => other,
        }
    }

    // ----- names ------------------------------------------------------------------------------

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
            ExprKind::Call { name, args } if self.fns.contains_key(&name.name) && !self.locals.contains_key(&name.name) => self.call_fn(e, name, args, row),
            ExprKind::Method { recv, name, args, call_span } => {
                let rv = self.expr(recv, row);
                match rv {
                    Val::Error => Val::Error,
                    Val::Table { db, table, span } => {
                        let q = QState::new(db, table, span);
                        self.query_method(q, name, args, call_span)
                    }
                    Val::Query(q) => self.query_method(*q, name, args, call_span),
                    Val::Scalar(t) => self.scalar_method(t, name, args, e, row),
                    Val::RowRef(_) => {
                        self.emit(Diagnostic::error("E0206", format!("a row has no method `{}`", name.name)).primary(name.span.clone(), "unknown method").help("pick a column first, e.g. `t.Name`"));
                        Val::Error
                    }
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

    fn name(&mut self, id: &Ident, row: Option<&Row>) -> Val {
        if let Some(r) = row
            && let Some((_, i)) = r.lambda.iter().rev().find(|(n, _)| *n == id.name)
        {
            return Val::RowRef(*i);
        }
        if let Some(l) = self.locals.get(&id.name) {
            l.used.set(true);
            match &l.kind {
                LocalKind::Value(t) => {
                    let size = t.size();
                    let mut t = t.clone();
                    t.span = id.span.clone();
                    if !self.spend(size, &id.span) {
                        return Val::Error;
                    }
                    return Val::Scalar(t);
                }
                LocalKind::Query(v) => return Self::at_use_site(v.clone(), &id.name, &id.span),
                LocalKind::Alias(value, order) => {
                    let (value, order) = (*value, *order);
                    if !self.spend(1, &id.span) {
                        return Val::Error;
                    }
                    if order >= self.local_alias_limit {
                        self.emit(Diagnostic::error("E0203", format!("alias `{}` is used before it is defined", id.name)).primary(id.span.clone(), "used here").help("aliases must be defined above their first use"));
                        return Val::Error;
                    }
                    if self.expanding.len() >= MAX_ALIAS_DEPTH {
                        self.emit(Diagnostic::error("E0322", format!("aliases are nested too deeply (more than {MAX_ALIAS_DEPTH} levels)")).primary(id.span.clone(), "expanding this alias exceeds the limit"));
        self.stop_expanding();
                        return Val::Error;
                    }
                    let saved = std::mem::replace(&mut self.local_alias_limit, order);
                    let inner_row = row.map(|r| Row { lambda: Vec::new(), ..r.clone() });
                    self.expanding.push((format!("alias `{}`", id.name), id.span.clone(), self.visible));
                    let v = self.expr(value, inner_row.as_ref());
                    self.expanding.pop();
                    self.local_alias_limit = saved;
                    if let Val::Scalar(t) = &v
                        && !self.spend(t.size(), &id.span)
                    {
                        return Val::Error;
                    }
                    return Self::at_use_site(v, &id.name, &id.span);
                }
            }
        }
        if self.poisoned.contains(&id.name) && self.global_span(&id.name).is_none() {
            self.poisoned_use = true;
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
            if !self.spend(1, &id.span) {
                return Val::Error;
            }
            if self.expanding.len() >= MAX_ALIAS_DEPTH {
                self.emit(
                    Diagnostic::error("E0322", format!("aliases are nested too deeply (more than {MAX_ALIAS_DEPTH} levels)"))
                        .primary(id.span.clone(), "expanding this alias exceeds the limit")
                        .help("flatten the chain of aliases"),
                );
        self.stop_expanding();
                return Val::Error;
            }
            // A top-level alias sees neither fn locals nor lambda parameters (hygiene).
            let saved_visible = self.visible;
            let saved_locals = std::mem::take(&mut self.locals);
            self.visible = index;
            self.expanding.push((format!("alias `{}`", id.name), id.span.clone(), index));
            let inner_row = row.map(|r| Row { lambda: Vec::new(), ..r.clone() });
            let v = self.expr(value, inner_row.as_ref());
            self.expanding.pop();
            self.visible = saved_visible;
            self.locals = saved_locals;
            if let Val::Scalar(t) = &v
                && !self.spend(t.size(), &id.span)
            {
                return Val::Error;
            }
            return Self::at_use_site(v, &id.name, &id.span);
        }
        if let Some(f) = self.fns.get(&id.name) {
            f.used.set(true);
            let at = id.span.end;
            self.emit(
                Diagnostic::error("E0312", format!("`{}` is a fn; call it", id.name))
                    .primary(id.span.clone(), "not called")
                    .suggest("add the arguments", at..at, if f.def.params.is_empty() { "()" } else { "(<args>)" }, if f.def.params.is_empty() { Applicability::MachineApplicable } else { Applicability::HasPlaceholders }),
            );
            return Val::Error;
        }
        let candidates: Vec<&str> = self
            .dbs
            .iter()
            .filter(|(_, d)| d.index < self.visible)
            .map(|(n, _)| n.as_str())
            .chain(self.aliases.iter().filter(|(_, a)| a.index < self.visible).map(|(n, _)| n.as_str()))
            .chain(self.locals.keys().map(|k| k.as_str()))
            .chain(row.into_iter().flat_map(|r| r.lambda.iter().map(|(n, _)| n.as_str())))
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

    /// A column of one of the query's tables, typed with the table's outer-join nullability.
    fn source_column(&mut self, src: &Source, name: &Ident, sp: &Span) -> Option<TExpr> {
        let t = &src.table;
        match t.column(&name.name) {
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
                let ty = c.ty.with_nullable(c.ty.nullable || src.nullable);
                Some(texpr(TKind::Column { table: src.alias.clone(), name: c.name.clone() }, ty, sp.clone()))
            }
            None => {
                let mut d = Diagnostic::error("E0202", format!("unknown column `{}` on `{}`", name.name, t.name)).primary(name.span.clone(), "no such column");
                if let Some(s) = did_you_mean(&name.name, t.columns.iter().map(|c| c.name.as_str())) {
                    d = d.suggest(format!("did you mean `{s}`?"), name.span.clone(), s, certainty(&name.name, s));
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

    /// `.Col`
    fn column(&mut self, id: &Ident, sp: &Span, row: Option<&Row>) -> Option<TExpr> {
        let Some(row) = row else {
            self.emit(
                Diagnostic::error("E0314", format!("`.{}` is a column, but there is no row here", id.name))
                    .primary(sp.clone(), "column outside of a query")
                    .help("columns can be used inside query methods such as `.where(...)` and `.select(...)`"),
            );
            return None;
        };
        // after `.group_by`, a `.where` (HAVING) may refer to output columns by name
        if let Some(out) = row.outputs.iter().find(|o| o.name == id.name) {
            let shadows = row.sources.len() == 1 && row.sources[0].table.column(&id.name).is_some();
            let same = matches!(&out.expr.kind, TKind::Column { name, .. } if *name == id.name);
            if shadows && !same {
                self.emit(
                    Diagnostic::error("E0324", format!("`.{}` is both a table column and an output column", id.name))
                        .primary(sp.clone(), "ambiguous")
                        .help("rename the output column with `as`"),
                );
                return None;
            }
            if let (true, AggCtx::Forbidden(why)) = (out.expr.has_agg(), row.agg) {
                self.emit(
                    Diagnostic::error("E0325", format!("`.{}` is an aggregate and cannot be used {why}", id.name))
                        .primary(sp.clone(), "aggregate output column")
                        .note("aggregates cannot be nested"),
                );
                return None;
            }
            let mut t = out.expr.clone();
            t.span = sp.clone();
            return Some(t);
        }
        if row.sources.len() == 1 {
            let src = row.sources[0].clone();
            return self.source_column(&src, id, sp);
        }
        let having: Vec<&Source> = row.sources.iter().filter(|s| s.table.column(&id.name).is_some()).collect();
        let mut d = Diagnostic::error("E0323", format!("`.{}` is ambiguous in a query over several tables", id.name)).primary(sp.clone(), "which table?");
        d = match having.as_slice() {
            [one] if row.sources.iter().filter(|s| s.name == one.name).count() == 1 => {
                d.suggest(format!("`{}` has this column", one.name), sp.clone(), format!(".{}.{}", one.name, id.name), Applicability::MachineApplicable)
            }
            [] => d.note("none of the joined tables has this column"),
            _ => d.help("qualify it as `.Table.Col`, or use a lambda: `(t, a) => t.Col`"),
        };
        self.emit(d);
        None
    }

    fn member(&mut self, e: &'p Expr, recv: &'p Expr, name: &Ident, row: Option<&Row>) -> Val {
        // `.Table.Col` inside a query
        if let (ExprKind::Column(table), Some(r)) = (&recv.kind, row) {
            let matching: Vec<usize> = r.sources.iter().enumerate().filter(|(_, s)| s.name == table.name).map(|(i, _)| i).collect();
            match matching.as_slice() {
                [i] => {
                    let src = r.sources[*i].clone();
                    return match self.source_column(&src, name, &e.span) {
                        Some(t) => Val::Scalar(t),
                        None => Val::Error,
                    };
                }
                [_, _, ..] => {
                    self.emit(
                        Diagnostic::error("E0323", format!("`{}` is joined more than once, so `.{}.{}` is ambiguous", table.name, table.name, name.name))
                            .primary(e.span.clone(), "which one?")
                            .help("name the tables with a lambda: `(e, m) => m.Col`"),
                    );
                    return Val::Error;
                }
                [] if r.sources.len() > 1 && r.sources.iter().all(|s| s.table.column(&table.name).is_none()) && r.outputs.iter().all(|o| o.name != table.name) => {
                    let mut d = Diagnostic::error("E0201", format!("no table `{}` in this query", table.name)).primary(recv.span.clone(), "not one of the joined tables");
                    if let Some(s) = did_you_mean(&table.name, r.sources.iter().map(|s| s.name.as_str())) {
                        d = d.suggest(format!("did you mean `{s}`?"), table.span.clone(), s, certainty(&table.name, s));
                    }
                    self.emit(d);
                    return Val::Error;
                }
                [] => {}
            }
        }
        match self.expr(recv, row) {
            Val::Error => Val::Error,
            Val::RowRef(i) => {
                let Some(src) = row.map(|r| r.sources[i].clone()) else { return Val::Error };
                match self.source_column(&src, name, &e.span) {
                    Some(t) => Val::Scalar(t),
                    None => Val::Error,
                }
            }
            Val::Db(db) => {
                let entry = &self.dbs[&db];
                let Some(tables) = &entry.tables else {
                    // the database could not be loaded; that was reported at its declaration
                    self.poisoned_use = true;
                    return Val::Error;
                };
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

    // ----- shared helpers ---------------------------------------------------------------------

    fn arg_count(&mut self, name: &Ident, args: &[Arg], n: usize, call: &Span) -> bool {
        if args.len() != n {
            let what = match n {
                0 => "no arguments".to_string(),
                1 => "1 argument".to_string(),
                n => format!("{n} arguments"),
            };
            self.emit(
                Diagnostic::error("E0308", format!("`{}` takes {what} but {} were given", name.name, args.len()))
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
                    Diagnostic::error("E0106", format!("`as` can only name columns in `.select(...)`, not in `{}(...)`", name.name))
                        .primary(sp.clone(), "unexpected `as`")
                        .suggest("remove it", sp, "", Applicability::MachineApplicable),
                );
                ok = false;
            }
        }
        ok
    }
}

pub fn check(src: &str, prog: &Program, loader: &dyn SchemaLoader, syntax_errors: &[usize]) -> Checked {
    Checker::new(src, loader).check_program(prog, syntax_errors)
}
