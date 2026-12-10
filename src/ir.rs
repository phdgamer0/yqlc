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
    /// Integer arithmetic (`+ - *`, negation, `/`, `//`) that the checker proved stays in the
    /// range of its type, with every step of it (docs/SPEC.md §29): it needs no overflow check.
    pub fits: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrMatch {
    Contains,
    StartsWith,
    EndsWith,
    /// `.like(pattern)` with a pattern that is not a literal (converted to GLOB at run time).
    Like,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Func {
    Lower,
    Upper,
    Trim,
    /// `s.replace(from, to)`
    Replace,
    /// `s.find(sub)`: the position of the first match counting from 0, NULL without one
    Find,
    /// `d.format("%Y-%m")`: the second argument is the checked format literal
    Format,
    Length,
    Abs,
    /// `now()`, `today()`
    Now,
    Today,
    /// `.year()` … `.second()` (the strftime format letter)
    Extract(char),
    /// `date(x)`, `datetime(x)`, `time(x)`: conversions and `.date()`
    DateOf,
    DateTimeOf,
    TimeOf,
    /// `a.diff_days(b)`
    DiffDays,
    /// `a.diff_seconds(b)`
    DiffSeconds,
    /// `x ± interval`: args `[x, n]`
    DateAdd { unit: Unit, sub: bool },
    Ceil,
    Floor,
    /// `round(x, digits)`
    Round(u8),
    Greatest,
    Least,
    /// `.substr(start, len)` with a 0-based start: args `[x, start, len]`
    Substr,
    /// `.repeat(k)`: args `[x, k]`
    Repeat,
    /// `Uuid(text)` / `Json(text)`: NULL unless the text is valid
    ParseUuid,
    /// `i64(text)`: the integer the text spells exactly (JSON number syntax), else NULL
    ParseInt,
    /// `f64(text)`: the number the text spells (JSON number syntax), else NULL
    ParseReal,
    /// `Decimal(text)`: as `ParseReal`, stored as NUMERIC
    ParseDecimal,
    ParseJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Days,
    Hours,
    Minutes,
    Seconds,
    Months,
    Years,
}

impl Unit {
    pub fn name(self) -> &'static str {
        match self {
            Unit::Days => "days",
            Unit::Hours => "hours",
            Unit::Minutes => "minutes",
            Unit::Seconds => "seconds",
            Unit::Months => "months",
            Unit::Years => "years",
        }
    }
}

/// A function computed over a window of rows: `f(...).over(partition_by: …, order_by: …)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinFunc {
    RowNumber,
    Rank,
    DenseRank,
    PercentRank,
    CumeDist,
    /// `ntile(n)`
    Ntile(u64),
    /// `lag(x, k[, default])`: args `[x]` or `[x, default]`
    Lag(u64),
    Lead(u64),
    FirstValue,
    Agg(AggFunc),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
    /// `count_distinct(x)`: `COUNT(DISTINCT x)`
    CountDistinct,
    SumDistinct,
    AvgDistinct,
}

impl AggFunc {
    pub fn name(self) -> &'static str {
        match self {
            AggFunc::Count => "count",
            AggFunc::Sum => "sum",
            AggFunc::Avg => "avg",
            AggFunc::Min => "min",
            AggFunc::Max => "max",
            AggFunc::CountDistinct => "count_distinct",
            AggFunc::SumDistinct => "sum_distinct",
            AggFunc::AvgDistinct => "avg_distinct",
        }
    }
    pub fn is_distinct(self) -> bool {
        matches!(self, AggFunc::CountDistinct | AggFunc::SumDistinct | AggFunc::AvgDistinct)
    }
    /// The aggregate without DISTINCT (same typing rules).
    pub fn plain(self) -> AggFunc {
        match self {
            AggFunc::CountDistinct => AggFunc::Count,
            AggFunc::SumDistinct => AggFunc::Sum,
            AggFunc::AvgDistinct => AggFunc::Avg,
            f => f,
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
    /// `raw<T>(...)`: SQL text around the slot values (`parts` has one more element than `args`).
    Raw { parts: Vec<String>, args: Vec<TExpr> },
    /// A query used as a value: one column, at most one row (none gives NULL).
    Subquery { select: Box<Select>, correlated: bool },
    /// A parameter of an exported fn, bound at run time. `index` is 0-based.
    Param { index: usize, name: String },
    /// A window function (boxed: it is large and rare).
    Window(Box<Window>),
    /// A value checked at run time: the statement fails with `yqlc: <msg>` unless it is valid.
    Guard { expr: Box<TExpr>, how: Box<GuardHow> },
}

/// What a guard checks and says when the value is invalid.
#[derive(Debug, Clone, PartialEq)]
pub struct GuardHow {
    pub check: Check,
    pub msg: String,
    /// The column's collation, which a CASE would otherwise drop.
    pub collate: Option<String>,
    /// `#guards loud;`: no filter may test the bare value first (`transpiler::prefilter`), so an
    /// invalid value always fails the statement, even where a filter would have dropped its row.
    pub loud: bool,
}

impl TKind {
    pub fn guard(expr: TExpr, check: Check, msg: impl Into<String>, collate: Option<String>) -> TKind {
        TKind::Guard { expr: Box::new(expr), how: Box::new(GuardHow { check, msg: msg.into(), collate, loud: false }) }
    }
}

/// What a runtime guard checks (docs/SPEC.md §22).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    I32,
    Integer,
    /// accepts an integer too, which it converts (an `f64` parameter bound as `5`)
    Real,
    Numeric,
    Bool,
    Text { max: Option<u64> },
    Blob,
    Date,
    Time,
    DateTime,
    Uuid,
    Json,
    /// one of these texts
    Enum(Vec<String>),
    /// the value is not NULL (a date shifted out of the years 0000-9999)
    NotNull,
}

impl Check {
    /// The check that a value of type `b` is what its type says, if there is one.
    pub fn for_type(b: &crate::types::Base) -> Option<Check> {
        use crate::types::Base;
        Some(match b {
            Base::I32 => Check::I32,
            Base::I64 => Check::Integer,
            Base::F64 => Check::Real,
            Base::Decimal => Check::Numeric,
            Base::Bool => Check::Bool,
            Base::Str(n) => Check::Text { max: *n },
            Base::Bytes => Check::Blob,
            Base::Date => Check::Date,
            Base::Time => Check::Time,
            Base::DateTime => Check::DateTime,
            Base::Uuid => Check::Uuid,
            Base::Json => Check::Json,
            Base::Enum(m) => Check::Enum(m.clone()),
            // (PostgreSQL only, where the server checks the type: what is left is that it is a value)
            Base::DateTimeTz => Check::NotNull,
            Base::Unmappable(_) | Base::Error => return None,
        })
    }
}

/// `func(args).over(partition_by: partition, order_by: order)`. `count()` has no args.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub func: WinFunc,
    pub args: Vec<TExpr>,
    pub partition: Vec<TExpr>,
    pub order: Vec<OrderKey>,
    /// `preceding:` / `following:`: rows before and after the current one (`None`: all of them).
    /// Without a frame SQL's default applies.
    pub frame: Option<(Option<u64>, Option<u64>)>,
}

impl Window {
    pub fn exprs(&self) -> impl Iterator<Item = &TExpr> {
        self.args.iter().chain(&self.partition).chain(self.order.iter().map(|k| &k.expr))
    }

    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut TExpr> {
        self.args.iter_mut().chain(self.partition.iter_mut()).chain(self.order.iter_mut().map(|k| &mut k.expr))
    }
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
    /// The table's unique keys (the primary key and BINARY unique indexes), each with whether all
    /// its columns are NOT NULL. Used by the optimizer; empty for `let`s and views.
    pub keys: Vec<(Vec<String>, bool)>,
    /// The table's columns with a collation other than BINARY.
    pub collations: Vec<(String, String)>,
    /// A table-valued function's arguments (`pragma_table_info(name)`).
    pub args: Option<Vec<TExpr>>,
}

impl From {
    /// The collation of a column of this source.
    pub fn collation(&self, col: &str) -> &str {
        self.collations.iter().find(|(c, _)| c == col).map_or("BINARY", |(_, k)| k.as_str())
    }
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
    /// `Db.values([...])`: the rows of a `VALUES` list. `select` then only describes its columns
    /// (names and types; its FROM is empty) and is not emitted.
    pub values: Option<Vec<Vec<TExpr>>>,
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
    /// Allowed values, for a count of a date interval (`x + days(n)`): outside them SQLite's
    /// date functions would return NULL. Recorded in the manifest so applications check it.
    pub range: Option<(i64, i64)>,
}

/// A fired fn: a named prepared statement for host applications.
#[derive(Debug, Clone, PartialEq)]
pub struct Export {
    pub name: String,
    pub doc: Option<String>,
    pub params: Vec<ExportParam>,
    /// The record type named by the return annotation (`-> TrackAlbum`), for the manifest.
    pub result_type: Option<String>,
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
    Ddl(Ddl),
}

/// A schema change.
#[derive(Debug, Clone, PartialEq)]
pub enum Ddl {
    CreateTable(TableSpec),
    AddColumn { table: String, col: ColumnSpec },
    RenameColumn { table: String, from: String, to: String },
    /// `.rename("New")`: `ALTER TABLE … RENAME TO …`
    RenameTable { table: String, to: String },
    DropColumn { table: String, column: String },
    AddIndex { table: String, name: String, cols: Vec<String> },
    Drop { table: String },
    /// `.drop()` on a view (`let view`, `let temp` or one the database has).
    DropView { name: String },
    Truncate { table: String },
    /// `let view` / `let temp`: `CREATE [TEMP] VIEW name AS [WITH …] select`.
    CreateView { name: String, select: Box<Select>, temp: bool, ctes: Vec<Cte> },
    CreateTrigger(Box<TriggerSpec>),
    /// `table`: the table or view the trigger is on.
    DropTrigger { name: String, table: String },
}

/// `let trigger name = Db.T.after_insert().run(…)!;` (docs/SPEC.md §28).
#[derive(Debug, Clone, PartialEq)]
pub struct TriggerSpec {
    pub name: String,
    /// The table, or for `instead of` the view.
    pub table: String,
    pub timing: crate::ast::TriggerTiming,
    pub event: crate::ast::TriggerEvent,
    /// `update of (cols)`
    pub of: Vec<String>,
    /// Refers to the old / new row as columns of the tables `OLD` / `NEW`.
    pub when: Option<TExpr>,
    pub body: Vec<TriggerStmt>,
}

/// A statement of a trigger's body.
#[derive(Debug, Clone, PartialEq)]
pub enum TriggerStmt {
    /// An insert, update or delete, run only when `cond` (from enclosing `if`s) is true.
    Write(Box<StmtKind>, Option<TExpr>),
    /// `fail("message")`: the write that fired the trigger fails with `yqlc: message`.
    Fail(String, Option<TExpr>),
    /// `skip()`: the row is not written, and the rest of the trigger does not run (`RAISE(IGNORE)`).
    Skip(Option<TExpr>),
}

impl Ddl {
    /// The table the change applies to.
    pub fn table(&self) -> &str {
        match self {
            Ddl::CreateTable(t) => &t.name,
            Ddl::CreateView { name, .. } => name,
            Ddl::CreateTrigger(t) => &t.table,
            Ddl::DropTrigger { table, .. } => table,
            Ddl::AddColumn { table, .. } | Ddl::RenameColumn { table, .. } | Ddl::RenameTable { table, .. } | Ddl::DropColumn { table, .. } | Ddl::AddIndex { table, .. } | Ddl::Drop { table } | Ddl::Truncate { table } | Ddl::DropView { name: table } => table,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableSpec {
    pub name: String,
    pub columns: Vec<ColumnSpec>,
    /// A composite primary key (`@pk(a, b)`); a single-column key is on its column.
    pub pk: Vec<String>,
    /// `@unique(a, b)` constraints.
    pub uniques: Vec<Vec<String>>,
    /// `@index(a, b)`: (index name, columns).
    pub indexes: Vec<(String, Vec<String>)>,
    /// `@check(cond)` after the columns: table CHECK constraints.
    pub checks: Vec<TExpr>,
    /// `@strict`: `CREATE TABLE … STRICT`, whose column types SQLite enforces.
    pub strict: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnSpec {
    pub name: String,
    pub ty: Ty,
    pub pk: bool,
    /// `@pk @auto`: SQLite's rowid alias, filled in on insert.
    pub auto: bool,
    pub unique: bool,
    pub default: Option<DefaultValue>,
    pub refs: Option<ForeignRef>,
    /// `@check(cond)` on the column: CHECK constraints on its non-NULL values.
    pub checks: Vec<TExpr>,
    /// A column of a STRICT table: declared with a STRICT type, and its YQL type in a comment.
    pub strict: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DefaultValue {
    /// A constant of the column's type.
    Value(TExpr),
    /// `now()`
    CurrentTimestamp,
    /// `today()`
    CurrentDate,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ForeignRef {
    pub table: String,
    pub column: String,
    pub on_delete: Option<FkAction>,
    pub on_update: Option<FkAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FkAction {
    Cascade,
    Restrict,
    SetNull,
    SetDefault,
    NoAction,
}

impl FkAction {
    pub fn from_name(s: &str) -> Option<FkAction> {
        Some(match s {
            "cascade" => FkAction::Cascade,
            "restrict" => FkAction::Restrict,
            "set_null" => FkAction::SetNull,
            "set_default" => FkAction::SetDefault,
            "no_action" => FkAction::NoAction,
            _ => return None,
        })
    }

    pub fn sql(self) -> &'static str {
        match self {
            FkAction::Cascade => "CASCADE",
            FkAction::Restrict => "RESTRICT",
            FkAction::SetNull => "SET NULL",
            FkAction::SetDefault => "SET DEFAULT",
            FkAction::NoAction => "NO ACTION",
        }
    }
}

/// The name yqlc gives an index: `Track_Name_AlbumId_idx`.
pub fn index_name(table: &str, cols: &[String]) -> String {
    format!("{table}_{}_idx", cols.join("_"))
}

impl Select {
    /// Mutable access to the expressions of this select itself (not of its compound parts).
    pub fn own_exprs_mut(&mut self) -> Vec<&mut TExpr> {
        let mut v: Vec<&mut TExpr> = Vec::new();
        v.extend(self.from.args.iter_mut().flatten());
        v.extend(self.cols.iter_mut().map(|c| &mut c.expr));
        for j in &mut self.joins {
            v.extend(j.source.args.iter_mut().flatten());
            v.extend(j.on.iter_mut());
        }
        v.extend(self.wheres.iter_mut());
        v.extend(self.group_by.iter_mut());
        v.extend(self.having.iter_mut());
        v.extend(self.order.iter_mut().map(|k| &mut k.expr));
        v.extend(self.limit.iter_mut());
        v.extend(self.offset.iter_mut());
        v
    }

    /// Mutable access to every expression of this select and its compound parts.
    pub fn exprs_mut(&mut self) -> Vec<&mut TExpr> {
        let mut v: Vec<&mut TExpr> = Vec::new();
        v.extend(self.from.args.iter_mut().flatten());
        v.extend(self.cols.iter_mut().map(|c| &mut c.expr));
        for j in &mut self.joins {
            v.extend(j.source.args.iter_mut().flatten());
            v.extend(j.on.iter_mut());
        }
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

    /// Every table (or `let`) this select reads: its sources, compound parts and subqueries.
    pub fn tables(&self) -> Vec<String> {
        let mut out = vec![self.from.table.clone()];
        out.extend(self.joins.iter().map(|j| j.source.table.clone()));
        for (_, part) in &self.compound {
            out.extend(part.tables());
        }
        for e in self.exprs() {
            e.subquery_tables(&mut out);
        }
        out
    }

    /// Every expression of this select and its compound parts (not of nested subqueries).
    pub fn exprs(&self) -> Vec<&TExpr> {
        let mut v: Vec<&TExpr> = Vec::new();
        v.extend(self.from.args.iter().flatten());
        v.extend(self.joins.iter().flat_map(|j| j.source.args.iter().flatten()));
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
            StmtKind::Ddl(_) => &[],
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
            StmtKind::Ddl(Ddl::CreateTrigger(t)) => {
                let mut v: Vec<&mut TExpr> = t.when.iter_mut().collect();
                for s in &mut t.body {
                    match s {
                        TriggerStmt::Write(k, c) => {
                            v.extend(k.exprs_mut());
                            v.extend(c.iter_mut());
                        }
                        TriggerStmt::Fail(_, c) | TriggerStmt::Skip(c) => v.extend(c.iter_mut()),
                    }
                }
                v
            }
            StmtKind::Ddl(d) => {
                let cols: Vec<&mut ColumnSpec> = match d {
                    Ddl::CreateTable(t) => t.columns.iter_mut().collect(),
                    Ddl::AddColumn { col, .. } => vec![col],
                    _ => Vec::new(),
                };
                cols.into_iter()
                    .filter_map(|c| match &mut c.default {
                        Some(DefaultValue::Value(e)) => Some(e),
                        _ => None,
                    })
                    .collect()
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
            TKind::Func { args, .. } | TKind::Raw { args, .. } => args.iter().collect(),
            TKind::InList { expr, items } => std::iter::once(&**expr).chain(items.iter()).collect(),
            TKind::Between { expr, lo, hi } => vec![expr, lo, hi],
            TKind::Agg { arg: Some(a), .. } => vec![a],
            TKind::Window(w) => w.exprs().collect(),
            TKind::Guard { expr, .. } => vec![expr],
            TKind::Case { scrutinee, whens, otherwise } => scrutinee.iter().map(|b| &**b).chain(whens.iter().flat_map(|(w, t)| [w, t])).chain(otherwise.iter().map(|b| &**b)).collect(),
            TKind::InSubquery { expr, .. } => vec![expr],
            _ => Vec::new(),
        }
    }

    /// Mutable access to the direct children (not into subqueries), like `children`.
    pub fn children_mut(&mut self) -> Vec<&mut TExpr> {
        match &mut self.kind {
            TKind::Unary { expr, .. } | TKind::IsNull { expr, .. } | TKind::Like { expr, .. } | TKind::Cast { expr, .. } | TKind::Truncate { expr, .. } => vec![expr],
            TKind::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            TKind::StrMatch { expr, pat, .. } => vec![expr, pat],
            TKind::Func { args, .. } | TKind::Raw { args, .. } => args.iter_mut().collect(),
            TKind::InList { expr, items } => std::iter::once(&mut **expr).chain(items.iter_mut()).collect(),
            TKind::Between { expr, lo, hi } => vec![expr, lo, hi],
            TKind::Agg { arg: Some(a), .. } => vec![a],
            TKind::Window(w) => w.exprs_mut().collect(),
            TKind::Guard { expr, .. } => vec![expr],
            TKind::Case { scrutinee, whens, otherwise } => scrutinee.iter_mut().map(|b| &mut **b).chain(whens.iter_mut().flat_map(|(w, t)| [w, t])).chain(otherwise.iter_mut().map(|b| &mut **b)).collect(),
            TKind::InSubquery { expr, .. } => vec![expr],
            _ => Vec::new(),
        }
    }

    /// The query of `.exists()`, `.in(q)` or a scalar subquery.
    pub fn subquery(&self) -> Option<&Select> {
        match &self.kind {
            TKind::Exists { select, .. } | TKind::InSubquery { select, .. } | TKind::Subquery { select, .. } => Some(select),
            _ => None,
        }
    }

    pub fn subquery_mut(&mut self) -> Option<&mut Select> {
        match &mut self.kind {
            TKind::Exists { select, .. } | TKind::InSubquery { select, .. } | TKind::Subquery { select, .. } => Some(select),
            _ => None,
        }
    }

    /// The tables read by the subqueries in this tree.
    pub fn subquery_tables(&self, out: &mut Vec<String>) {
        if let Some(select) = self.subquery() {
            out.extend(select.tables());
        }
        for c in self.children() {
            c.subquery_tables(out);
        }
    }

    /// Every expression inside the subqueries of this tree (for checks such as "uses parameters").
    pub fn subquery_exprs(&self) -> Vec<&TExpr> {
        let mut out = Vec::new();
        if let Some(select) = self.subquery() {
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
            TKind::Func { args, .. } | TKind::Raw { args, .. } => args.iter_mut().for_each(|a| a.rename_alias(from, to)),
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
            TKind::Window(w) => w.exprs_mut().for_each(|a| a.rename_alias(from, to)),
            TKind::Guard { expr, .. } => expr.rename_alias(from, to),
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
            TKind::Exists { select, .. } | TKind::Subquery { select, .. } => select.rename_alias(from, to),
            TKind::InSubquery { expr, select, .. } => {
                expr.rename_alias(from, to);
                select.rename_alias(from, to);
            }
            _ => {}
        }
    }

    /// Whether `f` holds for this expression or for one inside it (subqueries too).
    pub fn any(&self, f: &dyn Fn(&TExpr) -> bool) -> bool {
        f(self) || self.children().iter().any(|c| c.any(f)) || self.subquery().is_some_and(|s| s.exprs().iter().any(|c| c.any(f)))
    }

    pub fn has_param(&self) -> bool {
        matches!(self.kind, TKind::Param { .. }) || self.children().iter().any(|c| c.has_param()) || self.subquery_exprs().iter().any(|c| c.has_param())
    }

    /// The value inside a runtime guard (a guarded column or parameter is still that column or
    /// parameter for the checks that look at the shape of an expression).
    pub fn unguarded(&self) -> &TExpr {
        match &self.kind {
            TKind::Guard { expr, .. } => expr.unguarded(),
            _ => self,
        }
    }

    /// Whether parameter `index` occurs in this tree (including subqueries).
    pub fn has_param_index(&self, index: usize) -> bool {
        matches!(self.kind, TKind::Param { index: i, .. } if i == index)
            || self.children().iter().any(|c| c.has_param_index(index))
            || self.subquery_exprs().iter().any(|c| c.has_param_index(index))
    }

    /// Whether the value is known only when the statement runs: it reads a row, a parameter or
    /// a subquery (otherwise it is a constant the checker has already evaluated).
    pub fn is_runtime(&self) -> bool {
        self.has_column() || self.has_param() || self.has_subquery()
    }

    pub fn has_subquery(&self) -> bool {
        self.subquery().is_some() || self.children().iter().any(|c| c.has_subquery())
    }

    pub fn has_agg(&self) -> bool {
        matches!(self.kind, TKind::Agg { .. }) || self.children().iter().any(|c| c.has_agg())
    }

    pub fn has_window(&self) -> bool {
        matches!(self.kind, TKind::Window(_)) || self.children().iter().any(|c| c.has_window())
    }

    /// Whether the value depends on the current row.
    pub fn has_column(&self) -> bool {
        matches!(self.kind, TKind::Column { .. } | TKind::Window(_) | TKind::Exists { correlated: true, .. } | TKind::InSubquery { correlated: true, .. } | TKind::Subquery { correlated: true, .. } | TKind::Raw { .. })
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
            (TKind::Guard { how: a, .. }, TKind::Guard { how: b, .. }) => a.check == b.check,
            (TKind::Window(a), TKind::Window(b)) => {
                a.func == b.func
                    && a.frame == b.frame
                    && a.args.len() == b.args.len()
                    && a.partition.len() == b.partition.len()
                    && a.order.len() == b.order.len()
                    && a.order.iter().zip(&b.order).all(|(k, l)| k.desc == l.desc)
            }
            (TKind::Case { scrutinee: a, whens: x, otherwise: o }, TKind::Case { scrutinee: b, whens: y, otherwise: p }) => {
                a.is_some() == b.is_some() && x.len() == y.len() && o.is_some() == p.is_some()
            }
            // subqueries are never treated as equal (conservative for grouping, de-duplication, tautologies)
            (TKind::Exists { .. } | TKind::InSubquery { .. } | TKind::Subquery { .. }, _) => false,
            // raw SQL may be nondeterministic (`random()`)
            (TKind::Raw { .. }, _) => false,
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
                // two integer literals
                _ if op.is_comparison() && matches!((&lhs.kind, &rhs.kind), (TKind::Int(_), TKind::Int(_))) => {
                    let (TKind::Int(a), TKind::Int(b)) = (&lhs.kind, &rhs.kind) else { unreachable!() };
                    Some(compare(*op, i128::from(*a), i128::from(*b)))
                }
                // operands are non-null here, so x == x is always true
                BinOp::Eq | BinOp::Lte | BinOp::Gte if lhs.same(rhs) && lhs.ty.base != crate::types::Base::F64 => Some(true),
                BinOp::Neq | BinOp::Lt | BinOp::Gt if lhs.same(rhs) && lhs.ty.base != crate::types::Base::F64 => Some(false),
                _ => None,
            },
            TKind::Unary { op: UnOp::Not, expr } => expr.always().map(|b| !b),
            TKind::Between { lo, hi, .. } => match (&lo.kind, &hi.kind) {
                (TKind::Int(l), TKind::Int(h)) if l > h => Some(false),
                _ => None,
            },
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

impl TExpr {
    /// Never true, judged also by integer ranges (`.x > 5 && .x < 3`). That relies on stored values
    /// having their declared type, so it only feeds the `contradiction` lint, never an error.
    pub fn never_by_range(&self) -> bool {
        if self.always() == Some(false) {
            return true;
        }
        match &self.kind {
            TKind::Binary { op: BinOp::And, lhs, rhs } => lhs.never_by_range() || rhs.never_by_range() || empty_integer_range(self),
            TKind::Binary { op: BinOp::Or, lhs, rhs } => lhs.never_by_range() && rhs.never_by_range(),
            _ => false,
        }
    }
}

pub(crate) fn compare(op: BinOp, a: i128, b: i128) -> bool {
    match op {
        BinOp::Eq => a == b,
        BinOp::Neq | BinOp::IsNot => a != b,
        BinOp::Is => a == b,
        BinOp::Lt => a < b,
        BinOp::Lte => a <= b,
        BinOp::Gt => a > b,
        _ => a >= b,
    }
}

/// Whether the conjuncts of `e` bound some integer expression to an empty range:
/// `x > 5 && x < 3`, `x == 1 && x == 2`, `x.between(1, 3) && x > 3`. Only integers, whose
/// comparisons are exact and do not depend on a collation.
fn empty_integer_range(e: &TExpr) -> bool {
    fn conjuncts<'a>(e: &'a TExpr, out: &mut Vec<&'a TExpr>) {
        match &e.kind {
            TKind::Binary { op: BinOp::And, lhs, rhs } => {
                conjuncts(lhs, out);
                conjuncts(rhs, out);
            }
            _ => out.push(e),
        }
    }
    let int = |e: &TExpr| match e.kind {
        TKind::Int(v) => Some(i128::from(v)),
        _ => None,
    };
    let mut parts = Vec::new();
    conjuncts(e, &mut parts);
    // (expression, lowest allowed, highest allowed)
    let mut ranges: Vec<(&TExpr, i128, i128)> = Vec::new();
    for p in parts {
        let bound = match &p.kind {
            TKind::Binary { op, lhs, rhs } if lhs.ty.base.is_integer() && op.is_comparison() && *op != BinOp::Neq => match (int(lhs), int(rhs)) {
                (None, Some(v)) => Some((&**lhs, *op, v)),
                // `5 < x` is `x > 5`
                (Some(v), None) => Some((
                    &**rhs,
                    match op {
                        BinOp::Lt => BinOp::Gt,
                        BinOp::Lte => BinOp::Gte,
                        BinOp::Gt => BinOp::Lt,
                        BinOp::Gte => BinOp::Lte,
                        o => *o,
                    },
                    v,
                )),
                _ => None,
            },
            _ => None,
        };
        let (x, lo, hi) = match (bound, &p.kind) {
            (Some((x, op, v)), _) => match op {
                BinOp::Eq => (x, v, v),
                BinOp::Lt => (x, i128::MIN, v - 1),
                BinOp::Lte => (x, i128::MIN, v),
                BinOp::Gt => (x, v + 1, i128::MAX),
                _ => (x, v, i128::MAX),
            },
            (None, TKind::Between { expr, lo, hi }) if expr.ty.base.is_integer() => match (int(lo), int(hi)) {
                (Some(l), Some(h)) => (&**expr, l, h),
                _ => continue,
            },
            _ => continue,
        };
        match ranges.iter_mut().find(|r| r.0.same(x)) {
            Some(r) => {
                r.1 = r.1.max(lo);
                r.2 = r.2.min(hi);
            }
            None => ranges.push((x, lo, hi)),
        }
    }
    ranges.iter().any(|r| r.1 > r.2)
}

fn is_negation_of(a: &TExpr, b: &TExpr) -> bool {
    let neg = |x: &TExpr, y: &TExpr| matches!(&x.kind, TKind::Unary { op: UnOp::Not, expr } if expr.same(y));
    neg(a, b) || neg(b, a)
}

impl Stmt {
    /// Every table (or `let`) the statement reads or writes, including its CTEs' tables.
    pub fn tables(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in &self.ctes {
            out.extend(c.select.tables());
        }
        match &self.kind {
            StmtKind::Select(s) => out.extend(s.tables()),
            StmtKind::Insert(i) => {
                out.push(i.table.clone());
                if let InsertSource::Query(q) = &i.source {
                    out.extend(q.tables());
                }
            }
            StmtKind::Update(u) => out.push(u.table.clone()),
            StmtKind::Delete(d) => out.push(d.table.clone()),
            StmtKind::Ddl(d) => out.push(d.table().to_string()),
        }
        let mut kind = self.kind.clone();
        for e in kind.exprs_mut() {
            e.subquery_tables(&mut out);
        }
        out.sort();
        out.dedup();
        out
    }
}
