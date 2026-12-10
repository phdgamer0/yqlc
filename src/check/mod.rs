//! Name resolution, strict type checking and the query safety rules (docs/SPEC.md §3, §4, §6, §7, §8, §9).
//!
//! - `mod.rs`: items, scopes, names, functions
//! - `query.rs`: query methods, joins, grouping, firing
//! - `scalar.rs`: literals, operators, functions and methods on values
//! - `ddl.rs`: schema changes and the schema model
//! - `funcs.rs`: date/time, math and window functions
mod constraints;
mod ddl;
mod funcs;
mod lints;
mod query;
mod scalar;
mod triggers;

use crate::ast::*;
use crate::decimal::Dec;
use crate::diag::{Applicability, Diagnostic, Lint, Span, did_you_mean};
use crate::ir::*;
use crate::schema::{Schema, Table};
use crate::types::{Base, Dialect, Ty};
use query::QState;
use scalar::is_atomic_syntax;
pub use lints::{LARGE_TABLE, SizeLint};
pub use scalar::like_pattern_error;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

/// Loads the schema for `#Name = dialect("conn")`.
pub trait SchemaLoader {
    fn load(&self, dialect: &str, conn: &str) -> Result<Schema, String>;

    /// Reads a file imported with `use` (path relative to the main file's directory): a
    /// canonical identity (the same file twice is imported once) and its text.
    fn read_module(&self, _path: &str) -> Result<(String, String), String> {
        Err("`use` cannot read files here".to_string())
    }

    /// Runs a read-only `SELECT COUNT(*) …` for the row-impact report (docs/SPEC.md §11).
    fn count(&self, _dialect: &str, _conn: &str, _sql: &str) -> Result<i64, String> {
        Err("counting rows is not supported for this database".to_string())
    }

    /// Runs schema changes, in order, on an empty copy of the database's schema, so the database
    /// itself validates them at compile time. Per statement: SQLite's error, if it failed.
    fn validate_ddl(&self, _dialect: &str, _conn: &str, _stmts: &[String]) -> Result<Vec<Option<String>>, String> {
        Err("checking schema changes is not supported for this database".to_string())
    }
}

const MAX_ALIAS_DEPTH: usize = 32;
const MAX_EXPANSION: usize = 100_000;
const DIALECTS: &[&str] = &["sqlite", "postgres", "mysql", "tsql"];
pub(crate) const QUERY_METHODS: &[&str] = &[
    "all_rows", "all_cols", "where", "select", "order_by", "limit", "offset", "distinct", "first", "join", "left_join", "right_join", "full_join", "cross_join",
    "group_by", "insert", "update", "delete", "returning", "on_conflict", "ignore", "union", "union_all", "intersect", "except", "exists", "drop", "truncate",
    "rename_column", "rename", "drop_column", "add_index", "add_column",
];
pub(crate) const SCALAR_METHODS: &[&str] = &[
    "is_null", "is_some", "len", "lower", "upper", "trim", "contains", "starts_with", "ends_with", "like", "truncate", "in", "between", "year", "month", "day", "hour", "minute",
    "second", "date", "diff_days", "diff_seconds", "substr", "repeat", "is", "is_not", "map", "replace", "find", "format", "weekday",
];
const AGGREGATES: &[&str] = &["count", "sum", "avg", "min", "max", "count_distinct", "sum_distinct", "avg_distinct"];
pub(crate) const FUNCTIONS: &[&str] = &[
    "i32", "i64", "f64", "Decimal", "String", "abs", "count", "sum", "avg", "min", "max", "count_distinct", "sum_distinct", "avg_distinct", "now", "today", "days", "hours", "minutes", "seconds", "months", "years", "ceil",
    "floor", "round", "greatest", "least", "Date", "DateTime", "DateTimeTz", "Time", "row_number", "rank", "dense_rank", "percent_rank", "cume_dist", "ntile", "lag", "lead", "first_value",
    "bool", "Bytes", "Uuid", "Json",
];
const FUTURE_FUNCTIONS: &[&str] = &["raw"];
const SCALAR_TYPES: &[&str] = &["i32", "i64", "f64", "Decimal", "bool", "String", "Date", "Time", "DateTime", "DateTimeTz", "Bytes", "Uuid", "Json"];

struct DbEntry {
    dialect: String,
    kind: Option<Dialect>,
    conn: String,
    tables: Option<HashMap<String, Rc<Table>>>,
    index: usize,
    span: Span,
    used: Cell<bool>,
}

/// A second declaration of a database another name already declares (the same dialect and
/// connection, e.g. a file imported under a namespace that declares the program's database):
/// it is that database.
struct SameDb {
    db: String,
    index: usize,
    span: Span,
}

struct AliasEntry<'p> {
    value: &'p Expr,
    index: usize,
    span: Span,
    used: Cell<bool>,
}

/// `let name = query;`
/// Whether columns (by name, in any order) match a record exactly: the same names, and each
/// value fits the field's type (`String<100>` fits `String<200>`, `T` fits `T?`).
fn same_columns(cols: &[(String, Ty)], rec: &Table) -> bool {
    cols.len() == rec.columns.len() && cols.iter().all(|(n, t)| rec.column(n).is_some_and(|c| fits(t, &c.ty)))
}

/// A `let` as a read-only table with the query's output columns.
fn cte_table(name: &str, sql_name: Option<String>, sel: &Select) -> Rc<Table> {
    // SQLite gives a CTE column the collation of the column it selects (also through a guard
    // that states it), and the optimizer must know it
    let sources: Vec<From> = std::iter::once(sel.from.clone()).chain(sel.joins.iter().map(|j| j.source.clone())).collect();
        Rc::new(Table {
            name: name.to_string(),
            columns: sel
                .cols
                .iter()
                .map(|c| crate::schema::Column {
                    name: c.name.clone(),
                    ty: c.expr.ty.clone(),
                    decl: String::new(),
                    pk: false,
                    has_default: false,
                    generated: false,
                    rowid_alias: false,
                    format_checked: true,
                    length_checked: true,
                    type_checked: true,
                    collation: crate::optimizer::expr_collation(&c.expr, &sources).to_string(),
                    range: None,
                })
                .collect(),
            fks: Vec::new(),
            indexes: Vec::new(),
            unique_keys: Vec::new(),
            is_view: true,
            is_cte: true,
            sql_name,
            ..Default::default()
        })
}

struct CteEntry {
    db: String,
    select: Select,
    /// The CTE as a read-only table, with the query's output columns.
    table: Rc<Table>,
    index: usize,
    span: Span,
    used: Cell<bool>,
    /// Other `let`s its query uses (they must be emitted before it).
    deps: Vec<String>,
    recursive: bool,
    /// The rows of `Db.values([...])`.
    values: Option<Vec<Vec<TExpr>>>,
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
    /// The query's dialect (SQLite has no exact decimals and ASCII-only case mapping).
    dialect: Dialect,
    /// Lambda parameter name -> index into `sources`.
    lambda: Vec<(String, usize)>,
    /// Checking a join condition: `T? == T` between bare columns is allowed.
    on_cond: bool,
    agg: AggCtx,
    /// Why window functions are not allowed here; None in `.select(...)` and `.order_by(...)`.
    no_window: Option<&'static str>,
    /// Output columns visible to a `.where` after `.group_by` (HAVING).
    outputs: Vec<OutCol>,
    /// Output columns of the `.select(...)` before an `.order_by(...)`: a bare `.name` may name
    /// one of them. A name that is also a different column of the (single) table is ambiguous.
    selected: Vec<OutCol>,
    /// Names in `selected` for which the table's column is not an option (after `.group_by`,
    /// a column that is not a key), so the output column is meant.
    selected_only: Vec<String>,
    /// The query's database.
    db: String,
    /// Values proven non-NULL here (by `.is_some()` / `.is_null()` tests in an enclosing `&&`,
    /// `||`, `if` or an earlier `.where`): reading one gives `T`, not `T?`.
    nonnull: Vec<TExpr>,
    /// How many of `nonnull` come from `.where` filters: those hold for every row the query
    /// reads, the rest only for the current row (a window function reads other rows).
    where_facts: usize,
}

/// Collects the values that are non-NULL whenever `e` has the value `truth`. Only bare columns and
/// parameters are collected. SQL's three-valued logic agrees: when such a value is NULL, the test
/// alone decides `AND` (false) or `OR` (true), and a CASE branch runs only when its condition is true.
pub(super) fn nonnull_facts(e: &TExpr, truth: bool, out: &mut Vec<TExpr>) {
    match &e.kind {
        TKind::IsNull { expr, negated } if *negated == truth => {
            let x = expr.unguarded();
            if matches!(x.kind, TKind::Column { .. } | TKind::Param { .. }) {
                out.push(x.clone());
            }
        }
        TKind::Binary { op: BinOp::And, lhs, rhs } if truth => {
            nonnull_facts(lhs, true, out);
            nonnull_facts(rhs, true, out);
        }
        TKind::Binary { op: BinOp::Or, lhs, rhs } if !truth => {
            nonnull_facts(lhs, false, out);
            nonnull_facts(rhs, false, out);
        }
        TKind::Unary { op: UnOp::Not, expr } => nonnull_facts(expr, !truth, out),
        _ => {}
    }
}

impl Row {
    /// This row with the facts of `cond` having the value `truth` added.
    pub(super) fn knowing(&self, cond: &TExpr, truth: bool) -> Row {
        let mut r = self.clone();
        nonnull_facts(cond, truth, &mut r.nonnull);
        r
    }
}

/// Where the output column `name` of `row.selected` is written.
fn t_span(row: &Row, name: &str) -> Span {
    row.selected.iter().find(|o| o.name == name).map(|o| o.expr.span.clone()).unwrap_or(0..0)
}

/// A parameter type: a value, or a query over one table.
#[derive(Clone)]
enum PType {
    Value(Ty),
    Query { db: String, table: Rc<Table> },
    /// `Query<X>` of a record type `X`: any query with exactly X's columns.
    Record(Rc<Table>),
}

/// `type X = { … };` or `type X = enum(…);`
struct TypeEntry {
    /// The record as a table with one column per field (none for an enum).
    table: Rc<Table>,
    /// An enum's values.
    members: Option<Vec<String>>,
    index: usize,
    span: Span,
    used: Cell<bool>,
}

enum LocalKind<'p> {
    Value(TExpr),
    Query(Val),
    /// `alias` inside a fn body; `order` is its position, for define-before-use.
    Alias(&'p Expr, usize),
    /// `let` inside a fn body: checked at its first use in an expansion of the fn, then the
    /// key of its CTE (None after an error).
    Let { value: &'p Expr, order: usize, fn_name: &'p str, rec: bool, cte: std::cell::RefCell<Option<Option<String>>> },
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
    /// A lambda parameter of an enclosing query (correlated subquery): (level in `outer`, table).
    OuterRef(usize, usize),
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
    /// `#pedantic;` was given.
    pub pedantic: bool,
    /// `#strict;` was given.
    pub strict: bool,
    /// The columns of every `let`, `let view` and `let temp` of the file, for the editor.
    pub lets: Vec<(String, Vec<(String, Ty)>)>,
    /// Lints that apply only if their table is large, decided once its size is known.
    pub size_lints: Vec<SizeLint>,
    /// `#guards loud;`
    pub loud_guards: bool,
}

pub struct Checker<'p, 'l> {
    /// The event of the trigger whose body is being checked (`old` / `new` exist by event).
    trigger_event: Option<TriggerEvent>,
    /// Lints waiting for the size of their table (`lints::SizeLint`).
    pending_size: Vec<SizeLint>,
    /// `#guards silent;` / `#guards loud;`, if given.
    guards: Option<bool>,
    src: &'p str,
    loader: &'l dyn SchemaLoader,
    dbs: HashMap<String, DbEntry>,
    /// Names declared for a database another name already declared.
    same_dbs: HashMap<String, SameDb>,
    /// The namespace prefix of the file the current item is written in (`use "x" as lib;`).
    item_ns: Option<String>,
    /// The namespace of each item (see `item_ns`).
    item_nss: Vec<Option<String>>,
    db_order: Vec<String>,
    aliases: HashMap<String, AliasEntry<'p>>,
    fns: HashMap<String, FnEntry<'p>>,
    ctes: HashMap<String, CteEntry>,
    /// `let`s referred to by the statement being checked.
    used_ctes: Vec<String>,
    /// Instances of each `let` inside a fn so far, to give every expansion its own CTE name.
    local_lets: HashMap<String, usize>,
    /// Record types (`type X = { … };`).
    types: HashMap<String, TypeEntry>,
    /// The database of the statement whose values are checked without a row (insert records):
    /// subqueries there must run on it too.
    value_db: Option<String>,
    /// Rows of the enclosing queries while a subquery is checked (innermost last).
    outer: Vec<Row>,
    /// Exported-fn parameters used as interval counts: index -> largest allowed magnitude.
    param_ranges: HashMap<usize, i64>,
    /// The file-wide level of `unenforced_types`, known before any item is checked.
    file_trust: Option<crate::diag::Level>,
    /// `let view` / `let temp` names: database, item index, definition.
    views: HashMap<String, (String, usize, Span)>,
    /// The statement of the `let view` / `let temp` just checked.
    pending_view: Option<Stmt>,
    /// Only `outer[outer_visible..]` may be referred to (alias and fn bodies cannot see their caller's rows).
    outer_visible: usize,
    /// Number of references to enclosing rows so far, to tell correlated subqueries apart.
    outer_hits: usize,
    /// The `let rec` whose recursive step is being checked.
    rec_step: Option<String>,
    /// How many enclosing rows there were when the step's check began: more means a subquery.
    rec_outer: usize,
    /// Names that a statement used but could not find.
    unresolved: std::collections::HashSet<String>,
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
    pedantic: bool,
    strict: bool,
    /// Checking the statements of a `tx { … }` block.
    in_tx: bool,
    /// Checking the body of an exported fn.
    exporting: bool,
    /// Tables that the script has truncated so far, and not written to since: (database, table).
    emptied: Vec<(String, String)>,
    /// Views and `let`s checked against a table that a later schema change altered: (database,
    /// name) -> (the change, what it did).
    stale: HashMap<(String, String), (Span, String)>,
    /// Tables whose `create table` failed: later uses are not reported again.
    failed_tables: Vec<(String, String)>,
    /// `let trigger` names of the file.
    trigger_items: HashMap<String, Span>,
    /// Names that schema changes removed: (database, old name, the change, what happened), for
    /// notes on "unknown table / column" errors.
    history: Vec<(String, String, Span, String)>,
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
    TExpr { kind, ty, span, fits: false }
}

/// Whether a value of type `actual` may be passed where `expected` is required: same type,
/// non-null into nullable is fine, and a shorter string fits a longer one.
fn fits(actual: &Ty, expected: &Ty) -> bool {
    if actual.nullable && !expected.nullable {
        return false;
    }
    match (&actual.base, &expected.base) {
        // an enum value is text: it fits a string long enough for every value, or a larger enum
        (Base::Enum(a), Base::Enum(e)) => a.iter().all(|m| e.contains(m)),
        (Base::Enum(_), Base::Str(_)) => fits(&Ty { base: actual.base.as_str(), nullable: actual.nullable }, expected),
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
            same_dbs: HashMap::new(),
            item_ns: None,
            item_nss: Vec::new(),
            db_order: Vec::new(),
            aliases: HashMap::new(),
            fns: HashMap::new(),
            ctes: HashMap::new(),
            used_ctes: Vec::new(),
            outer: Vec::new(),
            param_ranges: HashMap::new(),
            trigger_items: HashMap::new(),
            file_trust: None,
            views: HashMap::new(),
            pending_view: None,
            outer_visible: 0,
            outer_hits: 0,
            local_lets: HashMap::new(),
            types: HashMap::new(),
            value_db: None,
            unresolved: std::collections::HashSet::new(),
            rec_step: None,
            rec_outer: 0,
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
            pedantic: false,
            strict: false,
            in_tx: false,
            exporting: false,
            emptied: Vec::new(),
            stale: HashMap::new(),
            failed_tables: Vec::new(),
            history: Vec::new(),
            pending_size: Vec::new(),
            trigger_event: None,
            guards: None,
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

    fn dialect(&self, db: &str) -> Option<Dialect> {
        self.dbs.get(db).and_then(|d| d.kind)
    }

    /// `syntax_errors`: offsets of lexer and parser errors. With any of them, statements may have
    /// been skipped, so "never used" lints would be unreliable.
    pub fn check_program(mut self, prog: &'p Program, syntax_errors: &[usize]) -> Checked {
        self.syntax_errors = syntax_errors.to_vec();
        self.item_nss = prog.items.iter().map(|i| i.ns.clone()).collect();
        let syntax_errors = !syntax_errors.is_empty();
        let mut stmts = Vec::new();
        let mut exports: Vec<(usize, &'p FnDef)> = Vec::new();
        // whether the file trusts its data decides how columns are read, before the first item
        for item in &prog.items {
            if let ItemKind::FileLint(a) = &item.kind
                && a.lint.name == "unenforced_types"
            {
                self.file_trust = match a.level.name.as_str() {
                    "allow" => Some(crate::diag::Level::Allow),
                    "deny" => Some(crate::diag::Level::Deny),
                    _ => Some(crate::diag::Level::Warn),
                };
            }
        }
        let fn_names: std::collections::HashSet<&str> = prog.items.iter().filter_map(|it| if let ItemKind::Fn(d) = &it.kind { Some(d.name.name.as_str()) } else { None }).collect();
        for (i, item) in prog.items.iter().enumerate() {
            self.visible = i;
            self.used_ctes.clear();
            self.expansion = 0;
            self.expansion_reported = false;
            self.poisoned_use = false;
            self.item_span = item.span.clone();
            self.item_ns = item.ns.clone();
            let before = self.diags.len();
            let before_size = self.pending_size.len();
            self.lint_attrs(i, &item.attrs);
            self.named_args(item, &fn_names);
            self.syntax_lints(item);
            match &item.kind {
                ItemKind::Db { name, dialect, conn, conn_span } => self.db_item(i, name, dialect, conn, conn_span),
                ItemKind::FileLint(attr) => {
                    if let Some(l) = self.lint_attr(attr) {
                        self.file_lints.push(l);
                    }
                }
                ItemKind::Alias { name, value } => self.alias_item(i, name, value),
                ItemKind::TypeDef { name, fields } => self.type_item(i, name, fields),
                ItemKind::EnumDef { name, members } => self.enum_item(i, name, members),
                ItemKind::Fire { expr, bang } => match self.fire(expr, bang) {
                    Some((db, kind, one)) => {
                        let ctes = self.take_ctes();
                        stmts.push(Stmt { db, kind, item: i, span: expr.span.clone(), export: None, tx: None, one, ctes });
                    }
                    None => self.ensure_error(before, &item.span),
                },
                ItemKind::Tx { db, stmts: body, close } => self.tx_item(i, db, body, close, &mut stmts),
                ItemKind::Threshold { level, metric, value, value_span } => self.threshold_item(level, metric, value, value_span),
                ItemKind::Let { name, value, life: LetLife::Trigger, .. } => {
                    // a trigger lives in the database: its name is one of the file's names too
                    if !self.duplicate_name(name) {
                        self.trigger_items.insert(name.name.clone(), name.span.clone());
                        let bang = value.span.end..value.span.end;
                        match self.fire(value, &bang) {
                            Some((db, kind, one)) => {
                                let ctes = self.take_ctes();
                                stmts.push(Stmt { db, kind, item: i, span: value.span.clone(), export: None, tx: None, one, ctes });
                            }
                            None => self.ensure_error(before, &item.span),
                        }
                    }
                }
                ItemKind::Let { name, value, rec, life } => {
                    self.let_item(i, name, value, *rec, *life);
                    if let Some(s) = self.pending_view.take() {
                        stmts.push(s);
                    }
                }
                ItemKind::Impact { on } => {
                    if self.impact.is_some() {
                        self.emit(Diagnostic::error("E0338", "`#impact` is set more than once").primary(item.span.clone(), "second `#impact`").help("keep one `#impact on;` or `#impact off;`"));
                    }
                    self.impact = Some(*on);
                }
                ItemKind::Guards { loud, span } => {
                    if self.guards.is_some() {
                        self.emit(Diagnostic::error("E0338", "`#guards` is set more than once").primary(item.span.clone(), "second `#guards`").help("keep one `#guards silent;` or `#guards loud;`"));
                    }
                    self.guards = Some(*loud);
                    if *loud {
                        self.emit(
                            Diagnostic::named(crate::diag::Severity::Info, "guards", "loud guards: an invalid stored value always fails the statement")
                                .primary(span.clone(), "set here, for the whole file")
                                .note("filters can no longer test a checked column's stored value first, so SQLite cannot use an index on it: queries that filter on such columns may be much slower")
                                .help("`#allow(unenforced_types, \"<why>\")` on trusted data, or `#guards silent;` (the default), keeps the index searches"),
                        );
                    }
                }
                ItemKind::Pedantic => self.pedantic = true,
                ItemKind::Strict => self.strict = true,
                ItemKind::Bare { expr } => self.bare(expr),
                // replaced by the imported definitions before checking
                ItemKind::Use { .. } => {}
                ItemKind::Unsupported { name } => {
                    if let Some(n) = name {
                        self.poisoned.insert(n.name.clone());
                    }
                }
                // Exported fns run after the script, so their bodies are checked against the
                // schema as the script leaves it: after every item. Their names exist from here.
                ItemKind::Fn(def) if def.bang.is_some() => {
                    if !self.duplicate_name(&def.name) {
                        self.fns.insert(def.name.name.clone(), FnEntry { def, index: i, used: Cell::new(false) });
                        self.lint_shadowed_builtin(def);
                        exports.push((i, def));
                    }
                }
                ItemKind::Fn(def) => {
                    let _ = self.fn_item(i, def, false);
                }
            }
            // a statement that failed may have stopped before it looked at every name it uses:
            // those names are not reported as unused
            if self.diags[before..].iter().any(|d| d.severity == crate::diag::Severity::Error) {
                // (not the name the item itself defines: whether that is used is decided elsewhere)
                let own = match &item.kind {
                    ItemKind::Let { name, .. } | ItemKind::Alias { name, .. } | ItemKind::TypeDef { name, .. } | ItemKind::EnumDef { name, .. } => Some(name.name.as_str()),
                    ItemKind::Fn(def) => Some(def.name.name.as_str()),
                    _ => None,
                };
                // (names only: not words in strings or comments)
                let lexed = crate::tokenizer::tokenize_str(self.text(&item.span));
                for t in lexed.tokens.iter().filter(|t| t.token_type == crate::tokenizer::TokenType::Identifier && Some(t.value.as_str()) != own) {
                    self.unresolved.insert(t.value.clone());
                }
            }
            for d in &mut self.diags[before..] {
                d.item.get_or_insert(i);
            }
            for l in &mut self.pending_size[before_size..] {
                l.diag.item.get_or_insert(i);
            }
        }
        for (i, def) in exports {
            let item = &prog.items[i];
            self.visible = i;
            self.used_ctes.clear();
            self.expansion = 0;
            self.expansion_reported = false;
            self.poisoned_use = false;
            self.item_span = item.span.clone();
            self.item_ns = item.ns.clone();
            let before = self.diags.len();
            let before_size = self.pending_size.len();
            match self.fn_item(i, def, true) {
                Some(stmt) => stmts.push(stmt),
                None => self.ensure_error(before, &item.span),
            }
            for d in &mut self.diags[before..] {
                d.item.get_or_insert(i);
            }
            for l in &mut self.pending_size[before_size..] {
                l.diag.item.get_or_insert(i);
            }
        }
        // statements in source order (a stable sort keeps a transaction's statements together)
        stmts.sort_by_key(|s| s.item);
        self.dialect_limits(&stmts);
        if !syntax_errors && !self.any_expansion_cut {
            self.lint_let_columns(&stmts, &prog.items);
        }
        self.note_history();
        // unused bindings
        let mut unused: Vec<(usize, Diagnostic)> = Vec::new();
        // after a cut-off expansion, some definitions were never reached, so "unused" would be wrong
        if !syntax_errors && !self.any_expansion_cut {
            for (name, a) in &self.aliases {
                if !self.unresolved.contains(name) && !a.used.get() && !prog.items[a.index].imported {
                    let mut d = Diagnostic::lint(Lint::UnusedAlias, format!("alias `{name}` is never used"))
                        .primary(a.span.clone(), "defined here")
                        .help("remove it, or use it in a fired statement");
                    d.item = Some(a.index);
                    unused.push((a.span.start, d));
                }
            }
            for (name, f) in &self.fns {
                if !self.unresolved.contains(name) && f.def.bang.is_none() && !f.used.get() && !prog.items[f.index].imported {
                    let mut d = Diagnostic::lint(Lint::UnusedFn, format!("function `{name}` is never used"))
                        .primary(f.def.name.span.clone(), "defined here")
                        .help("a fn without `!` is only inlined where it is called; fire its body with `!` to export it as a prepared statement");
                    d.item = Some(f.index);
                    unused.push((f.def.name.span.start, d));
                }
            }
            for (name, c) in &self.ctes {
                if !self.unresolved.contains(name) && !c.used.get() && prog.items.get(c.index).is_none_or(|i| !i.imported) {
                    let mut d = Diagnostic::lint(Lint::UnusedLet, format!("`let {name}` is never used")).primary(c.span.clone(), "defined here");
                    d.item = Some(c.index);
                    unused.push((c.span.start, d));
                }
            }
            for (name, t) in &self.types {
                if !self.unresolved.contains(name) && !t.used.get() && !prog.items[t.index].imported {
                    let mut d = Diagnostic::lint(Lint::UnusedType, format!("type `{name}` is never used")).primary(t.span.clone(), "defined here");
                    d.item = Some(t.index);
                    unused.push((t.span.start, d));
                }
            }
            for (name, db) in &self.dbs {
                if !self.unresolved.contains(name) && !db.used.get() && !prog.items[db.index].imported {
                    let mut d = Diagnostic::lint(Lint::UnusedDb, format!("database `{name}` is declared but never used")).primary(db.span.clone(), "declared here");
                    d.item = Some(db.index);
                    unused.push((db.span.start, d));
                }
            }
        }
        // a definition with an error of its own is reported once, not also as unused
        let errors: Vec<usize> = self.diags.iter().filter(|d| d.severity == crate::diag::Severity::Error).filter_map(|d| d.primary_span().map(|s| s.start)).collect();
        unused.retain(|(_, d)| d.item.and_then(|i| prog.items.get(i)).is_none_or(|it| !errors.iter().any(|e| it.span.contains(e))));
        unused.sort_by_key(|(s, _)| *s);
        self.diags.extend(unused.into_iter().map(|(_, d)| d));
        let dbs = self.db_order.iter().map(|n| (n.clone(), self.dbs[n].dialect.clone(), self.dbs[n].conn.clone())).collect();
        let cols = |t: &Table| t.columns.iter().map(|c| (c.name.clone(), c.ty.clone())).collect::<Vec<_>>();
        // a `let` inside a fn has a name of its own per expansion (`fn.name`): not listed
        let mut lets: Vec<(String, Vec<(String, Ty)>)> = self.ctes.iter().filter(|(n, _)| !n.contains('.')).map(|(n, c)| (n.clone(), cols(&c.table))).collect();
        for (n, (db, _, _)) in &self.views {
            if let Some(t) = self.dbs.get(db).and_then(|d| d.tables.as_ref()).and_then(|m| m.get(n)) {
                lets.push((n.clone(), cols(t)));
            }
        }
        lets.sort_by(|a, b| a.0.cmp(&b.0));
        Checked { stmts, dbs, diags: self.diags, file_lints: self.file_lints, item_lints: self.item_lints, allows: self.allows, thresholds: self.thresholds, impact: self.impact, pedantic: self.pedantic, strict: self.strict, lets, size_lints: self.pending_size, loud_guards: self.guards == Some(true) }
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
            // replaces everything between the lint name and `)`, including a blank reason
            let gap = a.lint.span.end..a.span.end.saturating_sub(1).max(a.lint.span.end);
            self.emit(
                Diagnostic::error("E0701", format!("`#allow({})` needs a reason", a.lint.name))
                    .primary(a.span.clone(), "silencing a lint must be justified")
                    .note("reasons are copied into the build manifest so reviewers can audit them")
                    .suggest("add a reason", gap, ", \"<why this is fine>\"", Applicability::HasPlaceholders),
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
            .or_else(|| self.same_dbs.get(name).map(|d| d.span.clone()))
            .or_else(|| self.aliases.get(name).map(|a| a.span.clone()))
            .or_else(|| self.fns.get(name).map(|f| f.def.name.span.clone()))
            .or_else(|| self.ctes.get(name).map(|c| c.span.clone()))
            .or_else(|| self.types.get(name).map(|t| t.span.clone()))
            .or_else(|| self.trigger_items.get(name).cloned())
    }

    /// Whether an SQL alias is already used by an enclosing query.
    fn alias_taken(&self, alias: &str) -> bool {
        self.outer.iter().any(|r| r.sources.iter().any(|s| s.alias.eq_ignore_ascii_case(alias)))
    }

    /// A new query over a table, with an SQL alias that does not clash with enclosing queries.
    fn new_query(&self, db: String, table: Rc<Table>, span: Span) -> QState {
        let mut alias = table.name.clone();
        let mut n = 2;
        while self.alias_taken(&alias) {
            alias = format!("{}_{n}", table.name);
            n += 1;
        }
        QState::new(db, table, span, alias)
    }

    /// The `let`s the current statement uses, with their dependencies, in definition order.
    fn take_ctes(&mut self) -> Vec<Cte> {
        let mut names: Vec<String> = std::mem::take(&mut self.used_ctes);
        let mut i = 0;
        while i < names.len() {
            if let Some(c) = self.ctes.get(&names[i]) {
                for d in c.deps.clone() {
                    if !names.contains(&d) {
                        names.push(d);
                    }
                }
            }
            i += 1;
        }
        names.sort_by_key(|n| self.ctes.get(n).map(|c| c.index).unwrap_or(usize::MAX));
        names.dedup();
        // every CTE after the ones it reads (a `let` may read a local CTE registered after it,
        // such as a `values` table or a joined query); otherwise definition order
        let mut ordered: Vec<String> = Vec::new();
        while ordered.len() < names.len() {
            let before = ordered.len();
            for n in &names {
                let ready = !ordered.contains(n) && self.ctes.get(n).is_none_or(|c| c.deps.iter().all(|d| ordered.contains(d) || !names.contains(d) || d == n));
                if ready {
                    ordered.push(n.clone());
                }
            }
            if ordered.len() == before {
                // a cycle (not possible for `let`s): keep the rest in definition order
                ordered.extend(names.iter().filter(|n| !ordered.contains(n)).cloned().collect::<Vec<_>>());
            }
        }
        let names = ordered;
        names.iter().filter_map(|n| self.ctes.get(n).map(|c| Cte { name: n.clone(), select: c.select.clone(), recursive: c.recursive, values: c.values.clone() })).collect()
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
    /// A name as the file of the current item writes it: in a file imported as `lib`, its own
    /// definitions are `lib.x` inside the compiler, and `x` there. None for a name of another
    /// namespace, which that file cannot write that way.
    fn written_name<'n>(&self, n: &'n str) -> Option<&'n str> {
        match self.current_ns() {
            Some(p) => n.strip_prefix(p.as_str()).and_then(|r| r.strip_prefix('.')).filter(|r| !r.contains('.')),
            None => Some(n),
        }
    }

    /// The namespace of the file the code being checked is written in: the item of an alias or
    /// fn being expanded, else the current item.
    fn current_ns(&self) -> &Option<String> {
        self.expanding.last().and_then(|e| self.item_nss.get(e.2)).unwrap_or(&self.item_ns)
    }

    /// A name written in the current item's file, as the compiler knows it.
    fn full_name(&self, n: &str) -> String {
        match self.current_ns() {
            Some(p) => format!("{p}.{n}"),
            None => n.to_string(),
        }
    }

    fn check_shadow(&mut self, name: &Ident) {
        if let Some(prev) = self.global_span(&self.full_name(&name.name)) {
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
        // the same database under another name: one database (one schema model, one output)
        let key = |d: &str, c: &str| if d == "sqlite" && c != ":memory:" { crate::normalize(std::path::Path::new(c)).display().to_string() } else { c.to_string() };
        let same = self.db_order.iter().find(|n| self.dbs.get(*n).is_some_and(|e| e.dialect == dialect.name && key(&e.dialect, &e.conn) == key(&dialect.name, conn))).cloned();
        if let Some(db) = same {
            self.same_dbs.insert(name.name.clone(), SameDb { db, index, span: name.span.clone() });
            return;
        }
        let mut tables = None;
        let kind = Dialect::parse(&dialect.name);
        if kind.is_some() {
            let help = match kind {
                Some(Dialect::Postgres) => "give a schema snapshot (a path relative to the .yql file, written by `yqlc schema pull`), a `postgres://` URL, or `env:VAR`",
                _ => "relative paths are resolved from the directory of the .yql file",
            };
            match self.loader.load(&dialect.name, conn) {
                Ok(schema) => tables = Some(schema.tables.into_iter().map(|t| (t.name.clone(), Rc::new(t))).collect()),
                Err(e) => self.emit(Diagnostic::error("E0501", format!("cannot read the schema of `{}`", name.name)).primary(conn_span.clone(), e).note("yqlc reads the schema at compile time to type-check queries").help(help)),
            }
        }
        else if DIALECTS.contains(&dialect.name.as_str()) {
            self.emit(
                Diagnostic::error("E0110", format!("the `{}` dialect is not supported yet", dialect.name))
                    .primary(dialect.span.clone(), "only `sqlite` and `postgres` are implemented in this version")
                    .note("mysql and tsql are planned (docs/SPEC.md §2)"),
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
        self.dbs.insert(name.name.clone(), DbEntry { dialect: dialect.name.clone(), kind, conn: conn.to_string(), tables, index, span: name.span.clone(), used: Cell::new(false) });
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
        if t.path.len() == 1 && t.args.is_empty() && let Some(members) = self.enum_type(&head.name) {
            return Some(PType::Value(Ty { base: Base::Enum(members), nullable: t.nullable }));
        }
        if t.path.len() == 1 && t.args.is_empty() && self.types.get(&head.name).is_some_and(|r| r.index < self.visible) {
            self.types[&head.name].used.set(true);
            let n = &head.name;
            self.emit(
                Diagnostic::error("E0208", format!("`{n}` is a record type, not a value type"))
                    .primary(t.span.clone(), "a record describes the rows of a query")
                    .suggest(format!("a query with these columns is `Query<{n}>`"), t.span.clone(), format!("Query<{n}>"), Applicability::MaybeIncorrect),
            );
            return None;
        }
        if t.path.len() != 1 || !SCALAR_TYPES.contains(&head.name.as_str()) {
            let mut d = Diagnostic::error("E0208", format!("unknown type `{}`", t.path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join("."))).primary(t.span.clone(), "not a type");
            // a table name where a query type is meant: `-> Track` instead of `-> Query<Track>`
            let n_diags = self.diags.len();
            let is_table = t.args.is_empty() && self.query_type(t).is_some();
            self.diags.truncate(n_diags);
            if is_table {
                let written = self.text(&t.span).trim_end_matches('?').to_string();
                let what = if self.types.contains_key(&written) { "a record type" } else { "a table" };
                d = d.note(format!("`{written}` is {what}; a value of a whole query has the type `Query<{written}>`")).suggest(
                    format!("write `Query<{written}>`"),
                    t.span.clone(),
                    format!("Query<{written}>"),
                    Applicability::MaybeIncorrect,
                );
            }
            else if let Some(s) = did_you_mean(&head.name, SCALAR_TYPES.iter().copied().chain(["Query"])) {
                d = d.suggest(format!("did you mean `{s}`?"), head.span.clone(), s, certainty(&head.name, s));
            }
            d = d.note("types are `i32 i64 f64 Decimal bool String String<N> Date Time DateTime Bytes Uuid Json`, `T?`, and `Query<Table>`");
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
                "DateTimeTz" => Base::DateTimeTz,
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
        if t.path.len() == 1
            && t.args.is_empty()
            && !t.nullable
            && let Some(r) = self.types.get(&t.path[0].name)
            && r.index < self.visible
            && r.members.is_none()
        {
            r.used.set(true);
            return Some(PType::Record(r.table.clone()));
        }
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

    /// `registered`: the name was entered when the item was reached (exported fns are checked later).
    /// `shadowed_builtin`: an fn named like a built-in function.
    fn lint_shadowed_builtin(&mut self, def: &FnDef) {
        if FUNCTIONS.contains(&def.name.name.as_str()) || FUTURE_FUNCTIONS.contains(&def.name.name.as_str()) {
            let n = &def.name.name;
            let what = if funcs::INTERVALS.contains(&n.as_str()) { "interval" } else if funcs::WINDOW_FUNCTIONS.contains(&n.as_str()) { "window function" } else { "function" };
            self.emit(
                Diagnostic::lint(Lint::ShadowedBuiltin, format!("fn `{n}` hides the built-in {what} `{n}`"))
                    .primary(def.name.span.clone(), "same name as a built-in")
                    .note(format!("every `{n}(...)` in this file would call this fn instead of the built-in"))
                    .help("rename the fn")
                    .help("if hiding the built-in is intended, say so with `#allow(shadowed_builtin, \"<why>\")`"),
            );
        }
    }

    fn fn_item(&mut self, index: usize, def: &'p FnDef, registered: bool) -> Option<Stmt> {
        if !registered {
            if self.duplicate_name(&def.name) {
                return None;
            }
            self.fns.insert(def.name.name.clone(), FnEntry { def, index, used: Cell::new(false) });
            self.lint_shadowed_builtin(def);
        }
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
            let mut value = texpr(TKind::Param { index: i, name: p.name.name.clone() }, ty.clone(), p.name.span.clone());
            // the application binds the value: its type is checked when the statement runs
            if let Some(check) = Check::for_type(&ty.base) {
                let msg = format!("parameter {} is not a valid {}", p.name.name, ty.base);
                value = texpr(TKind::guard(value, check, msg, None), ty.clone(), p.name.span.clone());
            }
            frame.insert(p.name.name.clone(), Local { kind: LocalKind::Value(value), span: p.name.span.clone(), used: Cell::new(false) });
            export_params.push(ExportParam { name: p.name.name.clone(), ty: ty.clone(), range: None });
        }
        self.add_local_aliases(&mut frame, def);
        let saved = std::mem::replace(&mut self.locals, frame);
        self.param_ranges.clear();
        let bang = def.bang.clone().expect("checked above");
        let before = self.diags.len();
        self.exporting = true;
        let fired = self.fire(&def.body, &bang);
        self.exporting = false;
        let frame = std::mem::replace(&mut self.locals, saved);
        // after an error the body may not have been checked completely
        if !self.errors_since(before) {
            self.unused_locals(&frame, def);
        }
        let (db, kind, one) = fired?;
        // A whole-table aggregate (no `group_by`) returns exactly one row; filtering groups
        // (HAVING), an offset or `limit(0)` can leave none.
        let (one, exact_agg) = match &kind {
            StmtKind::Select(s) if s.group_by.is_empty() && s.compound.is_empty() && s.cols.iter().any(|c| c.expr.has_agg()) => {
                let may_drop = !s.having.is_empty() || s.offset.is_some() || s.limit.as_ref().is_some_and(|l| !matches!(l.kind, TKind::Int(n) if n >= 1));
                (true, !may_drop)
            }
            _ => (one, false),
        };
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
            // inserting one record returns exactly one row, unless a conflict skips it
            let exact = exact_agg || one && matches!(&kind, StmtKind::Insert(i) if !matches!(&i.conflict, Some(c) if c.action == crate::ir::ConflictAction::Nothing));
            self.check_export_ret(r, kind.result_cols(), one, exact, def);
        }
        for (i, p) in export_params.iter_mut().enumerate() {
            p.range = self.param_ranges.get(&i).map(|&m| (-m, m));
        }
        let span = def.body.span.clone();
        let ctes = self.take_ctes();
        let result_type = def.ret.as_ref().filter(|r| r.path.len() == 1 && self.types.get(&r.path[0].name).is_some_and(|t| t.members.is_none())).map(|r| r.path[0].name.clone());
        Some(Stmt { db, kind, item: index, span, export: Some(Export { name: def.name.name.replace('.', "_"), doc: def.doc.clone(), params: export_params, result_type }), tx: None, one, ctes })
    }

    /// `let name = query;` and `let rec name = base.union_all(step);`: a named query (CTE), usable
    /// like a read-only table by later statements.
    fn let_item(&mut self, index: usize, name: &Ident, value: &'p Expr, rec: bool, life: LetLife) {
        let before = self.diags.len();
        self.let_inner(index, name, value, rec, life);
        if !self.ctes.contains_key(&name.name) && !self.views.contains_key(&name.name) && self.global_span(&name.name).is_none() {
            // the `let` failed: later uses of its name are follow-on errors and stay quiet, but
            // the failure itself must have been reported
            self.ensure_error(before, &(name.span.start..value.span.end));
            self.poisoned.insert(name.name.clone());
            if life != LetLife::Cte {
                // a failed `let view`: `Db.name` is a follow-on error too
                let dbs: Vec<String> = self.db_order.clone();
                self.failed_tables.extend(dbs.into_iter().map(|d| (d, name.name.clone())));
            }
        }
    }

    fn let_inner(&mut self, index: usize, name: &Ident, value: &'p Expr, rec: bool, life: LetLife) {
        if self.duplicate_name(name) {
            return;
        }

        self.used_ctes.clear();
        let (base_expr, step) = match (&value.kind, rec) {
            (ExprKind::Method { recv, name: m, args, .. }, true) if matches!(m.name.as_str(), "union" | "union_all") && args.len() == 1 => (&**recv, Some((m, &args[0].expr))),
            (_, true) => {
                // still check the query, for its own errors and so its names count as used
                let _ = self.cte_body(value);
                self.emit(
                    Diagnostic::error("E0342", "`let rec` must be `base.union_all(step)` or `base.union(step)`")
                        .primary(value.span.clone(), "not a recursive query")
                        .help("the base rows come first; the step refers to the `let rec` name to produce more rows"),
                );
                return;
            }
            _ => (value, None),
        };
        let Some((db, base)) = self.cte_body(base_expr) else { return };
        let mut deps = std::mem::take(&mut self.used_ctes);
        if let Some(t) = self.dbs.get(&db).and_then(|d| d.tables.as_ref()).and_then(|ts| ts.keys().find(|t| t.eq_ignore_ascii_case(&name.name)).cloned()) {
            self.emit(
                Diagnostic::error("E0341", format!("`let {}` has the same name as the table `{db}.{t}`", name.name))
                    .primary(name.span.clone(), "in SQL this name would hide the table")
                    .help("choose a different name"),
            );
            return;
        }
        if life != LetLife::Cte && step.is_none() {
            // a view: a schema change, run by the script; later statements read it like a table
            self.used_ctes = deps;
            let ctes = self.take_ctes();
            if !self.no_table_function(base.tables().iter().chain(ctes.iter().flat_map(|c| c.select.tables()).collect::<Vec<_>>().iter()), &value.span, "a view") {
                return;
            }
            let ddl = Ddl::CreateView { name: name.name.clone(), select: Box::new(base), temp: life == LetLife::Temp, ctes };
            self.apply_ddl(&db, &ddl);
            self.views.insert(name.name.clone(), (db.clone(), index, name.span.clone()));
            self.pending_view = Some(Stmt { db, kind: StmtKind::Ddl(ddl), item: index, span: name.span.start..value.span.end, export: None, tx: None, one: false, ctes: Vec::new() });
            return;
        }
        let table = |sel: &Select| cte_table(&name.name, None, sel);
        let entry = CteEntry { db: db.clone(), table: table(&base), select: base, index, span: name.span.clone(), used: Cell::new(false), deps: Vec::new(), recursive: false, values: None };
        let Some((op_name, step_expr)) = step else {
            self.ctes.insert(name.name.clone(), CteEntry { deps, ..entry });
            return;
        };
        // the step sees the `let rec` itself, with the base's columns
        let entry = CteEntry { recursive: true, ..entry };
        self.ctes.insert(name.name.clone(), entry);
        let saved_visible = self.visible;
        self.visible = index + 1;
        let saved_rec = self.rec_step.replace(name.name.clone());
        let saved_depth = std::mem::replace(&mut self.rec_outer, self.outer.len());
        let step_checked = self.cte_body(step_expr);
        self.rec_outer = saved_depth;
        self.rec_step = saved_rec;
        self.visible = saved_visible;
        let self_refs = self.used_ctes.iter().filter(|n| **n == name.name).count();
        deps.extend(self.used_ctes.drain(..).filter(|n| *n != name.name));
        let Some((step_db, step_sel)) = step_checked else {
            self.ctes.remove(&name.name);
            return;
        };
        let base_cols = self.ctes[&name.name].select.cols.clone();
        if !self.rec_step_ok(&name.name, &db, &base_cols, step_expr, &step_db, &step_sel, self_refs) {
            self.ctes.remove(&name.name);
            return;
        }
        let op = if op_name.name == "union" { SetOp::Union } else { SetOp::UnionAll };
        let e = self.ctes.get_mut(&name.name).expect("inserted above");
        e.select.compound.push((op, step_sel));
        e.deps = deps;
        if life != LetLife::Cte {
            // `let rec view`: a view over the recursive query, which keeps the view's name inside
            // it (`CREATE VIEW x AS WITH RECURSIVE x AS (…) SELECT … FROM x`)
            let e = self.ctes.remove(&name.name).expect("inserted above");
            let n = &name.name;
            let cols = e.select.cols.iter().map(|c| OutCol { expr: texpr(TKind::Column { table: n.clone(), name: c.name.clone() }, c.expr.ty.clone(), name.span.clone()), name: c.name.clone() }).collect();
            let select = Select {
                compound: Vec::new(),
                from: From { table: n.clone(), alias: n.clone(), keys: Vec::new(), collations: Vec::new(), args: None },
                joins: Vec::new(),
                distinct: false,
                cols,
                wheres: Vec::new(),
                group_by: Vec::new(),
                having: Vec::new(),
                order: Vec::new(),
                limit: None,
                offset: None,
                one: false,
            };
            self.used_ctes = e.deps.clone();
            let mut ctes = self.take_ctes();
            ctes.push(Cte { name: n.clone(), select: e.select, recursive: true, values: None });
            if !self.no_table_function(ctes.iter().flat_map(|c| c.select.tables()).collect::<Vec<_>>().iter(), &value.span, "a view") {
                return;
            }
            let ddl = Ddl::CreateView { name: n.clone(), select: Box::new(select), temp: life == LetLife::Temp, ctes };
            self.apply_ddl(&db, &ddl);
            self.views.insert(n.clone(), (db.clone(), index, name.span.clone()));
            self.pending_view = Some(Stmt { db, kind: StmtKind::Ddl(ddl), item: index, span: name.span.start..value.span.end, export: None, tx: None, one: false, ctes: Vec::new() });
        }
    }

    /// The rules for the step of a `let rec` named `name` (reported as E0342 / E0301).
    #[allow(clippy::too_many_arguments)]
    fn rec_step_ok(&mut self, name: &str, db: &str, base_cols: &[OutCol], step_expr: &Expr, step_db: &str, step_sel: &Select, self_refs: usize) -> bool {
        let fail = |s: &mut Self, msg: String, label: &str| {
            s.emit(Diagnostic::error("E0342", msg).primary(step_expr.span.clone(), label.to_string()));
            false
        };
        if step_db != db {
            return fail(self, "the step of a `let rec` must run on the same database".to_string(), "another database");
        }
        if self_refs != 1 {
            let msg = if self_refs == 0 { format!("the step does not refer to `{name}`, so nothing is recursive; use a plain `let`") } else { format!("the step refers to `{name}` more than once") };
            return fail(self, msg, "the step");
        }
        if !step_sel.group_by.is_empty() || step_sel.cols.iter().any(|c| c.expr.has_agg() || c.expr.has_window()) || step_sel.order.iter().any(|k| k.expr.has_window()) || step_sel.distinct {
            return fail(self, "the step of a `let rec` cannot group, aggregate, use window functions or `.distinct()`".to_string(), "not allowed in a recursive step");
        }
        if base_cols.len() != step_sel.cols.len() {
            return fail(self, format!("the step returns {} columns, the base {}", step_sel.cols.len(), base_cols.len()), "different number of columns");
        }
        for (b, st) in base_cols.iter().zip(&step_sel.cols) {
            if !fits(&st.expr.ty, &b.expr.ty) {
                self.emit(
                    Diagnostic::error("E0301", format!("column `{}` is `{}` in the base but `{}` in the step", b.name, b.expr.ty, st.expr.ty))
                        .primary(st.expr.span.clone(), format!("this is `{}`", st.expr.ty))
                        .note("columns are matched by position; the step's values must fit the base's types"),
                );
                return false;
            }
        }
        true
    }

    /// `let rec` inside a fn body: like `local_let`, with the step checked while the name reads
    /// the CTE's own rows (the base's columns).
    fn local_let_rec(&mut self, id: &Ident, value: &'p Expr, order: usize, fn_name: &str, row: Option<&Row>) -> Option<String> {
        let (base_expr, op_name, step_expr) = match &value.kind {
            ExprKind::Method { recv, name: m, args, .. } if matches!(m.name.as_str(), "union" | "union_all") && args.len() == 1 => (&**recv, m, &args[0].expr),
            _ => {
                // still check the query, for its own errors and so its names count as used
                let saved_used = std::mem::take(&mut self.used_ctes);
                let _ = self.cte_body(value);
                self.used_ctes = saved_used;
                self.emit(
                    Diagnostic::error("E0342", "`let rec` must be `base.union_all(step)` or `base.union(step)`")
                        .primary(value.span.clone(), "not a recursive query")
                        .help("the base rows come first; the step refers to the `let rec` name to produce more rows"),
                );
                return None;
            }
        };
        let key = self.local_let(id, base_expr, order, fn_name, row)?;
        if let Some(e) = self.ctes.get_mut(&key) {
            e.recursive = true;
        }
        // inside the step, the name is this CTE
        if let Some(LocalKind::Let { cte, .. }) = self.locals.get(&id.name).map(|l| &l.kind) {
            *cte.borrow_mut() = Some(Some(key.clone()));
        }
        let saved_limit = std::mem::replace(&mut self.local_alias_limit, order + 1);
        // as in `local_let`: the caller's aliases are taken, its rows are not visible
        if let Some(r) = row {
            self.outer.push(r.clone());
        }
        let saved_outer = std::mem::replace(&mut self.outer_visible, self.outer.len());
        let saved_used = std::mem::take(&mut self.used_ctes);
        let saved_rec = self.rec_step.replace(key.clone());
        // the caller's row is on `outer` (for its aliases): only rows above it mean a subquery
        let saved_depth = std::mem::replace(&mut self.rec_outer, self.outer.len());
        let step = self.cte_body(step_expr);
        self.rec_outer = saved_depth;
        self.rec_step = saved_rec;
        let used = std::mem::replace(&mut self.used_ctes, saved_used);
        self.local_alias_limit = saved_limit;
        self.outer_visible = saved_outer;
        if row.is_some() {
            self.outer.pop();
        }
        let self_refs = used.iter().filter(|n| **n == key).count();
        let ok = step.and_then(|(step_db, step_sel)| {
            let probe = texpr(TKind::Exists { select: Box::new(step_sel.clone()), correlated: false }, Ty::bool(), step_expr.span.clone());
            // the step reads its own CTE; any other table outside it is an enclosing row
            if let Some(r) = query::subquery_outer_refs(&probe).first() {
                self.emit(
                    Diagnostic::error("E0356", format!("`let {}` cannot depend on the row it is used under", id.name))
                        .primary(step_expr.span.clone(), "a `let` is computed once for the whole statement")
                        .secondary(r.span.clone(), "this refers to an enclosing row")
                        .help("use `alias` to substitute the query where it is used instead"),
                );
                return None;
            }
            let (db, base_cols) = (self.ctes[&key].db.clone(), self.ctes[&key].select.cols.clone());
            self.rec_step_ok(&id.name, &db, &base_cols, step_expr, &step_db, &step_sel, self_refs).then_some(step_sel)
        });
        let Some(step_sel) = ok else {
            self.ctes.remove(&key);
            self.used_ctes.retain(|n| *n != key);
            return None;
        };
        let op = if op_name.name == "union" { SetOp::Union } else { SetOp::UnionAll };
        let e = self.ctes.get_mut(&key).expect("registered by local_let");
        e.select.compound.push((op, step_sel));
        e.deps.extend(used.into_iter().filter(|n| *n != key));
        Some(key)
    }

    /// The query of a `let`: rows must be chosen explicitly (`.where` / `.all_rows()`); all
    /// columns are kept unless `.select(...)` narrows them.
    fn cte_body(&mut self, e: &'p Expr) -> Option<(String, Select)> {
        // a value (operator, literal, column, …) can never be a query: say so before checking it
        let query_shaped = matches!(e.kind, ExprKind::Method { .. } | ExprKind::Member { .. } | ExprKind::Name(_) | ExprKind::Call { .. } | ExprKind::Paren(_) | ExprKind::AddColumn { .. } | ExprKind::CreateTable(_) | ExprKind::Error);
        if !query_shaped {
            self.emit(
                Diagnostic::error("E0312", "`let` names a query")
                    .primary(e.span.clone(), "this is a value, not a query")
                    .help("to name a value or condition, use `alias`"),
            );
            return None;
        }
        let q = match self.expr(e, None) {
            Val::Query(q) => *q,
            Val::Table { db, table, span } => self.new_query(db, table, span),
            Val::Error => return None,
            _ => {
                self.emit(
                    Diagnostic::error("E0312", "`let` names a query")
                        .primary(e.span.clone(), "not a query")
                        .help("to name a value or condition, use `alias`"),
                );
                return None;
            }
        };
        if let Some((dml, dspan)) = &q.dml {
            let msg = if matches!(dml, query::Dml::Ddl(_)) { "a `let` cannot change the schema" } else { "a `let` cannot write rows" };
            self.emit(Diagnostic::error("E0312", msg).primary(e.span.clone(), "a `let` names a query that reads rows").secondary(dspan.clone(), format!("the `.{}()`", dml.verb())));
            return None;
        }
        let db = q.db.clone();
        self.lint_ignored_order(&q, "a `let`");
        self.finish_select(q, &e.span, e.span.end, true).map(|s| (db, s))
    }

    /// The first use of a `let` inside a fn body in one expansion of the fn: checks its query and
    /// registers it as a CTE named `fn.name` (`fn.name_2`, … for later expansions, which may
    /// get other arguments). The name cannot clash: YQL names never contain a dot.
    fn local_let(&mut self, id: &Ident, value: &'p Expr, order: usize, fn_name: &str, row: Option<&Row>) -> Option<String> {
        let saved_limit = std::mem::replace(&mut self.local_alias_limit, order);
        // The row the fn is called under: its tables' aliases are taken, so a table of the same
        // name inside the `let` gets its own alias and cannot capture a value of that row that
        // reached the body through a parameter (which is then reported as E0356 below).
        if let Some(r) = row {
            self.outer.push(r.clone());
        }
        // the query is the same for every row, so it cannot see the rows it is used under
        let saved_outer = std::mem::replace(&mut self.outer_visible, self.outer.len());
        let saved_used = std::mem::take(&mut self.used_ctes);
        let body = self.cte_body(value);
        let deps = std::mem::replace(&mut self.used_ctes, saved_used);
        self.local_alias_limit = saved_limit;
        self.outer_visible = saved_outer;
        if row.is_some() {
            self.outer.pop();
        }
        let (db, sel) = body?;
        // a query argument built under the caller's rows may still refer to them
        let probe = texpr(TKind::Exists { select: Box::new(sel.clone()), correlated: false }, Ty::bool(), value.span.clone());
        if let Some(r) = query::subquery_outer_refs(&probe).first() {
            self.emit(
                Diagnostic::error("E0356", format!("`let {}` cannot depend on the row it is used under", id.name))
                    .primary(value.span.clone(), "a `let` is computed once for the whole statement")
                    .secondary(r.span.clone(), "this refers to an enclosing row")
                    .help("use `alias` to substitute the query where it is used instead"),
            );
            return None;
        }
        if let Some(t) = self.dbs.get(&db).and_then(|d| d.tables.as_ref()).and_then(|ts| ts.keys().find(|t| t.eq_ignore_ascii_case(&id.name)).cloned()) {
            self.emit(
                Diagnostic::error("E0341", format!("`let {}` has the same name as the table `{db}.{t}`", id.name))
                    .primary(id.span.clone(), "`.{}.Col` would be ambiguous")
                    .help("choose a different name"),
            );
            return None;
        }
        let table = cte_table(&id.name, None, &sel);
        Some(self.register_local_cte(&format!("{fn_name}.{}", id.name), table, db, sel, deps, &id.span))
    }

    /// Registers the CTE of a `let` inside a fn or of a record argument, under the SQL name
    /// `base` (`base_2`, … for later expansions). It is ordered after every top-level `let`
    /// (they cannot depend on it) and after the local CTEs its query uses, which were
    /// registered while that query was checked.
    fn register_local_cte(&mut self, base: &str, table: Rc<Table>, db: String, sel: Select, deps: Vec<String>, span: &Span) -> String {
        let n = self.local_lets.entry(base.to_string()).or_insert(0);
        *n += 1;
        // `#` cannot appear in a YQL name, so no other key can be the same
        let key = if *n == 1 { base.to_string() } else { format!("{base}#{n}") };
        let index = usize::MAX / 2 + self.local_lets.values().sum::<usize>();
        let table = Rc::new(Table { sql_name: Some(key.clone()), ..(*table).clone() });
        let entry = CteEntry { db, table, select: sel, index, span: span.clone(), used: Cell::new(true), deps, recursive: false, values: None };
        self.ctes.insert(key.clone(), entry);
        self.used_ctes.push(key.clone());
        key
    }

    /// SQLite refuses `pragma_table_info` inside views and triggers on connections with
    /// `PRAGMA trusted_schema = OFF` (a common hardening setting), so a schema object may not read it.
    fn no_table_function<'a>(&mut self, mut tables: impl Iterator<Item = &'a String>, span: &Span, what: &str) -> bool {
        if tables.any(|t| t == "pragma_table_info") {
            self.emit(
                Diagnostic::error("E0349", format!("{what} cannot read `table_info(...)`"))
                    .primary(span.clone(), "reads `table_info(...)`")
                    .note("SQLite refuses `pragma_table_info` inside views and triggers on connections with `PRAGMA trusted_schema = OFF`, so the schema object would fail there when it is used")
                    .help("read it in a statement of its own"),
            );
            return false;
        }
        true
    }

    /// `Db.table_info(name)`: the columns of a table or view, one row each (SQLite's
    /// `pragma_table_info`). The name is any `String`, also a column of an enclosing query.
    fn table_info(&mut self, db: String, args: &'p [Arg], span: Span, row: Option<&Row>) -> Option<Val> {
        let [a] = args else {
            self.emit(Diagnostic::error("E0308", "`.table_info(...)` takes the name of a table").primary(span, "expected one argument").help("e.g. `Db.table_info(\"Track\")`"));
            return None;
        };
        if !self.no_as(&Ident { name: "table_info".into(), span: span.clone() }, args) {
            return None;
        }
        let t = self.scalar(&a.expr, row)?;
        if t.ty.is_error() {
            return None;
        }
        if !t.ty.base.is_str() {
            self.emit(Diagnostic::error("E0301", format!("`.table_info(...)` takes the name of a table, found `{}`", t.ty)).primary(t.span.clone(), "not a string"));
            return None;
        }
        if !self.not_null(&t, "as a table name") {
            return None;
        }
        let col = |n: &str, base: Base, nullable: bool| crate::schema::Column { name: n.to_string(), ty: Ty { base, nullable }, collation: "BINARY".to_string(), format_checked: true, length_checked: true, type_checked: true, ..Default::default() };
        let table = Table {
            name: "table_info".to_string(),
            sql_name: Some("pragma_table_info".to_string()),
            columns: vec![
                col("cid", Base::I64, false),
                col("name", Base::Str(None), false),
                col("type", Base::Str(None), false),
                col("notnull", Base::Bool, false),
                col("dflt_value", Base::Str(None), true),
                col("pk", Base::I64, false),
            ],
            is_view: true,
            fn_args: Some(vec![t]),
            ..Default::default()
        };
        Some(Val::Table { db, table: Rc::new(table), span })
    }

    /// `Db.values([{ a: 1, b: "x" }, …])`: a constant table. It becomes a CTE
    /// (`WITH "values"("a", "b") AS (VALUES (1, 'x'), …)`), queried like a `let`.
    fn values_table(&mut self, db: String, args: &'p [Arg], span: Span) -> Option<Val> {
        let usage = "e.g. `Db.values([{ year: 2025, label: \"now\" }, { year: 2026, label: \"next\" }])`";
        let list = match args {
            [a] if a.alias.is_none() => match &a.expr.kind {
                ExprKind::List(items) => items,
                _ => {
                    self.emit(Diagnostic::error("E0312", "`.values(...)` takes a list of records").primary(a.expr.span.clone(), "expected `[{ … }, …]`").help(usage));
                    return None;
                }
            },
            _ => {
                self.emit(Diagnostic::error("E0308", "`.values(...)` takes one list of records").primary(span, "expected one argument").help(usage));
                return None;
            }
        };
        if list.is_empty() {
            self.emit(Diagnostic::error("E0318", "`.values([])` has no rows").primary(args[0].expr.span.clone(), "empty list").note("a table of constants needs at least one row, so its columns and their types are known"));
            return None;
        }
        // the columns, in the first record's order
        let mut names: Vec<(String, Span)> = Vec::new();
        let mut cells: Vec<Vec<(Option<TExpr>, Span)>> = Vec::new();
        let mut ok = true;
        for (r, item) in list.iter().enumerate() {
            let ExprKind::Record(fields) = &item.kind else {
                self.emit(Diagnostic::error("E0312", "each row of `.values(...)` is a record").primary(item.span.clone(), "expected `{ column: value, … }`").help(usage));
                return None;
            };
            if r == 0 {
                for (f, _) in fields {
                    if names.iter().any(|(n, _)| n.eq_ignore_ascii_case(&f.name)) {
                        self.emit(Diagnostic::error("E0315", format!("the column name `{}` is used twice", f.name)).primary(f.span.clone(), "duplicate"));
                        return None;
                    }
                    names.push((f.name.clone(), f.span.clone()));
                    cells.push(Vec::new());
                }
            }
            let same = fields.len() == names.len() && fields.iter().all(|(f, _)| names.iter().any(|(n, _)| *n == f.name));
            if !same {
                let first: Vec<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
                self.emit(
                    Diagnostic::error("E0334", "the rows of `.values(...)` have different columns")
                        .primary(item.span.clone(), "this row")
                        .secondary(list[0].span.clone(), "the first row")
                        .note(format!("every row must set exactly: {}", first.join(", "))),
                );
                return None;
            }
            for (f, v) in fields {
                let k = names.iter().position(|(n, _)| *n == f.name).expect("checked above");
                if matches!(v.kind, ExprKind::Null) {
                    cells[k].push((None, v.span.clone()));
                    continue;
                }
                match self.scalar(v, None) {
                    Some(t) if t.has_column() => {
                        self.emit(Diagnostic::error("E0356", "a value of `.values(...)` cannot depend on a row").primary(v.span.clone(), "reads a column").note("the table is computed once for the whole statement"));
                        ok = false;
                    }
                    Some(t) if !t.ty.is_error() => cells[k].push((Some(t), v.span.clone())),
                    _ => ok = false,
                }
            }
        }
        if !ok {
            return None;
        }
        let mut columns = Vec::new();
        let mut by_col: Vec<Vec<TExpr>> = Vec::new();
        for ((n, _), col) in names.iter().zip(cells) {
            let ty = self.unify(&col, &format!("column `{n}` of `.values(...)`"))?;
            columns.push(crate::schema::Column { name: n.clone(), ty: ty.clone(), collation: "BINARY".to_string(), format_checked: true, length_checked: true, type_checked: true, ..Default::default() });
            by_col.push(Self::fill_nulls(col, &ty));
        }
        let rows: Vec<Vec<TExpr>> = (0..list.len()).map(|r| by_col.iter().map(|c| c[r].clone()).collect()).collect();
        let table = Rc::new(Table { name: "values".to_string(), columns, is_view: true, is_cte: true, constant: true, ..Default::default() });
        let cols = names.iter().zip(&rows[0]).map(|((n, _), e)| OutCol { name: n.clone(), expr: e.clone() }).collect();
        let sel = Select {
            compound: Vec::new(),
            from: From { table: String::new(), alias: String::new(), keys: Vec::new(), collations: Vec::new(), args: None },
            joins: Vec::new(),
            distinct: false,
            cols,
            wheres: Vec::new(),
            group_by: Vec::new(),
            having: Vec::new(),
            order: Vec::new(),
            limit: None,
            offset: None,
            one: false,
        };
        // `#` cannot appear in a YQL name, so the key never clashes with a `let`
        let key = self.register_local_cte("#values", table, db.clone(), sel, Vec::new(), &span);
        self.ctes.get_mut(&key).expect("just registered").values = Some(rows);
        let table = self.ctes[&key].table.clone();
        Some(Val::Table { db, table, span })
    }

    /// The argument of a `Query<X>` parameter of record type `X`: a finished query with exactly
    /// X's columns. It becomes a CTE, and the parameter a query over it with X's column types.
    fn record_arg(&mut self, q: QState, arg: &'p Expr, p: &Param, fn_name: &str, rec: &Rc<Table>) -> Option<Val> {
        let db = q.db.clone();
        let (sel, deps) = self.materialize(q, &arg.span, &format!("the argument of `{}: Query<{}>`", p.name.name, rec.name))?;
        let cols: Vec<(String, Ty)> = sel.cols.iter().map(|c| (c.name.clone(), c.expr.ty.clone())).collect();
        if !same_columns(&cols, rec) {
            let missing: Vec<&str> = rec.columns.iter().filter(|c| !cols.iter().any(|(n, _)| *n == c.name)).map(|c| c.name.as_str()).collect();
            let extra: Vec<&str> = cols.iter().filter(|(n, _)| rec.column(n).is_none()).map(|(n, _)| n.as_str()).collect();
            let wrong: Vec<String> = cols.iter().filter_map(|(n, t)| rec.column(n).filter(|c| !fits(t, &c.ty)).map(|c| format!("`{n}` is `{t}`, not `{}`", c.ty))).collect();
            let mut d = Diagnostic::error("E0301", format!("argument `{}` of `{fn_name}` must have the columns of `{}`", p.name.name, rec.name)).primary(arg.span.clone(), "different columns").secondary(p.ty.span.clone(), "parameter declared here");
            if !missing.is_empty() {
                d = d.note(format!("missing: {}", missing.join(", ")));
            }
            if !extra.is_empty() {
                d = d.note(format!("not in `{}`: {}", rec.name, extra.join(", ")));
            }
            for w in wrong {
                d = d.note(w);
            }
            self.emit(d);
            return None;
        }
        // the record's types, with the collations of the argument's columns
        let shaped = cte_table(&rec.name, None, &sel);
        let mut table = (**rec).clone();
        for c in &mut table.columns {
            c.collation = shaped.column(&c.name).map_or_else(|| "BINARY".to_string(), |s| s.collation.clone());
        }
        let key = self.register_local_cte(&format!("{fn_name}({})", p.name.name), Rc::new(table), db.clone(), sel, deps, &p.name.span);
        let table = self.ctes[&key].table.clone();
        Some(Val::Table { db, table, span: arg.span.clone() })
    }

    /// A finished query that becomes a CTE: it is computed once for the whole statement, so it
    /// cannot refer to the rows of enclosing queries. Returns it with the CTEs it uses.
    fn materialize(&mut self, q: QState, span: &Span, what: &str) -> Option<(Select, Vec<String>)> {
        let saved_used = std::mem::take(&mut self.used_ctes);
        self.lint_ignored_order(&q, what);
        let sel = self.finish_select(q, span, span.end, false);
        let deps = std::mem::replace(&mut self.used_ctes, saved_used);
        let sel = sel?;
        if let Some(rec) = self.rec_step.clone()
            && sel.tables().contains(&rec)
        {
            self.emit(
                Diagnostic::error("E0342", format!("the recursive step must read `{rec}` directly, not in {what}"))
                    .primary(span.clone(), format!("reads `{rec}`"))
                    .help(format!("join `{rec}` itself in the step, and filter after the join")),
            );
            return None;
        }
        let probe = texpr(TKind::Exists { select: Box::new(sel.clone()), correlated: false }, Ty::bool(), span.clone());
        if let Some(r) = query::subquery_outer_refs(&probe).first() {
            self.emit(
                Diagnostic::error("E0356", format!("{what} cannot depend on the row it is used under"))
                    .primary(span.clone(), "it is computed once for the whole statement")
                    .secondary(r.span.clone(), "this refers to an enclosing row"),
            );
            return None;
        }
        Some((sel, deps))
    }

    /// `.join(query, …)`: the query becomes a CTE named after its first table (`Album` for
    /// `M.Album.where(…).select(…)`), joined like a table with the query's output columns.
    fn join_query(&mut self, q: QState, span: &Span) -> Option<(String, Rc<Table>)> {
        let db = q.db.clone();
        let name = q.sources[0].name.clone();
        let (sel, deps) = self.materialize(q, span, "a joined query")?;
        let table = cte_table(&name, None, &sel);
        let key = self.register_local_cte(&format!("{name}:join"), table, db.clone(), sel, deps, span);
        Some((db, self.ctes[&key].table.clone()))
    }

    /// `type X = { field: T, … };`
    fn type_item(&mut self, index: usize, name: &Ident, fields: &'p [(Ident, TypeExpr)]) {
        if self.duplicate_name(name) {
            return;
        }
        let tables: Vec<String> = self.db_order.iter().filter(|d| self.dbs[*d].index < index).filter_map(|d| self.dbs[d].tables.as_ref()?.keys().find(|t| **t == name.name).map(|t| format!("{d}.{t}"))).collect();
        if let Some(t) = tables.first() {
            self.emit(
                Diagnostic::error("E0346", format!("type `{}` has the same name as the table `{t}`", name.name))
                    .primary(name.span.clone(), "already the row type of that table")
                    .help("choose a different name"),
            );
            self.poisoned.insert(name.name.clone());
            return;
        }
        if fields.is_empty() {
            self.emit(Diagnostic::error("E0208", "a record type needs at least one field").primary(name.span.clone(), "no fields"));
            self.poisoned.insert(name.name.clone());
            return;
        }
        let mut cols: Vec<OutCol> = Vec::new();
        let mut ok = true;
        for (f, t) in fields {
            if let Some(prev) = cols.iter().find(|c| c.name == f.name) {
                let prev = prev.expr.span.clone();
                self.emit(Diagnostic::error("E0205", format!("field `{}` is defined more than once", f.name)).primary(f.span.clone(), "redefined here").secondary(prev, "first defined here"));
                ok = false;
                continue;
            }
            match self.resolve_type(t) {
                Some(PType::Value(ty)) => cols.push(OutCol { expr: texpr(TKind::Null, ty, f.span.clone()), name: f.name.clone() }),
                Some(_) => {
                    self.emit(Diagnostic::error("E0208", "a record field holds a value, not a query").primary(t.span.clone(), "a query type"));
                    ok = false;
                }
                None => ok = false,
            }
        }
        if !ok {
            self.poisoned.insert(name.name.clone());
            return;
        }
        let shape = Select {
            compound: Vec::new(),
            from: From { table: String::new(), alias: String::new(), keys: Vec::new(), collations: Vec::new(), args: None },
            joins: Vec::new(),
            distinct: false,
            cols,
            wheres: Vec::new(),
            group_by: Vec::new(),
            having: Vec::new(),
            order: Vec::new(),
            limit: None,
            offset: None,
            one: false,
        };
        let table = cte_table(&name.name, None, &shape);
        self.types.insert(name.name.clone(), TypeEntry { table, index, span: name.span.clone(), used: Cell::new(false), members: None });
    }

    /// `type X = enum("a", "b");`
    fn enum_item(&mut self, index: usize, name: &Ident, members: &[(String, Span)]) {
        if self.duplicate_name(name) {
            return;
        }
        let mut ok = !members.is_empty();
        if members.is_empty() {
            self.emit(Diagnostic::error("E0208", "an enum needs at least one value").primary(name.span.clone(), "no values"));
        }
        for (i, (m, sp)) in members.iter().enumerate() {
            if let Some((_, prev)) = members[..i].iter().find(|(p, _)| p == m) {
                self.emit(Diagnostic::error("E0205", format!("{m:?} is listed twice")).primary(sp.clone(), "again").secondary(prev.clone(), "first here"));
                ok = false;
            }
            if m.contains('\0') {
                self.emit(Diagnostic::error("E0313", "enum values cannot contain NUL characters").primary(sp.clone(), "contains `\\0`"));
                ok = false;
            }
        }
        if !ok {
            self.poisoned.insert(name.name.clone());
            return;
        }
        let Base::Enum(set) = Base::enum_of(members.iter().map(|(m, _)| m.clone()).collect()) else { unreachable!("enum_of makes an enum") };
        let table = Rc::new(Table { name: name.name.clone(), ..Default::default() });
        self.types.insert(name.name.clone(), TypeEntry { table, index, span: name.span.clone(), used: Cell::new(false), members: Some(set) });
    }

    /// The values of the enum type `name`, if it is one visible here.
    fn enum_type(&self, name: &str) -> Option<Vec<String>> {
        let t = self.types.get(name).filter(|t| t.index < self.visible)?;
        t.used.set(true);
        t.members.clone()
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
            self.in_tx = true;
            let fired = self.fire(expr, bang);
            self.in_tx = false;
            let Some((sdb, kind, one)) = fired else {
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
            let ctes = self.take_ctes();
            stmts.push(Stmt { db: sdb, kind, item: index, span: expr.span.clone(), export: None, tx: Some(index), one, ctes });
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
        for (order, LocalDef { name, value, is_let, rec }) in def.locals.iter().enumerate() {
            if let Some(prev) = frame.get(&name.name) {
                let prev = prev.span.clone();
                self.emit(Diagnostic::error("E0205", format!("`{}` is defined more than once", name.name)).primary(name.span.clone(), "redefined here").secondary(prev, "first defined here"));
                continue;
            }
            self.check_shadow(name);
            let kind = if *is_let { LocalKind::Let { value, order, fn_name: &def.name.name, rec: *rec, cte: Default::default() } } else { LocalKind::Alias(value, order) };
            frame.insert(name.name.clone(), Local { kind, span: name.span.clone(), used: Cell::new(false) });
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
            let (lint, what) = match l.kind {
                LocalKind::Alias(..) => (Lint::UnusedAlias, "alias"),
                LocalKind::Let { .. } => (Lint::UnusedLet, "`let`"),
                _ => (Lint::UnusedParam, "parameter"),
            };
            self.emit(Diagnostic::lint(lint, format!("{what} `{name}` of `{}` is never used", def.name.name)).primary(l.span.clone(), "defined here"));
        }
    }

    /// `-> Track?` on an exported fn: the result must be exactly the table's columns, and `?`
    /// must match `.first()`. `exact` is a result of exactly one row (an insert of one record).
    fn check_export_ret(&mut self, r: &TypeExpr, cols: &[OutCol], one: bool, exact: bool, def: &FnDef) {
        let one = one && !exact;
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
                    let rows = if select.one {
                        "at most one row"
                    }
                    else if exact {
                        "one row"
                    }
                    else {
                        "many rows"
                    };
                    let want = col.filter(|_| select.cols.len() == 1).map(|c| format!("; write `-> {}{}`", c.base, if select.one || c.nullable { "?" } else { "" })).unwrap_or_default();
                    wrong(self, format!("the query returns {rows} of ({got}){want}"));
                }
            }
            Some(PType::Query { table, .. } | PType::Record(table)) => {
                if r.nullable != select.one {
                    let msg = if select.one {
                        "the query returns at most one row, so the type must end in `?`"
                    }
                    else if exact {
                        "the query returns exactly one row; `?` means at most one row"
                    }
                    else {
                        "a query without `.first()` returns many rows; `?` means at most one row"
                    };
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
        let Some(args) = self.bind_args(call, name, def, args) else { return Val::Error };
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
        for ((p, a), t) in def.params.iter().zip(args.iter().copied()).zip(types) {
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
                    Some(v) if constraints::accepts(&v, &ty) => Some(LocalKind::Value(TExpr { ty: ty.clone(), ..v })),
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
                PType::Record(rec) => match self.expr(&a.expr, row) {
                    Val::Error => None,
                    Val::Table { db, table, span } => {
                        let q = self.new_query(db, table, span);
                        self.record_arg(q, &a.expr, p, &name.name, &rec).map(LocalKind::Query)
                    }
                    Val::Query(q) => self.record_arg(*q, &a.expr, p, &name.name, &rec).map(LocalKind::Query),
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
        let saved_outer = std::mem::replace(&mut self.outer_visible, self.outer.len());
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
        self.outer_visible = saved_outer;
        let v = Self::at_use_site(v, &name.name, &call.span);
        // the declared return type
        if let (Some(Some(t)), Some(r)) = (ret, &def.ret) {
            let ok = match (&t, &v) {
                (PType::Value(ty), Val::Scalar(s)) => constraints::accepts(s, ty),
                (PType::Query { db, table }, Val::Query(q)) => &q.db == db && q.sources.len() == 1 && q.sources[0].table.name == table.name,
                (PType::Query { db, table: t1 }, Val::Table { db: d2, table: t2, .. }) => db == d2 && t1.name == t2.name,
                (PType::Record(r), Val::Query(q)) => q.output_columns().is_some_and(|cols| same_columns(&cols, r)),
                (PType::Record(r), Val::Table { table, .. }) => same_columns(&table.columns.iter().map(|c| (c.name.clone(), c.ty.clone())).collect::<Vec<_>>(), r),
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
        match self.expr_unnarrowed(e, row) {
            Val::Scalar(t) => Val::Scalar(self.narrow(t, row)),
            v => v,
        }
    }

    /// A value read where a test proved it is not NULL: its type is `T` (§7.3 of the book). Facts
    /// come from this row and from the rows of enclosing queries (a nested query runs for such a
    /// row only where its test holds).
    fn narrow(&self, mut t: TExpr, row: Option<&Row>) -> TExpr {
        if t.ty.nullable && row.into_iter().chain(self.outer.iter()).any(|r| r.nonnull.iter().any(|n| n.same(t.unguarded()))) {
            t.ty.nullable = false;
        }
        t
    }

    fn expr_unnarrowed(&mut self, e: &'p Expr, row: Option<&Row>) -> Val {
        match &e.kind {
            ExprKind::Error => Val::Error,
            ExprKind::CreateTable(ct) => {
                let _ = self.expr(&ct.db, None);
                self.emit(
                    Diagnostic::error("E0349", "`create table` must be fired as a statement of its own")
                        .primary(ct.head_span.clone(), "used as a value")
                        .help("write `Db.create table Name { … }!;`"),
                );
                Val::Error
            }
            ExprKind::CreateTrigger(_) => {
                self.emit(Diagnostic::error("E0349", "a trigger is created by `let trigger`").primary(e.span.clone(), "used as a value").help("write `let trigger name = Db.Table.after_insert().run(new => { … })!;`"));
                Val::Error
            }
            ExprKind::AddColumn { recv, col, call_span } => match self.expr(recv, row) {
                Val::Error => Val::Error,
                v @ (Val::Table { .. } | Val::Query(_)) => {
                    let mut q = match v {
                        Val::Table { db, table, span } => self.new_query(db, table, span),
                        Val::Query(q) => *q,
                        _ => unreachable!("matched above"),
                    };
                    let after = match &q.dml {
                        Some((d, _)) => Some(format!("`.{}()`", d.verb())),
                        None if q.has_compound() => Some("a set operation".to_string()),
                        None => None,
                    };
                    if let Some(after) = after {
                        self.emit(
                            Diagnostic::error("E0332", format!("`.add_column(...)` cannot follow {after}"))
                                .primary(call_span.clone(), "not allowed here")
                                .note("a schema change applies to a table, e.g. `Music.Track.add_column(rating: i64? = null)`"),
                        );
                        return Val::Error;
                    }
                    if self.m_add_column(&mut q, col, call_span) { Val::Query(Box::new(q)) } else { Val::Error }
                }
                _ => {
                    self.emit(Diagnostic::error("E0206", "only tables have `.add_column(...)`").primary(call_span.clone(), "not a table"));
                    Val::Error
                }
            },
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
            ExprKind::Method { recv, name, args, .. } if name.name == "over" => match self.window(recv, args, e.span.clone(), row) {
                Some(t) => Val::Scalar(t),
                None => Val::Error,
            },
            ExprKind::Method { recv, name, args, call_span } => {
                let rv = self.expr(recv, row);
                // a method of values on a finished query: the query is used as a value
                // (`q.is_some()`, `q.lower()`), under the rules of scalar subqueries
                let rv = match rv {
                    Val::Query(q) if SCALAR_METHODS.contains(&name.name.as_str()) && !QUERY_METHODS.contains(&name.name.as_str()) => match self.scalar_subquery(*q, recv.span.clone(), row) {
                        Some(t) => Val::Scalar(t),
                        None => Val::Error,
                    },
                    v => v,
                };
                // a query inside a row context is a subquery: it may refer to the enclosing rows
                let pushed = matches!(rv, Val::Table { .. } | Val::Query(_)) && row.is_some();
                if pushed {
                    self.outer.push(row.expect("checked").clone());
                }
                let v = match rv {
                    Val::Error => Val::Error,
                    Val::Table { db, table, span } => {
                        let q = self.new_query(db, table, span);
                        self.query_method(q, name, args, call_span)
                    }
                    Val::Query(q) => self.query_method(*q, name, args, call_span),
                    Val::Scalar(t) => self.scalar_method(t, name, args, e, row),
                    Val::RowRef(_) => {
                        self.emit(Diagnostic::error("E0206", format!("a row has no method `{}`", name.name)).primary(name.span.clone(), "unknown method").help("pick a column first, e.g. `t.Name`"));
                        Val::Error
                    }
                    Val::Db(db) if name.name == "table_info" && self.dialect(&db) == Some(Dialect::Sqlite) => match self.table_info(db, args, call_span.clone(), row) {
                        Some(v) => v,
                        None => Val::Error,
                    },
                    Val::Db(db) if name.name == "values" => match self.values_table(db, args, call_span.clone()) {
                        Some(v) => v,
                        None => Val::Error,
                    },
                    Val::Db(db) => {
                        self.emit(
                            Diagnostic::error("E0206", format!("`{db}` is a database, it has no method `{}`", name.name))
                                .primary(name.span.clone(), "unknown method")
                                .help(format!("access a table with `{db}.TableName`")),
                        );
                        Val::Error
                    }
                    Val::OuterRef(..) => {
                        self.emit(Diagnostic::error("E0206", format!("a row has no method `{}`", name.name)).primary(name.span.clone(), "unknown method").help("pick a column first, e.g. `t.Name`"));
                        Val::Error
                    }
                };
                if pushed {
                    self.outer.pop();
                }
                v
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
        for level in (self.outer_visible..self.outer.len()).rev() {
            if let Some((_, i)) = self.outer[level].lambda.iter().rev().find(|(n, _)| *n == id.name) {
                self.outer_hits += 1;
                return Val::OuterRef(level, *i);
            }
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
                LocalKind::Query(v) => {
                    let mut v = v.clone();
                    // the query was built at the call site; under enclosing rows its SQL names must not clash
                    if let Val::Query(q) = &mut v {
                        // taken by an enclosing query, or by the row this expression is evaluated in
                        let taken = |me: &Self, a: &str| me.alias_taken(a) || row.is_some_and(|r| r.sources.iter().any(|s| s.alias.eq_ignore_ascii_case(a)));
                        let clashing: Vec<String> = q.sources.iter().map(|s| s.alias.clone()).filter(|a| !a.is_empty() && taken(self, a)).collect();
                        for old in clashing {
                            let mut n = 2;
                            let mut new = format!("{old}_{n}");
                            while taken(self, &new) || q.sources.iter().any(|s| s.alias.eq_ignore_ascii_case(&new)) {
                                n += 1;
                                new = format!("{old}_{n}");
                            }
                            q.rename_alias(&old, &new);
                        }
                    }
                    return Self::at_use_site(v, &id.name, &id.span);
                }
                LocalKind::Let { value, order, fn_name, rec, cte } => {
                    let known = cte.borrow().clone();
                    let key = match known {
                        Some(k) => k,
                        None => {
                            let (value, order, fn_name, rec) = (*value, *order, *fn_name, *rec);
                            if order >= self.local_alias_limit {
                                self.emit(Diagnostic::error("E0203", format!("`{}` is used before it is defined", id.name)).primary(id.span.clone(), "used here").help("a `let` must be defined above its first use"));
                                return Val::Error;
                            }
                            let k = if rec { self.local_let_rec(id, value, order, fn_name, row) } else { self.local_let(id, value, order, fn_name, row) };
                            if let Some(LocalKind::Let { cte, .. }) = self.locals.get(&id.name).map(|l| &l.kind) {
                                *cte.borrow_mut() = Some(k.clone());
                            }
                            k
                        }
                    };
                    let Some(key) = key else {
                        self.poisoned_use = true;
                        return Val::Error;
                    };
                    if self.rec_step.as_deref() == Some(key.as_str()) && (row.is_some() || self.outer.len() > self.rec_outer) {
                        self.emit(
                            Diagnostic::error("E0342", format!("the recursive step must read `{}` directly, not in a subquery", id.name))
                                .primary(id.span.clone(), "used inside a subquery")
                                .help(format!("join `{}` in the step, e.g. `T.all_rows().join({}, (t, r) => …)`", id.name, id.name)),
                        );
                        return Val::Error;
                    }
                    let c = &self.ctes[&key];
                    let (db, table) = (c.db.clone(), c.table.clone());
                    self.used_ctes.push(key);
                    return Val::Table { db, table, span: id.span.clone() };
                }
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
                    let saved_outer = std::mem::replace(&mut self.outer_visible, self.outer.len());
                    let inner_row = row.map(|r| Row { lambda: Vec::new(), ..r.clone() });
                    self.expanding.push((format!("alias `{}`", id.name), id.span.clone(), self.visible));
                    let v = self.expr(value, inner_row.as_ref());
                    self.expanding.pop();
                    self.local_alias_limit = saved;
                    self.outer_visible = saved_outer;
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
        let same = self.same_dbs.get(&id.name).map(|s| (s.db.clone(), s.index, s.span.clone()));
        if let Some((db, index, span)) = same {
            if index >= self.visible {
                self.emit(Diagnostic::error("E0203", format!("`{}` is used before it is declared", id.name)).primary(id.span.clone(), "used here").secondary(span, "declared later here"));
                return Val::Error;
            }
            if let Some(e) = self.dbs.get(&db) {
                e.used.set(true);
            }
            return Val::Db(db);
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
            let saved_outer = std::mem::replace(&mut self.outer_visible, self.outer.len());
            self.visible = index;
            self.expanding.push((format!("alias `{}`", id.name), id.span.clone(), index));
            let inner_row = row.map(|r| Row { lambda: Vec::new(), ..r.clone() });
            let v = self.expr(value, inner_row.as_ref());
            self.expanding.pop();
            self.visible = saved_visible;
            self.locals = saved_locals;
            self.outer_visible = saved_outer;
            if let Val::Scalar(t) = &v
                && !self.spend(t.size(), &id.span)
            {
                return Val::Error;
            }
            return Self::at_use_site(v, &id.name, &id.span);
        }
        if let Some((db, index, span)) = self.views.get(&id.name).cloned() {
            if index >= self.visible {
                self.emit(Diagnostic::error("E0203", format!("`{}` is used before it is defined", id.name)).primary(id.span.clone(), "used here").secondary(span, "defined later here"));
                return Val::Error;
            }
            let Some(table) = self.dbs.get(&db).and_then(|d| d.tables.as_ref()?.get(&id.name).cloned()) else {
                // dropped by a later change
                self.emit(Diagnostic::error("E0201", format!("the view `{}` no longer exists here", id.name)).primary(id.span.clone(), "dropped earlier in the script").secondary(span, "created here"));
                return Val::Error;
            };
            if !self.temp_view_ok(&table, &id.span) {
                return Val::Error;
            }
            return Val::Table { db, table, span: id.span.clone() };
        }
        if let Some(c) = self.ctes.get(&id.name) {
            c.used.set(true);
            if c.index >= self.visible {
                let span = c.span.clone();
                self.emit(
                    Diagnostic::error("E0203", format!("`{}` is used before it is defined", id.name))
                        .primary(id.span.clone(), "used here")
                        .secondary(span, "defined later here"),
                );
                return Val::Error;
            }
            let (db, table) = (c.db.clone(), c.table.clone());
            if let Some((at, what)) = self.stale.get(&(db.clone(), id.name.clone())).cloned() {
                self.emit(
                    Diagnostic::error("E0350", format!("`let {}` was checked before a schema change it depends on", id.name))
                        .primary(id.span.clone(), "used after the change")
                        .secondary(at, what)
                        .help(format!("define `let {}` after the schema change", id.name)),
                );
                return Val::Error;
            }
            if self.rec_step.as_deref() == Some(id.name.as_str()) && (row.is_some() || self.outer.len() > self.rec_outer) {
                self.emit(
                    Diagnostic::error("E0342", format!("the recursive step must read `{}` directly, not in a subquery", id.name))
                        .primary(id.span.clone(), "used inside a subquery")
                        .help(format!("join `{}` in the step, e.g. `T.all_rows().join({}, (t, r) => …)`", id.name, id.name)),
                );
                return Val::Error;
            }
            self.used_ctes.push(id.name.clone());
            return Val::Table { db, table, span: id.span.clone() };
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
        if self.trigger_row_error(id) {
            return Val::Error;
        }
        // in the names the file writes (`x`, not `lib.x`, in a file imported as `lib`)
        let candidates: Vec<&str> = self
            .dbs
            .iter()
            .filter(|(_, d)| d.index < self.visible)
            .map(|(n, _)| n.as_str())
            .chain(self.same_dbs.iter().filter(|(_, d)| d.index < self.visible).map(|(n, _)| n.as_str()))
            .chain(self.aliases.iter().filter(|(_, a)| a.index < self.visible).map(|(n, _)| n.as_str()))
            .chain(self.ctes.iter().filter(|(n, c)| c.index < self.visible && !n.contains('#')).map(|(n, _)| n.as_str()))
            .filter_map(|n| self.written_name(n))
            .chain(self.locals.keys().map(|k| k.as_str()))
            .chain(row.into_iter().flat_map(|r| r.lambda.iter().map(|(n, _)| n.as_str())))
            .collect();
        // a later definition of this name is not "unused": something tried to use it
        self.unresolved.insert(id.name.clone());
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
    /// A column read in a query. When nothing in the database enforces the column's type (format,
    /// length), the value is checked at run time, unless the file allows `unenforced_types`.
    fn column_value(&mut self, src: &Source, c: &crate::schema::Column, ty: Ty, sp: Span) -> TExpr {
        let col = texpr(TKind::Column { table: src.alias.clone(), name: c.name.clone() }, ty.clone(), sp.clone());
        if c.type_checked || src.table.is_cte || !self.is_sqlite_db(&src.table) || self.trusts_types() {
            return col;
        }
        let Some(check) = Check::for_type(&c.ty.base) else { return col };
        let what = if src.table.is_view { "view" } else { "table" };
        self.emit(
            Diagnostic::lint(Lint::UnenforcedTypes, format!("`{}.{}` is checked at run time", src.table.name, c.name))
                .primary(sp.clone(), format!("nothing in the database enforces that it is `{}`", c.ty.base))
                .note(format!("the {what} `{}` has no CHECK constraint for this column (and is not STRICT)", src.table.name)),
        );
        // CASE drops the column's collation; comparisons, ordering and grouping need it
        let collate = Some(c.collation.clone());
        texpr(TKind::guard(col, check, format!("{}.{} holds a value that is not {}", src.table.name, c.name, c.ty.base), collate), ty, sp)
    }

    /// A `let temp` view exists only on the connection that runs the script; an exported fn runs
    /// on the application's connection, where it does not exist.
    fn temp_view_ok(&mut self, t: &Table, sp: &Span) -> bool {
        if !t.temp_view || !self.exporting {
            return true;
        }
        self.emit(
            Diagnostic::error("E0349", format!("an exported fn cannot read `let temp {}`", t.name))
                .primary(sp.clone(), "a temporary view")
                .note("a TEMP VIEW exists only on the connection that runs the script, and the application runs exported fns on its own connection")
                .help(format!("make it permanent with `let view {} = …!;`", t.name)),
        );
        false
    }

    /// The file states that its data has the declared types: `#allow(unenforced_types, "…")`.
    fn trusts_types(&self) -> bool {
        let item = self.expanding.last().map(|e| e.2).unwrap_or(self.visible);
        let level = |l: &[(Lint, crate::diag::Level)]| l.iter().rev().find(|(x, _)| *x == Lint::UnenforcedTypes).map(|(_, lv)| *lv);
        match self.item_lints.get(&item).and_then(|l| level(l)).or(self.file_trust) {
            Some(lv) => lv == crate::diag::Level::Allow,
            None => false,
        }
    }

    fn is_sqlite_db(&self, _t: &Table) -> bool {
        // (a PostgreSQL column is always `type_checked`: the server enforces its type)
        true
    }

    /// What a dialect cannot do (yet), found in the checked statements.
    fn dialect_limits(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            let Some(dialect) = self.dialect(&s.db) else { continue };
            let mut kind = s.kind.clone();
            let mut exprs: Vec<&TExpr> = kind.exprs_mut().into_iter().map(|e| &*e).collect();
            for c in &s.ctes {
                exprs.extend(c.select.exprs());
                exprs.extend(c.values.iter().flatten().flatten());
            }
            let any = |f: &dyn Fn(&TExpr) -> bool| exprs.iter().any(|e| e.any(f));
            let d = match dialect {
                Dialect::Postgres if !matches!(s.kind, StmtKind::Select(_)) => {
                    Diagnostic::error("E0110", "writes and schema changes are not supported on `postgres` yet").primary(s.span.clone(), "only queries compile for PostgreSQL in this version")
                }
                Dialect::Postgres if any(&|e| matches!(e.kind, TKind::Raw { .. })) => {
                    Diagnostic::error("E0110", "`raw<T>(...)` is not supported on `postgres` yet").primary(s.span.clone(), "this statement uses raw SQL")
                }
                Dialect::Sqlite if any(&|e| e.ty.base == Base::DateTimeTz) || s.export.as_ref().is_some_and(|e| e.params.iter().any(|p| p.ty.base == Base::DateTimeTz)) => Diagnostic::error("E0603", "`DateTimeTz` needs PostgreSQL")
                    .primary(s.span.clone(), "this statement runs on SQLite")
                    .note("SQLite has no type for a moment in time; a `DateTime` there is a date and a time without a zone"),
                _ => continue,
            };
            let mut d = d;
            d.item = Some(s.item);
            self.emit(d);
        }
    }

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
                Some(self.column_value(src, c, ty, sp.clone()))
            }
            None => {
                let mut d = if t.name.is_empty() {
                    Diagnostic::error("E0202", format!("no output column `{}`", name.name)).primary(name.span.clone(), "not a column of the combined rows")
                }
                else {
                    Diagnostic::error("E0202", format!("unknown column `{}` on `{}`", name.name, t.name)).primary(name.span.clone(), "no such column")
                };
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
            let same = matches!(&out.expr.unguarded().kind, TKind::Column { name, .. } if *name == id.name);
            if shadows && !same {
                self.emit(
                    Diagnostic::error("E0324", format!("`.{}` is both a table column and an output column", id.name))
                        .primary(sp.clone(), "ambiguous")
                        .help("rename the output column with `as`"),
                );
                return None;
            }
            if out.expr.has_window() && row.no_window.is_some() {
                self.emit(
                    Diagnostic::error("E0351", format!("`.{}` is a window function and cannot be used here", id.name))
                        .primary(sp.clone(), "window function output column")
                        .help("name the query with `let` and filter that"),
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
        let selected = |row: &Row| {
            row.selected.iter().find(|o| o.name == id.name).map(|o| {
                let mut t = o.expr.clone();
                t.span = sp.clone();
                t
            })
        };
        if row.sources.len() == 1 {
            let src = row.sources[0].clone();
            if let Some(t) = selected(row) {
                let same = matches!(&t.unguarded().kind, TKind::Column { table, name } if *name == id.name && *table == src.alias);
                if src.table.column(&id.name).is_none() || row.selected_only.contains(&id.name) {
                    return Some(t);
                }
                if !same {
                    // the reader of the result sees the output column; the table's column of that
                    // name is something else. Neither reading is safe to pick silently.
                    self.emit(
                        Diagnostic::error("E0324", format!("`.{}` is both a column of `{}` and an output column", id.name, src.name))
                            .primary(sp.clone(), "ambiguous")
                            .secondary(t_span(row, &id.name), "the output column")
                            .help("to order by the table's column, put `.order_by(...)` before `.select(...)`; to order by the output, give it another name with `as`"),
                    );
                    return None;
                }
            }
            return self.source_column(&src, id, sp);
        }
        // over several tables a bare name is never a table column, so it can only be an output
        if let Some(t) = selected(row) {
            return Some(t);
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
            Val::OuterRef(level, i) => {
                let src = self.outer[level].sources[i].clone();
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
                    Some(t) if t.is_view && self.stale.contains_key(&(db.clone(), t.name.clone())) => {
                        let (at, what) = self.stale[&(db.clone(), t.name.clone())].clone();
                        self.emit(
                            Diagnostic::error("E0350", format!("the view `{}` may have changed earlier in this script", name.name))
                                .primary(name.span.clone(), "its columns are not known any more")
                                .secondary(at, what)
                                .note("SQLite rewrites or invalidates views when the tables they read change")
                                .help("run the schema changes first; then the view's new columns are read from the database"),
                        );
                        Val::Error
                    }
                    Some(t) if t.temp_view && self.exporting => {
                        let t = t.clone();
                        self.temp_view_ok(&t, &e.span);
                        Val::Error
                    }
                    Some(t) => Val::Table { db, table: t.clone(), span: e.span.clone() },
                    None if matches!(name.name.as_str(), "sqlite_schema" | "sqlite_temp_schema") && self.dialect(&db) == Some(Dialect::Sqlite) => {
                        // SQLite's catalog: read-only, one row per table, index, view and trigger
                        let col = |n: &str, base: Base, nullable: bool| crate::schema::Column { name: n.to_string(), ty: Ty { base, nullable }, collation: "BINARY".to_string(), format_checked: true, length_checked: true, type_checked: true, ..Default::default() };
                        let table = Table {
                            name: name.name.clone(),
                            columns: vec![col("type", Base::Str(None), false), col("name", Base::Str(None), false), col("tbl_name", Base::Str(None), false), col("rootpage", Base::I64, true), col("sql", Base::Str(None), true)],
                            is_view: true,
                            ..Default::default()
                        };
                        Val::Table { db, table: Rc::new(table), span: e.span.clone() }
                    }
                    None if self.failed_tables.iter().any(|(d, t)| *d == db && *t == name.name) => {
                        // its `create table` was reported already
                        self.poisoned_use = true;
                        Val::Error
                    }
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

    /// The arguments of a call of fn `def` in parameter order: positional ones first, then
    /// `name: value` ones in any order. Every parameter gets exactly one argument.
    fn bind_args(&mut self, call: &Expr, name: &Ident, def: &FnDef, args: &'p [Arg]) -> Option<Vec<&'p Arg>> {
        let n = def.params.len();
        let mut slots: Vec<Option<&'p Arg>> = vec![None; n];
        let mut ok = true;
        let mut seen_named: Option<Span> = None;
        let mut positional = 0;
        for a in args {
            let Some(an) = &a.name else {
                if let Some(first) = &seen_named {
                    self.emit(
                        Diagnostic::error("E0308", "positional arguments must come before named ones")
                            .primary(a.expr.span.clone(), "positional argument")
                            .secondary(first.clone(), "after this named argument")
                            .help("name this argument too, or move it before the named ones"),
                    );
                    ok = false;
                }
                else if positional < n {
                    slots[positional] = Some(a);
                }
                positional += 1;
                continue;
            };
            seen_named.get_or_insert(an.span.clone());
            let Some(i) = def.params.iter().position(|p| p.name.name == an.name) else {
                let mut d = Diagnostic::error("E0308", format!("`{}` has no parameter `{}`", name.name, an.name)).primary(an.span.clone(), "unknown parameter").secondary(def.name.span.clone(), "defined here");
                match did_you_mean(&an.name, def.params.iter().map(|p| p.name.name.as_str())) {
                    Some(s) => {
                        let s = s.to_string();
                        d = d.suggest(format!("did you mean `{s}`?"), an.span.clone(), s, Applicability::MaybeIncorrect);
                    }
                    None => d = d.note(format!("its parameters: {}", def.params.iter().map(|p| format!("`{}`", p.name.name)).collect::<Vec<_>>().join(", "))),
                }
                self.emit(d);
                ok = false;
                continue;
            };
            if let Some(prev) = slots[i] {
                self.emit(
                    Diagnostic::error("E0308", format!("argument `{}` of `{}` is given twice", an.name, name.name))
                        .primary(an.span.clone(), "given again here")
                        .secondary(prev.name.as_ref().map_or(prev.expr.span.clone(), |p| p.span.clone()), "first given here"),
                );
                ok = false;
                continue;
            }
            slots[i] = Some(a);
        }
        if !ok {
            return None;
        }
        let missing: Vec<&str> = def.params.iter().zip(&slots).filter(|(_, s)| s.is_none()).map(|(p, _)| p.name.name.as_str()).collect();
        if positional > n || !missing.is_empty() {
            let mut d = Diagnostic::error("E0308", format!("`{}` takes {n} argument{} but {} were given", name.name, if n == 1 { "" } else { "s" }, args.len()))
                .primary(call.span.clone(), "wrong number of arguments")
                .secondary(def.name.span.clone(), "defined here");
            if !missing.is_empty() && positional <= n {
                d = d.note(format!("missing: {}", missing.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(", ")));
            }
            self.emit(d);
            return None;
        }
        Some(slots.into_iter().flatten().collect())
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
