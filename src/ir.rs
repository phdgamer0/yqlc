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

#[derive(Debug, Clone, PartialEq)]
pub struct Select {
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
pub struct Stmt {
    pub db: String,
    pub select: Select,
    /// Index of the source item, for ordering and numbering.
    pub item: usize,
    pub export: Option<Export>,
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
            _ => Vec::new(),
        }
    }

    pub fn has_agg(&self) -> bool {
        matches!(self.kind, TKind::Agg { .. }) || self.children().iter().any(|c| c.has_agg())
    }

    /// Whether the value depends on the current row.
    pub fn has_column(&self) -> bool {
        matches!(self.kind, TKind::Column { .. }) || self.children().iter().any(|c| c.has_column())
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
