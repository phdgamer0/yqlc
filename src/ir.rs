//! Typed intermediate representation produced by the checker, rewritten by the optimizer and
//! turned into SQL by the transpiler.
use crate::ast::{BinOp, UnOp};
use crate::diag::Span;
use crate::types::{Base, Ty};

#[derive(Debug, Clone, PartialEq)]
pub struct TExpr {
    pub kind: TKind,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrMatch {
    Contains,
    StartsWith,
    EndsWith,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Func {
    Lower,
    Upper,
    Trim,
    Length,
    Abs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

impl AggFunc {
    pub fn name(self) -> &'static str {
        match self {
            AggFunc::Count => "count",
            AggFunc::Sum => "sum",
            AggFunc::Avg => "avg",
            AggFunc::Min => "min",
            AggFunc::Max => "max",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TKind {
    Int(i64),
    /// f64 literal text, always containing a `.` (e.g. `18.0`).
    Float(String),
    /// Decimal literal digits without the `d` suffix.
    Decimal(String),
    Str(String),
    Date(String),
    Time(String),
    /// Normalized to `YYYY-MM-DD HH:MM:SS[.fff]`.
    DateTime(String),
    Uuid(String),
    Bytes(Vec<u8>),
    Bool(bool),
    Column { table: String, name: String },
    Unary { op: UnOp, expr: Box<TExpr> },
    Binary { op: BinOp, lhs: Box<TExpr>, rhs: Box<TExpr> },
    IsNull { expr: Box<TExpr>, negated: bool },
    StrMatch { kind: StrMatch, expr: Box<TExpr>, pat: Box<TExpr> },
    /// `.like(pattern)` with a literal pattern (YQL syntax: `%`, `_`, `\` escapes).
    Like { expr: Box<TExpr>, pattern: String },
    Func { func: Func, args: Vec<TExpr> },
    Cast { expr: Box<TExpr>, to: Base },
    InList { expr: Box<TExpr>, items: Vec<TExpr> },
    Between { expr: Box<TExpr>, lo: Box<TExpr>, hi: Box<TExpr> },
    /// `.truncate(n)`: first `n` characters.
    Truncate { expr: Box<TExpr>, len: u64 },
    /// `count()` (arg None), `count(x)`, `sum(x)`, …
    Agg { func: AggFunc, arg: Option<Box<TExpr>> },
    /// The `null` literal, where a nullable value is expected (e.g. a `T?` fn argument).
    Null,
    /// `if` (no scrutinee: searched CASE) or `match` (simple CASE). `otherwise` is None only for an
    /// exhaustive `match` on `bool`.
    Case { scrutinee: Option<Box<TExpr>>, whens: Vec<(TExpr, TExpr)>, otherwise: Option<Box<TExpr>> },
    /// `q.exists()`. `correlated`: the subquery refers to an enclosing row.
    Exists { select: Box<Select>, correlated: bool },
    /// `x.in(q)`. `skip_nulls`: the subquery's column is nullable, so NULLs are filtered out and
    /// membership is a plain true/false.
    InSubquery { expr: Box<TExpr>, select: Box<Select>, skip_nulls: bool, correlated: bool },
    /// A parameter of an exported fn, bound at run time. `index` is 0-based.
    Param { index: usize, name: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutCol {
    pub expr: TExpr,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderKey {
    pub expr: TExpr,
    pub desc: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
    Cross,
}

/// A table in the FROM clause. `alias` differs from `table` when a table is joined twice.
#[derive(Debug, Clone, PartialEq)]
pub struct From {
    pub table: String,
    pub alias: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Join {
    pub kind: JoinKind,
    pub source: From,
    /// None only for cross joins.
    pub on: Option<TExpr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetOp {
    Union,
    UnionAll,
    Intersect,
    Except,
}

impl SetOp {
    pub fn sql(self) -> &'static str {
        match self {
            SetOp::Union => "UNION",
            SetOp::UnionAll => "UNION ALL",
            SetOp::Intersect => "INTERSECT",
            SetOp::Except => "EXCEPT",
        }
    }
}

/// `let name = query;`: a common table expression, emitted in `WITH` before statements using it.
#[derive(Debug, Clone, PartialEq)]
pub struct Cte {
    pub name: String,
    pub select: Select,
    pub recursive: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Select {
    /// Further parts combined with this one by UNION / INTERSECT / EXCEPT. `order`, `limit` and
    /// `offset` then apply to the whole combination.
    pub compound: Vec<(SetOp, Select)>,
    pub from: From,
    pub joins: Vec<Join>,
    pub distinct: bool,
    pub cols: Vec<OutCol>,
    pub wheres: Vec<TExpr>,
    pub group_by: Vec<TExpr>,
    pub having: Vec<TExpr>,
    pub order: Vec<OrderKey>,
    /// An `i64` literal or parameter.
    pub limit: Option<TExpr>,
    pub offset: Option<TExpr>,
    /// Result is at most one row (`.first()`).
    pub one: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportParam {
    pub name: String,
    pub ty: Ty,
}

/// A fired fn: a named prepared statement for host applications.
#[derive(Debug, Clone, PartialEq)]
pub struct Export {
    pub name: String,
    pub doc: Option<String>,
    pub params: Vec<ExportParam>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InsertSource {
    /// One row per inner vector, values in the order of `Insert::cols`.
    Values(Vec<Vec<TExpr>>),
    /// `INSERT … SELECT`: output columns in the order of `Insert::cols`.
    Query(Box<Select>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConflictAction {
    Nothing,
    Update(Vec<(String, TExpr)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub target: Vec<String>,
    pub action: ConflictAction,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Insert {
    pub table: String,
    pub cols: Vec<String>,
    pub source: InsertSource,
    pub conflict: Option<Conflict>,
    pub returning: Vec<OutCol>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub table: String,
    pub sets: Vec<(String, TExpr)>,
    pub wheres: Vec<TExpr>,
    pub returning: Vec<OutCol>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Delete {
    pub table: String,
    pub wheres: Vec<TExpr>,
    pub returning: Vec<OutCol>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Select(Box<Select>),
    Insert(Insert),
    Update(Update),
    Delete(Delete),
}

impl Select {
    /// Mutable access to every expression of this select and its compound parts.
    pub fn exprs_mut(&mut self) -> Vec<&mut TExpr> {
        let mut v: Vec<&mut TExpr> = Vec::new();
        v.extend(self.cols.iter_mut().map(|c| &mut c.expr));
        v.extend(self.joins.iter_mut().filter_map(|j| j.on.as_mut()));
        v.extend(self.wheres.iter_mut());
        v.extend(self.group_by.iter_mut());
        v.extend(self.having.iter_mut());
        v.extend(self.order.iter_mut().map(|k| &mut k.expr));
        v.extend(self.limit.iter_mut());
        v.extend(self.offset.iter_mut());
        for (_, part) in &mut self.compound {
            v.extend(part.exprs_mut());
        }
        v
    }

    /// Renames the SQL alias `from` to `to` in this select (sources and column references,
    /// including inside nested subqueries).
    pub fn rename_alias(&mut self, from: &str, to: &str) {
        if self.from.alias == from {
            self.from.alias = to.to_string();
        }
        for j in &mut self.joins {
            if j.source.alias == from {
                j.source.alias = to.to_string();
            }
        }
        for e in self.exprs_mut() {
            e.rename_alias(from, to);
        }
    }

    /// Every expression of this select and its compound parts (not of nested subqueries).
    pub fn exprs(&self) -> Vec<&TExpr> {
        let mut v: Vec<&TExpr> = Vec::new();
        v.extend(self.cols.iter().map(|c| &c.expr));
        v.extend(self.joins.iter().filter_map(|j| j.on.as_ref()));
        v.extend(self.wheres.iter());
        v.extend(self.group_by.iter());
        v.extend(self.having.iter());
        v.extend(self.order.iter().map(|k| &k.expr));
        v.extend(self.limit.iter());
        v.extend(self.offset.iter());
        for (_, part) in &self.compound {
            v.extend(part.exprs());
        }
        v
    }
}

impl StmtKind {
    /// The rows a statement returns: the projection, or the `.returning(...)` columns.
    pub fn result_cols(&self) -> &[OutCol] {
        match self {
            StmtKind::Select(s) => &s.cols,
            StmtKind::Insert(i) => &i.returning,
            StmtKind::Update(u) => &u.returning,
            StmtKind::Delete(d) => &d.returning,
        }
    }

    /// Every expression in the statement, for passes that rewrite them.
    pub fn exprs_mut(&mut self) -> Vec<&mut TExpr> {
        fn select(s: &mut Select) -> Vec<&mut TExpr> {
            s.exprs_mut()
        }
        match self {
            StmtKind::Select(s) => select(s),
            StmtKind::Insert(i) => {
                let mut v: Vec<&mut TExpr> = match &mut i.source {
                    InsertSource::Values(rows) => rows.iter_mut().flatten().collect(),
                    InsertSource::Query(q) => select(q),
                };
                if let Some(Conflict { action: ConflictAction::Update(sets), .. }) = &mut i.conflict {
                    v.extend(sets.iter_mut().map(|(_, e)| e));
                }
                v.extend(i.returning.iter_mut().map(|c| &mut c.expr));
                v
            }
            StmtKind::Update(u) => {
                let mut v: Vec<&mut TExpr> = u.sets.iter_mut().map(|(_, e)| e).collect();
                v.extend(u.wheres.iter_mut());
                v.extend(u.returning.iter_mut().map(|c| &mut c.expr));
                v
            }
            StmtKind::Delete(d) => {
                let mut v: Vec<&mut TExpr> = d.wheres.iter_mut().collect();
                v.extend(d.returning.iter_mut().map(|c| &mut c.expr));
                v
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub db: String,
    pub kind: StmtKind,
    /// Index of the source item, for ordering and numbering.
    pub item: usize,
    /// Source of the fired expression, for diagnostics after checking (impact counts).
    pub span: Span,
    pub export: Option<Export>,
    /// The item index of the `tx { … }` block this statement belongs to.
    pub tx: Option<usize>,
    /// At most one result row (`.first()`, or an insert of one row with `.returning`).
    pub one: bool,
    /// The `let` CTEs this statement uses, in definition order.
    pub ctes: Vec<Cte>,
}

impl TExpr {
    pub fn children(&self) -> Vec<&TExpr> {
        match &self.kind {
            TKind::Unary { expr, .. } | TKind::IsNull { expr, .. } | TKind::Like { expr, .. } | TKind::Cast { expr, .. } | TKind::Truncate { expr, .. } => vec![expr],
            TKind::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            TKind::StrMatch { expr, pat, .. } => vec![expr, pat],
            TKind::Func { args, .. } => args.iter().collect(),
            TKind::InList { expr, items } => std::iter::once(&**expr).chain(items.iter()).collect(),
            TKind::Between { expr, lo, hi } => vec![expr, lo, hi],
            TKind::Agg { arg: Some(a), .. } => vec![a],
            TKind::Case { scrutinee, whens, otherwise } => scrutinee.iter().map(|b| &**b).chain(whens.iter().flat_map(|(w, t)| [w, t])).chain(otherwise.iter().map(|b| &**b)).collect(),
            TKind::InSubquery { expr, .. } => vec![expr],
            _ => Vec::new(),
        }
    }

    /// Every expression inside the subqueries of this tree (for checks such as "uses parameters").
    pub fn subquery_exprs(&self) -> Vec<&TExpr> {
        let mut out = Vec::new();
        if let TKind::Exists { select, .. } | TKind::InSubquery { select, .. } = &self.kind {
            out.extend(select.exprs());
        }
        for c in self.children() {
            out.extend(c.subquery_exprs());
        }
        out
    }

    /// Renames column references to the SQL alias `from` (also inside subqueries).
    pub fn rename_alias(&mut self, from: &str, to: &str) {
        match &mut self.kind {
            TKind::Column { table, .. } if table == from => *table = to.to_string(),
            TKind::Unary { expr, .. } | TKind::IsNull { expr, .. } | TKind::Like { expr, .. } | TKind::Cast { expr, .. } | TKind::Truncate { expr, .. } => expr.rename_alias(from, to),
            TKind::Binary { lhs, rhs, .. } => {
                lhs.rename_alias(from, to);
                rhs.rename_alias(from, to);
            }
            TKind::StrMatch { expr, pat, .. } => {
                expr.rename_alias(from, to);
                pat.rename_alias(from, to);
            }
            TKind::Func { args, .. } => args.iter_mut().for_each(|a| a.rename_alias(from, to)),
            TKind::InList { expr, items } => {
                expr.rename_alias(from, to);
                items.iter_mut().for_each(|a| a.rename_alias(from, to));
            }
            TKind::Between { expr, lo, hi } => {
                expr.rename_alias(from, to);
                lo.rename_alias(from, to);
                hi.rename_alias(from, to);
            }
            TKind::Agg { arg: Some(a), .. } => a.rename_alias(from, to),
            TKind::Case { scrutinee, whens, otherwise } => {
                if let Some(x) = scrutinee {
                    x.rename_alias(from, to);
                }
                for (w, t) in whens {
                    w.rename_alias(from, to);
                    t.rename_alias(from, to);
                }
                if let Some(o) = otherwise {
                    o.rename_alias(from, to);
                }
            }
            TKind::Exists { select, .. } => select.rename_alias(from, to),
            TKind::InSubquery { expr, select, .. } => {
                expr.rename_alias(from, to);
                select.rename_alias(from, to);
            }
            _ => {}
        }
    }

    pub fn has_param(&self) -> bool {
        matches!(self.kind, TKind::Param { .. }) || self.children().iter().any(|c| c.has_param()) || self.subquery_exprs().iter().any(|c| c.has_param())
    }

    pub fn has_agg(&self) -> bool {
        matches!(self.kind, TKind::Agg { .. }) || self.children().iter().any(|c| c.has_agg())
    }

    /// Whether the value depends on the current row.
    pub fn has_column(&self) -> bool {
        matches!(self.kind, TKind::Column { .. } | TKind::Exists { correlated: true, .. } | TKind::InSubquery { correlated: true, .. })
            || self.children().iter().any(|c| c.has_column())
    }

    /// Structural equality, ignoring source spans.
    pub fn same(&self, other: &TExpr) -> bool {
        if self.ty != other.ty {
            return false;
        }
        let shallow = match (&self.kind, &other.kind) {
            (TKind::Unary { op: a, .. }, TKind::Unary { op: b, .. }) => a == b,
            (TKind::Binary { op: a, .. }, TKind::Binary { op: b, .. }) => a == b,
            (TKind::IsNull { negated: a, .. }, TKind::IsNull { negated: b, .. }) => a == b,
            (TKind::StrMatch { kind: a, .. }, TKind::StrMatch { kind: b, .. }) => a == b,
            (TKind::Like { pattern: a, .. }, TKind::Like { pattern: b, .. }) => a == b,
            (TKind::Func { func: a, .. }, TKind::Func { func: b, .. }) => a == b,
            (TKind::Cast { to: a, .. }, TKind::Cast { to: b, .. }) => a == b,
            (TKind::Truncate { len: a, .. }, TKind::Truncate { len: b, .. }) => a == b,
            (TKind::InList { items: a, .. }, TKind::InList { items: b, .. }) => a.len() == b.len(),
            (TKind::Between { .. }, TKind::Between { .. }) => true,
            (TKind::Agg { func: a, arg: x }, TKind::Agg { func: b, arg: y }) => a == b && x.is_some() == y.is_some(),
            (TKind::Case { scrutinee: a, whens: x, otherwise: o }, TKind::Case { scrutinee: b, whens: y, otherwise: p }) => {
                a.is_some() == b.is_some() && x.len() == y.len() && o.is_some() == p.is_some()
            }
            // subqueries are never treated as equal (conservative for grouping, de-duplication, tautologies)
            (TKind::Exists { .. } | TKind::InSubquery { .. }, _) => false,
            (a, b) if self.children().is_empty() && other.children().is_empty() => a == b,
            _ => false,
        };
        shallow && {
            let (a, b) = (self.children(), other.children());
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.same(y))
        }
    }

    /// Value of a constant integer expression. The checker folds integer constants as it goes,
    /// so a constant is always a literal here. (`Option<Option<_>>` is kept for callers that
    /// distinguish "not constant" from "overflows".)
    pub fn const_int(&self) -> Option<Option<i64>> {
        match self.kind {
            TKind::Int(v) => Some(Some(v)),
            _ => None,
        }
    }

    /// Whether a boolean expression is the same for every row: `Some(true)` / `Some(false)`.
    /// Only recognizes simple, certain cases.
    pub fn always(&self) -> Option<bool> {
        match &self.kind {
            TKind::Bool(b) => Some(*b),
            TKind::Binary { op, lhs, rhs } => match op {
                BinOp::And => match (lhs.always(), rhs.always()) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ if is_negation_of(lhs, rhs) => Some(false),
                    _ => None,
                },
                BinOp::Or => match (lhs.always(), rhs.always()) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ if is_negation_of(lhs, rhs) => Some(true),
                    _ => None,
                },
                // operands are non-null here, so x == x is always true
                BinOp::Eq | BinOp::Lte | BinOp::Gte if lhs.same(rhs) && lhs.ty.base != crate::types::Base::F64 => Some(true),
                BinOp::Neq | BinOp::Lt | BinOp::Gt if lhs.same(rhs) && lhs.ty.base != crate::types::Base::F64 => Some(false),
                _ => None,
            },
            TKind::Unary { op: UnOp::Not, expr } => expr.always().map(|b| !b),
            TKind::IsNull { expr, negated } if !expr.ty.nullable => Some(*negated),
            TKind::StrMatch { pat, .. } if matches!(&pat.kind, TKind::Str(p) if p.is_empty()) => Some(true),
            TKind::Like { pattern, .. } if pattern.chars().all(|c| c == '%') && !pattern.is_empty() => Some(true),
            _ => None,
        }
    }

    /// Number of nodes in the tree.
    pub fn size(&self) -> usize {
        1 + self.children().iter().map(|c| c.size()).sum::<usize>()
    }

    pub fn depth(&self) -> usize {
        1 + self.children().iter().map(|c| c.depth()).max().unwrap_or(0)
    }
}

fn is_negation_of(a: &TExpr, b: &TExpr) -> bool {
    let neg = |x: &TExpr, y: &TExpr| matches!(&x.kind, TKind::Unary { op: UnOp::Not, expr } if expr.same(y));
    neg(a, b) || neg(b, a)
}
