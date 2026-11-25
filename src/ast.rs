use crate::diag::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub items: Vec<Item>,
}

/// `#allow(lint, "reason")`, `#warn(lint)`, `#deny(lint)`.
#[derive(Debug, Clone, PartialEq)]
pub struct LintAttr {
    pub level: Ident,
    pub lint: Ident,
    pub reason: Option<String>,
    pub span: Span,
}

/// How long a `let` lives: one statement (a CTE), the database (a VIEW) or the connection (a
/// TEMP VIEW).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetLife {
    Cte,
    View,
    Temp,
    /// `let trigger`: not a query at all, but a trigger, which lives in the database.
    Trigger,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Item-scoped lint attributes written directly before the item.
    pub attrs: Vec<LintAttr>,
    pub kind: ItemKind,
    pub span: Span,
    /// Defined in a file imported with `use` (it is not reported as unused).
    pub imported: bool,
    /// Written in a file imported under a namespace (`use "x" as lib;`): the prefix its file's
    /// definitions got (`lib`, `lib.inner`), so diagnostics can speak in that file's names.
    pub ns: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    /// `#Name = dialect("conn");`
    Db { name: Ident, dialect: Ident, conn: String, conn_span: Span },
    /// `#allow(..);` with a `;` applies to the whole file.
    FileLint(LintAttr),
    /// `alias name = expr;`
    Alias { name: Ident, value: Expr },
    /// `expr!;`
    Fire { expr: Expr, bang: Span },
    /// `expr;` without `!` (always an error, reported by the checker with a fix).
    Bare { expr: Expr },
    /// An item that is not implemented yet (already reported). Its name, if any, is remembered
    /// so later uses do not produce follow-on errors.
    Unsupported { name: Option<Ident> },
    /// `fn name(params) -> ret = body;` or `fn name(params) -> ret { alias …; body }`
    Fn(FnDef),
    /// `DB.tx { stmt!; stmt!; }`: the statements run in one transaction.
    Tx { db: Ident, stmts: Vec<(Expr, Span)>, close: Span },
    /// `#warn rows > 1000;`, `#deny ratio > 0.5;`
    Threshold { level: Ident, metric: Ident, value: String, value_span: Span },
    /// `#impact on;` / `#impact off;`
    Impact { on: bool },
    /// `#guards silent;` / `#guards loud;`: whether filters may test a checked column's bare value
    /// first (so SQLite can use an index), or always read it through its run-time check.
    Guards { loud: bool, span: Span },
    /// `#pedantic;`: enables the pedantic lint group for this file.
    Pedantic,
    /// `#strict;`: the strict lint levels for this file (pedantic on, the safety and correctness
    /// lints errors).
    Strict,
    /// `let name = query;` (a CTE), or `let rec name = base.union_all(step);` (a recursive CTE).
    /// `let x = q;` (a CTE), `let view x = q!;`, `let temp x = q!;`, and
    /// `let trigger x = Db.T.after_insert().run(new => { … })!;` (the value is a `CreateTrigger`).
    Let { name: Ident, value: Expr, rec: bool, life: LetLife },
    /// `use "./common.yql";`: replaced by the definitions of that file before checking.
    /// `use "./common.yql" as lib;` gives them the names `lib.name`.
    Use { path: String, path_span: Span, alias: Option<Ident> },
    /// `type Name = { field: T, … };`: a named record type.
    TypeDef { name: Ident, fields: Vec<(Ident, TypeExpr)> },
    /// `type Name = enum("a", "b");`: text that is one of these values.
    EnumDef { name: Ident, members: Vec<(String, Span)> },
}

/// A `match` arm pattern: a literal, or `_`.
#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Lit(Expr),
    Wildcard(Span),
}

/// A type written in source: `i64`, `String<200>`, `Track?`, `Query<Music.Track>`.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeExpr {
    pub path: Vec<Ident>,
    pub args: Vec<TypeArg>,
    pub nullable: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeArg {
    Num(u64, Span),
    Ty(TypeExpr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: Ident,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDef {
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    /// `alias` and `let` statements inside a block body, in order.
    pub locals: Vec<LocalDef>,
    pub body: Expr,
    /// The `!` that fires the body: a fired fn is an exported statement.
    pub bang: Option<Span>,
    /// Text of the `---` doc comments directly above the fn.
    pub doc: Option<String>,
}

/// `alias name = expr;` or `let name = query;` inside a fn body.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalDef {
    pub name: Ident,
    pub value: Expr,
    /// `let`: a named query, emitted as a CTE of the statement the fn produces.
    pub is_let: bool,
    /// `let rec`: a recursive CTE, `base.union_all(step)`.
    pub rec: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Concat,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
    Coalesce,
    /// `a.is(b)`: SQL `IS`, equality where NULL equals NULL (never NULL itself)
    Is,
    /// `a.is_not(b)`: SQL `IS NOT`
    IsNot,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::FloorDiv => "//",
            BinOp::Mod => "%",
            BinOp::Concat => "++",
            BinOp::Eq => "==",
            BinOp::Neq => "!=",
            BinOp::Lt => "<",
            BinOp::Lte => "<=",
            BinOp::Gt => ">",
            BinOp::Gte => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::Coalesce => "??",
            BinOp::Is => ".is",
            BinOp::IsNot => ".is_not",
        }
    }

    pub fn is_comparison(self) -> bool {
        matches!(self, BinOp::Eq | BinOp::Neq | BinOp::Lt | BinOp::Lte | BinOp::Gt | BinOp::Gte)
    }

    /// The comparison with its operands swapped (`a < b` is `b > a`); other operators unchanged.
    pub fn flipped(self) -> BinOp {
        match self {
            BinOp::Lt => BinOp::Gt,
            BinOp::Lte => BinOp::Gte,
            BinOp::Gt => BinOp::Lt,
            BinOp::Gte => BinOp::Lte,
            o => o,
        }
    }
}

/// A call argument, optionally aliased with `as` (only meaningful in `select`).
#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    pub expr: Expr,
    pub alias: Option<Ident>,
    /// `name: value` (only parsed inside `.over(...)`)
    pub name: Option<Ident>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    /// Number literal text including any suffix, e.g. `18`, `18i32`, `0.99d`.
    Number(String),
    Str(String),
    Date(String),
    Time(String),
    DateTime(String),
    Uuid(String),
    Bytes(String),
    Bool(bool),
    Null,
    /// `.Col`
    Column(Ident),
    /// A bare name: alias, DB handle, …
    Name(Ident),
    /// `recv.name` (no call), e.g. `Music.Track`.
    Member { recv: Box<Expr>, name: Ident },
    /// `recv.name(args)`; `call_span` covers `.name(args)` so fixes can insert/remove it.
    Method { recv: Box<Expr>, name: Ident, args: Vec<Arg>, call_span: Span },
    /// `name(args)`, e.g. `f64(x)`.
    Call { name: Ident, args: Vec<Arg> },
    Unary { op: UnOp, expr: Box<Expr> },
    Binary { op: BinOp, lhs: Box<Expr>, rhs: Box<Expr> },
    /// `[a, b, c]`
    List(Vec<Expr>),
    /// `(t, a) => body` or `t => body`
    Lambda { params: Vec<Ident>, body: Box<Expr> },
    /// `(a, b as x)` as a lambda body: several output columns or ordering keys.
    Tuple(Vec<Arg>),
    /// `{ Name: "x", UnitPrice: 0.99d }`: values for an insert or update.
    Record(Vec<(Ident, Expr)>),
    /// `if c { a } else if d { b } else { e }`: `branches` are the (condition, value) pairs.
    If { branches: Vec<(Expr, Expr)>, otherwise: Box<Expr> },
    /// `if c { stmt!; … } else { … }` in a trigger body: statements that run when `c` is true
    TriggerIf { cond: Box<Expr>, then: Vec<(Expr, Span)>, otherwise: Vec<(Expr, Span)> },
    /// `match x { 1 => a, 2 => b, _ => c }`
    Match { scrutinee: Box<Expr>, arms: Vec<(Pattern, Expr)> },
    Paren(Box<Expr>),
    /// `Db.create table Name { col: T @attr = default, …, @index(a, b) }`
    CreateTable(Box<CreateTable>),
    /// `table.add_column(name: T @attr = default)`
    AddColumn { recv: Box<Expr>, col: Box<ColumnDef>, call_span: Span },
    /// `let trigger name = Db.Target.after_insert().when(…).run(…)!;` (only as a `let trigger`)
    CreateTrigger(Box<CreateTrigger>),
    /// `raw<T>("sql with {} slots", args…)`: the first argument must be a string literal.
    Raw { ty: Box<TypeExpr>, args: Vec<Arg> },
    /// Placeholder after a syntax error.
    Error,
}

/// `@name` or `@name(args)` on a column or table definition.
#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    pub name: Ident,
    pub args: Vec<Expr>,
    pub span: Span,
}

/// `name: T @attr… = default` in `create table` or `.add_column(...)`.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDef {
    pub name: Ident,
    pub ty: TypeExpr,
    pub attrs: Vec<Attr>,
    pub default: Option<Expr>,
    pub span: Span,
}

/// When a trigger runs relative to the write that fires it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerTiming {
    Before,
    After,
    /// On a view: the body runs in place of the write.
    InsteadOf,
}

impl TriggerTiming {
    pub fn text(self) -> &'static str {
        match self {
            TriggerTiming::Before => "before",
            TriggerTiming::After => "after",
            TriggerTiming::InsteadOf => "instead of",
        }
    }
}

/// The write that fires a trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerEvent {
    Insert,
    Update,
    Delete,
}

impl TriggerEvent {
    pub fn text(self) -> &'static str {
        match self {
            TriggerEvent::Insert => "insert",
            TriggerEvent::Update => "update",
            TriggerEvent::Delete => "delete",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateTrigger {
    /// The database: `Music` in `Music.Track.after_insert()`; None for a bare view name
    /// (`live_tracks.instead_of_delete()`), whose database is found by the name.
    pub db: Option<Expr>,
    pub name: Ident,
    pub timing: TriggerTiming,
    pub event: TriggerEvent,
    /// `update of (a, b)`: only updates that set one of these columns fire the trigger.
    pub of: Vec<Ident>,
    /// The table (or, for `instead of`, the view) the trigger is on.
    pub target: Ident,
    /// `.when(rows => cond)`: the rows' names and the condition.
    pub when: Option<(Vec<Ident>, Expr)>,
    /// The rows' names in `.run(rows => { … })`: `new` (insert), `old` (delete), `(old, new)` (update).
    pub params: Vec<Ident>,
    /// The fired statements of the body, each with its `!`.
    pub body: Vec<(Expr, Span)>,
    /// `Target.after_insert()`, for messages.
    pub head_span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateTable {
    /// The database: `Music` in `Music.create table …`.
    pub db: Expr,
    pub name: Ident,
    pub columns: Vec<ColumnDef>,
    /// Table attributes: `@index(a, b)`, `@unique(a, b)`, `@pk(a, b)`.
    pub attrs: Vec<Attr>,
    /// `create table Name`, for messages.
    pub head_span: Span,
}
