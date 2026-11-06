//! Typed IR -> SQLite SQL.
use crate::ast::{BinOp, UnOp};
use crate::ir::*;
use crate::types::Base;
use std::fmt::Write as _;

pub fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub fn quote_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Translates a YQL like pattern (`%`, `_`, `\` escapes) to a case-sensitive SQLite GLOB pattern.
/// SQLite's LIKE is case-insensitive for ASCII, which would differ from the other dialects.
pub fn like_to_glob(p: &str) -> String {
    let mut out = String::new();
    let mut it = p.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('*') => out.push_str("[*]"),
                Some('?') => out.push_str("[?]"),
                Some('[') => out.push_str("[[]"),
                Some(o) => out.push(o),
                None => {}
            },
            '%' => out.push('*'),
            '_' => out.push('?'),
            '*' => out.push_str("[*]"),
            '?' => out.push_str("[?]"),
            '[' => out.push_str("[[]"),
            o => out.push(o),
        }
    }
    out
}

/// Literals and columns: cheap to repeat, so formulas may mention them more than once.
fn is_atom(e: &TExpr) -> bool {
    !needs_parens(e)
        && matches!(
            e.kind,
            TKind::Int(_) | TKind::Float(_) | TKind::Decimal(_) | TKind::Str(_) | TKind::Date(_) | TKind::Time(_) | TKind::DateTime(_) | TKind::Uuid(_) | TKind::Bytes(_) | TKind::Bool(_) | TKind::Null | TKind::Column { .. } | TKind::Param { .. }
        )
}

fn needs_parens(e: &TExpr) -> bool {
    matches!(&e.kind, TKind::Binary { op, .. } if *op != BinOp::Coalesce)
        || matches!(e.kind, TKind::Unary { .. } | TKind::InList { .. } | TKind::InSubquery { .. } | TKind::Between { .. } | TKind::Like { .. } | TKind::StrMatch { .. } | TKind::IsNull { .. })
        || matches!(e.kind, TKind::Int(v) if v < 0)
        || matches!(&e.kind, TKind::Float(f) | TKind::Decimal(f) if f.starts_with('-'))
}

/// Emits an operand, parenthesized whenever it is itself an operation. This is deliberately
/// conservative: SQLite's precedence differs from YQL's (e.g. `||` binds tighter than `*`).
fn operand(e: &TExpr) -> String {
    let s = expr(e);
    if needs_parens(e) { format!("({s})") } else { s }
}

pub fn expr(e: &TExpr) -> String {
    match &e.kind {
        TKind::Int(v) => v.to_string(),
        TKind::Float(f) | TKind::Decimal(f) => f.clone(),
        TKind::Str(s) | TKind::Date(s) | TKind::Time(s) | TKind::DateTime(s) | TKind::Uuid(s) => quote_str(s),
        TKind::Bytes(b) => {
            let mut h = String::from("X'");
            for byte in b {
                let _ = write!(h, "{byte:02X}");
            }
            h.push('\'');
            h
        }
        TKind::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        TKind::Null => "NULL".to_string(),
        TKind::Case { scrutinee, whens, otherwise } => {
            let mut out = String::from("CASE");
            if let Some(x) = scrutinee {
                let _ = write!(out, " {}", operand(x));
            }
            for (w, t) in whens {
                let _ = write!(out, " WHEN {} THEN {}", expr(w), expr(t));
            }
            if let Some(o) = otherwise {
                let _ = write!(out, " ELSE {}", expr(o));
            }
            out.push_str(" END");
            out
        }
        // Inside EXISTS, SQLite ignores DISTINCT when an OFFSET is present, so anything that limits
        // or reshapes the rows is evaluated in a nested select first.
        TKind::Exists { select, .. } if select.distinct || select.limit.is_some() || select.offset.is_some() || !select.compound.is_empty() => {
            format!("EXISTS (SELECT 1 FROM ({}))", select_body(select, false))
        }
        TKind::Exists { select, .. } => format!("EXISTS ({})", select_body(select, false)),
        TKind::InSubquery { expr: x, select, skip_nulls, .. } => {
            let inner = select_body(select, false);
            if *skip_nulls {
                // membership among the non-NULL values, so the result is a plain true/false
                let col = quote_ident(&select.cols[0].name);
                format!("{} IN (SELECT {col} FROM ({inner}) WHERE {col} IS NOT NULL)", operand(x))
            }
            else {
                format!("{} IN ({inner})", operand(x))
            }
        }
        TKind::Column { table, name } if table.is_empty() => quote_ident(name),
        TKind::Column { table, name } => format!("{}.{}", quote_ident(table), quote_ident(name)),
        TKind::Unary { op: UnOp::Neg, expr: x } => format!("-({})", expr(x)),
        TKind::Unary { op: UnOp::Not, expr: x } => format!("NOT {}", operand(x)),
        TKind::Binary { op, lhs, rhs } => binary(*op, lhs, rhs),
        TKind::IsNull { expr: x, negated } => format!("{} IS {}NULL", operand(x), if *negated { "NOT " } else { "" }),
        TKind::StrMatch { kind, expr: x, pat } => str_match(*kind, x, pat),
        TKind::Like { expr: x, pattern } => format!("{} GLOB {}", operand(x), quote_str(&like_to_glob(pattern))),
        // SQLite's one-argument trim only strips spaces; YQL trims all ASCII whitespace
        TKind::Func { func: Func::Trim, args } => format!("trim({}, char(32, 9, 10, 11, 12, 13))", expr(&args[0])),
        TKind::Func { func, args } => func_call(*func, args),
        TKind::Cast { expr: x, to: Base::Bool } => format!("({} <> 0)", operand(x)),
        TKind::Cast { expr: x, to } => {
            let t = match to {
                Base::I32 | Base::I64 => "INTEGER",
                Base::F64 => "REAL",
                Base::Decimal => "NUMERIC",
                Base::Bytes => "BLOB",
                _ => "TEXT",
            };
            format!("CAST({} AS {t})", expr(x))
        }
        TKind::InList { expr: x, items } => format!("{} IN ({})", operand(x), items.iter().map(operand).collect::<Vec<_>>().join(", ")),
        TKind::Between { expr: x, lo, hi } => format!("{} BETWEEN {} AND {}", operand(x), operand(lo), operand(hi)),
        TKind::Truncate { expr: x, len } => format!("substr({}, 1, {len})", expr(x)),
        TKind::Agg { func, arg } => {
            let name = agg_name(*func);
            match arg {
                Some(a) => format!("{name}({})", expr(a)),
                None => format!("{name}(*)"),
            }
        }
        // numbered placeholders, so a parameter used twice is bound once
        TKind::Param { index, .. } => format!("?{}", index + 1),
        TKind::Guard { expr: x, check, msg } => guard(x, *check, msg),
        TKind::Window(w) => {
            let Window { func, args, partition, order } = &**w;
            let list = |xs: &[TExpr]| xs.iter().map(expr).collect::<Vec<_>>().join(", ");
            let call = match func {
                WinFunc::RowNumber => "row_number()".to_string(),
                WinFunc::Rank => "rank()".to_string(),
                WinFunc::DenseRank => "dense_rank()".to_string(),
                WinFunc::PercentRank => "percent_rank()".to_string(),
                WinFunc::CumeDist => "cume_dist()".to_string(),
                WinFunc::Ntile(n) => format!("ntile({n})"),
                WinFunc::Lag(k) | WinFunc::Lead(k) => {
                    let name = if matches!(func, WinFunc::Lag(_)) { "lag" } else { "lead" };
                    match args.as_slice() {
                        [x, d] => format!("{name}({}, {k}, {})", expr(x), expr(d)),
                        _ => format!("{name}({}, {k})", list(args)),
                    }
                }
                WinFunc::FirstValue => format!("first_value({})", list(args)),
                WinFunc::Agg(f) if args.is_empty() => format!("{}(*)", agg_name(*f)),
                WinFunc::Agg(f) => format!("{}({})", agg_name(*f), list(args)),
            };
            let mut spec = Vec::new();
            if !partition.is_empty() {
                spec.push(format!("PARTITION BY {}", list(partition)));
            }
            if !order.is_empty() {
                spec.push(format!("ORDER BY {}", order.iter().map(order_key).collect::<Vec<_>>().join(", ")));
            }
            format!("{call} OVER ({})", spec.join(" "))
        }
    }
}

/// Fails the statement with `yqlc: <msg>`: SQLite has no RAISE outside triggers, but an invalid
/// JSON path is an error that carries the text, and CASE / COALESCE evaluate it only when reached.
fn guard_error(msg: &str) -> String {
    format!("json_extract('{{}}', {})", quote_str(&format!("yqlc: {msg}")))
}

const UUID_GLOB: &str = "[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]";

/// The SQL condition that `v` (a column or parameter, used several times) is valid.
pub fn check_sql(check: Check, v: &str) -> String {
    match check {
        Check::I32 => format!("typeof({v}) = 'integer' AND {v} BETWEEN -2147483648 AND 2147483647"),
        Check::Integer => format!("typeof({v}) = 'integer'"),
        Check::Real => format!("typeof({v}) IN ('real', 'integer')"),
        Check::Numeric => format!("typeof({v}) IN ('integer', 'real')"),
        Check::Bool => format!("typeof({v}) = 'integer' AND {v} IN (0, 1)"),
        Check::Text { max } => {
            let len = max.map(|n| format!(" AND length({v}) <= {n}")).unwrap_or_default();
            format!("typeof({v}) = 'text' AND instr(CAST({v} AS BLOB), x'00') = 0{len}")
        }
        Check::Blob => format!("typeof({v}) = 'blob'"),
        Check::Date => format!("{v} IS date({v})"),
        Check::Time => format!("({v} IS time({v}) OR {v} IS strftime('%H:%M:%f', {v}))"),
        Check::DateTime => format!("({v} IS datetime({v}) OR {v} IS strftime('%Y-%m-%d %H:%M:%f', {v}))"),
        Check::Uuid => format!("typeof({v}) = 'text' AND {v} GLOB '{UUID_GLOB}'"),
        Check::Json => format!("typeof({v}) = 'text' AND json_valid({v})"),
        Check::NotNull => format!("{v} IS NOT NULL"),
    }
}

fn guard(x: &TExpr, check: Check, msg: &str) -> String {
    let err = guard_error(msg);
    if check == Check::NotNull {
        // COALESCE evaluates its second argument only for NULL, and needs the value once
        return format!("coalesce({}, {err})", expr(x));
    }
    let v = operand(x);
    let cond = check_sql(check, &v);
    let cond = if x.ty.nullable { format!("{v} IS NULL OR ({cond})") } else { cond };
    // an integer bound for an `f64` is converted, so arithmetic on it is not integer arithmetic
    let value = if check == Check::Real { format!("CAST({v} AS REAL)") } else { v };
    format!("CASE WHEN {cond} THEN {value} ELSE {err} END")
}

fn agg_name(f: AggFunc) -> &'static str {
    match f {
        AggFunc::Count => "COUNT",
        AggFunc::Sum => "SUM",
        AggFunc::Avg => "AVG",
        AggFunc::Min => "MIN",
        AggFunc::Max => "MAX",
    }
}

fn order_key(k: &OrderKey) -> String {
    let mut key = expr(&k.expr);
    if k.desc {
        key.push_str(" DESC");
    }
    // YQL sorts NULLs last in both directions, on every dialect.
    if k.expr.ty.nullable {
        key.push_str(" NULLS LAST");
    }
    key
}

/// Every double at least this large is a whole number.
const WHOLE_F64: &str = "4503599627370496.0";

fn func_call(func: Func, args: &[TExpr]) -> String {
    let list = || args.iter().map(expr).collect::<Vec<_>>().join(", ");
    match func {
        Func::Lower => format!("lower({})", list()),
        Func::Upper => format!("upper({})", list()),
        Func::Trim => format!("trim({})", list()),
        Func::Length => format!("length({})", list()),
        Func::Abs => format!("abs({})", list()),
        Func::Now => "datetime('now')".to_string(),
        Func::Today => "date('now')".to_string(),
        Func::Extract(c) => format!("CAST(strftime('%{c}', {}) AS INTEGER)", expr(&args[0])),
        Func::DateOf => format!("date({})", list()),
        Func::DateTimeOf => format!("datetime({})", list()),
        Func::TimeOf => format!("time({})", list()),
        // on Unix seconds (milliseconds for DateTime), so whole days are exact (julianday is a float)
        Func::DiffDays if args[0].ty.base == Base::Date => format!(
            "((CAST(strftime('%s', {}) AS INTEGER) - CAST(strftime('%s', {}) AS INTEGER)) / 86400)",
            expr(&args[0]),
            expr(&args[1])
        ),
        Func::DiffDays => {
            let ms = |e: &TExpr| {
                let x = expr(e);
                format!("(CAST(strftime('%s', {x}) AS INTEGER) * 1000 + CAST(substr(strftime('%f', {x}), 4) AS INTEGER))")
            };
            format!("(({} - {}) / 86400000)", ms(&args[0]), ms(&args[1]))
        }
        Func::DateAdd { unit, sub } => {
            let f = if args[0].ty.base == Base::Date { "date" } else { "datetime" };
            let constant = match args[1].kind {
                TKind::Int(n) => if sub { n.checked_neg() } else { Some(n) },
                _ => None,
            };
            let modifier = match constant {
                Some(n) => quote_str(&format!("{n:+} {}", unit.name())),
                None if sub => format!("(-({})) || ' {}'", expr(&args[1]), unit.name()),
                None => format!("({}) || ' {}'", expr(&args[1]), unit.name()),
            };
            format!("{f}({}, {modifier})", expr(&args[0]))
        }
        // plain arithmetic: SQLite's ceil/floor exist only in builds with the math functions
        Func::Ceil | Func::Floor => {
            let (op, cmp) = if func == Func::Ceil { ("+", ">") } else { ("-", "<") };
            let body = |v: &str| format!("CASE WHEN abs({v}) >= {WHOLE_F64} THEN {v} ELSE CAST(CAST({v} AS INTEGER) {op} ({v} {cmp} CAST({v} AS INTEGER)) AS REAL) END");
            // an aggregate or window function must stay in this query, so it is repeated instead
            if is_atom(&args[0]) || args[0].has_agg() || args[0].has_window() {
                format!("({})", body(&operand(&args[0])))
            }
            else {
                // the formula mentions the value several times, so it is bound once
                format!("(SELECT {} FROM (SELECT {} AS v))", body("v"), expr(&args[0]))
            }
        }
        Func::Round(n) => format!("round({}, {n})", expr(&args[0])),
        Func::Greatest => format!("max({})", list()),
        Func::Least => format!("min({})", list()),
        // YQL counts from 0; a negative computed start or length counts as 0 (SQLite would count
        // from the end, or take characters before the start)
        Func::Substr => {
            let start = match args[1].kind {
                TKind::Int(v) => (v + 1).to_string(),
                _ => format!("max({}, 0) + 1", expr(&args[1])),
            };
            let len = match args[2].kind {
                TKind::Int(v) => v.to_string(),
                _ => format!("max({}, 0)", expr(&args[2])),
            };
            format!("substr({}, {start}, {len})", expr(&args[0]))
        }
        // k zero bytes give 2k hex zeros, each pair replaced by the text
        Func::Repeat => format!("replace(hex(zeroblob({})), '00', {})", expr(&args[1]), expr(&args[0])),
        Func::ParseUuid => {
            let x = expr(&args[0]);
            let hex = "[0-9a-f]";
            let pattern = [8, 4, 4, 4, 12].iter().map(|n| hex.repeat(*n)).collect::<Vec<_>>().join("-");
            format!("CASE WHEN lower({x}) GLOB '{pattern}' THEN lower({x}) END")
        }
        Func::ParseJson => {
            let x = expr(&args[0]);
            format!("CASE WHEN json_valid({x}) THEN {x} END")
        }
    }
}

fn binary(op: BinOp, l: &TExpr, r: &TExpr) -> String {
    let (a, b) = (operand(l), operand(r));
    match op {
        BinOp::Coalesce => format!("COALESCE({}, {})", expr(l), expr(r)),
        // floor division: truncate, then step down when the remainder's sign differs from the
        // divisor's. The formula mentions each operand several times, so complex operands are
        // bound once in a scalar subquery; repeating them would make the SQL grow exponentially
        // with nesting.
        BinOp::FloorDiv if !(is_atom(l) && is_atom(r)) && !(l.has_agg() || r.has_agg() || l.has_window() || r.has_window()) => {
            format!("(SELECT x / d - (x % d <> 0 AND (x < 0) <> (d < 0)) FROM (SELECT {} AS x, {} AS d))", expr(l), expr(r))
        }
        BinOp::FloorDiv => match r.kind {
            // positive divisor: only a negative dividend with a remainder rounds differently
            TKind::Int(d) if d > 0 => format!("{a} / {b} - ({a} % {b} <> 0 AND {a} < 0)"),
            _ => format!("{a} / {b} - ({a} % {b} <> 0 AND ({a} < 0) <> ({b} < 0))"),
        },
        // SQLite stores Decimal (NUMERIC) values as INTEGER when they are whole numbers, so
        // dividing two of them would truncate. Force real division.
        BinOp::Div if l.ty.base == Base::Decimal => format!("CAST({a} AS REAL) / {b}"),
        _ => {
            let sym = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Mod => "%",
                BinOp::Concat => "||",
                BinOp::Eq => "=",
                BinOp::Neq => "<>",
                BinOp::Lt => "<",
                BinOp::Lte => "<=",
                BinOp::Gt => ">",
                BinOp::Gte => ">=",
                BinOp::And => "AND",
                BinOp::Or => "OR",
                BinOp::Coalesce | BinOp::FloorDiv => unreachable!("handled above"),
            };
            format!("{a} {sym} {b}")
        }
    }
}

/// Case-sensitive substring tests that never treat the argument as a pattern.
fn str_match(kind: StrMatch, x: &TExpr, pat: &TExpr) -> String {
    let xs = expr(x);
    if let TKind::Str(p) = &pat.kind {
        let n = p.chars().count();
        if n == 0 {
            return "1".to_string();
        }
        let q = quote_str(p);
        return match kind {
            StrMatch::Contains => format!("instr({xs}, {q}) > 0"),
            StrMatch::StartsWith => format!("substr({xs}, 1, {n}) = {q}"),
            StrMatch::EndsWith => format!("substr({xs}, -{n}) = {q}"),
        };
    }
    if !is_atom(pat) && kind != StrMatch::Contains {
        // bind the pattern once instead of repeating it (see floor division)
        let body = match kind {
            StrMatch::StartsWith => "substr(s, 1, length(p)) = p",
            _ => "(length(p) = 0 OR substr(s, -length(p)) = p)",
        };
        return format!("(SELECT {body} FROM (SELECT {xs} AS s, {} AS p))", expr(pat));
    }
    let ps = expr(pat);
    match kind {
        StrMatch::Contains => format!("instr({xs}, {ps}) > 0"),
        StrMatch::StartsWith => format!("substr({xs}, 1, length({ps})) = {ps}"),
        StrMatch::EndsWith => format!("(length({ps}) = 0 OR substr({xs}, -length({ps})) = {ps})"),
    }
}

fn source(f: &From) -> String {
    if f.alias == f.table { quote_ident(&f.table) } else { format!("{} AS {}", quote_ident(&f.table), quote_ident(&f.alias)) }
}

fn conjunction(preds: &[TExpr]) -> String {
    if preds.len() == 1 { expr(&preds[0]) } else { preds.iter().map(operand).collect::<Vec<_>>().join(" AND ") }
}

/// A row count: a literal, or a parameter clamped at 0 (a negative LIMIT means "no limit" in
/// SQLite, which must never happen by accident).
fn count(e: &TExpr) -> String {
    match &e.kind {
        TKind::Int(n) => n.to_string(),
        _ => format!("max({}, 0)", expr(e)),
    }
}

pub fn select(s: &Select) -> String {
    let mut out = select_body(s, false);
    out.push(';');
    out
}

fn columns(cols: &[OutCol]) -> String {
    cols.iter()
        .map(|c| match &c.expr.kind {
            TKind::Column { name, .. } if *name == c.name => expr(&c.expr),
            _ => format!("{} AS {}", expr(&c.expr), quote_ident(&c.name)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Column references without the table name: RETURNING may only name the modified table's
/// columns, unqualified.
fn unqualified(e: &TExpr) -> TExpr {
    let mut e = e.clone();
    fn strip(e: &mut TExpr) {
        if let TKind::Column { table, .. } = &mut e.kind {
            table.clear();
        }
        match &mut e.kind {
            TKind::Unary { expr, .. } | TKind::IsNull { expr, .. } | TKind::Like { expr, .. } | TKind::Cast { expr, .. } | TKind::Truncate { expr, .. } => strip(expr),
            TKind::Binary { lhs, rhs, .. } => {
                strip(lhs);
                strip(rhs);
            }
            TKind::StrMatch { expr, pat, .. } => {
                strip(expr);
                strip(pat);
            }
            TKind::Func { args, .. } => args.iter_mut().for_each(strip),
            TKind::InList { expr, items } => {
                strip(expr);
                items.iter_mut().for_each(strip);
            }
            TKind::Between { expr, lo, hi } => {
                strip(expr);
                strip(lo);
                strip(hi);
            }
            TKind::Agg { arg: Some(a), .. } => strip(a),
            TKind::Window(w) => w.exprs_mut().for_each(strip),
            TKind::Guard { expr, .. } => strip(expr),
            TKind::Case { scrutinee, whens, otherwise } => {
                if let Some(x) = scrutinee {
                    strip(x);
                }
                for (w, t) in whens {
                    strip(w);
                    strip(t);
                }
                if let Some(o) = otherwise {
                    strip(o);
                }
            }
            TKind::InSubquery { expr, .. } => strip(expr),
            _ => {}
        }
    }
    strip(&mut e);
    e
}

fn returning(out: &mut String, cols: &[OutCol]) {
    if !cols.is_empty() {
        let cols: Vec<OutCol> = cols.iter().map(|c| OutCol { expr: unqualified(&c.expr), name: c.name.clone() }).collect();
        let _ = write!(out, " RETURNING {}", columns(&cols));
    }
}

fn sets(sets: &[(String, TExpr)]) -> String {
    sets.iter().map(|(c, e)| format!("{} = {}", quote_ident(c), expr(e))).collect::<Vec<_>>().join(", ")
}

/// `WITH [RECURSIVE] "a" AS (…), "b" AS (…) ` for the `let`s a statement uses.
fn with(ctes: &[Cte]) -> String {
    if ctes.is_empty() {
        return String::new();
    }
    let rec = if ctes.iter().any(|c| c.recursive) { "RECURSIVE " } else { "" };
    let defs: Vec<String> = ctes.iter().map(|c| format!("{} AS ({})", quote_ident(&c.name), select_body(&c.select, false))).collect();
    format!("WITH {rec}{} ", defs.join(", "))
}

/// A whole statement, with the `WITH` clause for its CTEs.
pub fn statement(s: &Stmt) -> String {
    format!("{}{}", with(&s.ctes), stmt(&s.kind))
}

/// One statement of any kind, ending in `;`.
pub fn stmt(k: &StmtKind) -> String {
    let mut out = String::new();
    match k {
        StmtKind::Select(s) => return select(s),
        StmtKind::Insert(i) => {
            let cols = i.cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ");
            let _ = write!(out, "INSERT INTO {} ({cols}) ", quote_ident(&i.table));
            match &i.source {
                InsertSource::Values(rows) => {
                    let rows: Vec<String> = rows.iter().map(|r| format!("({})", r.iter().map(expr).collect::<Vec<_>>().join(", "))).collect();
                    let _ = write!(out, "VALUES {}", rows.join(", "));
                }
                // SQLite needs a WHERE in INSERT … SELECT … ON CONFLICT to parse it unambiguously
                InsertSource::Query(q) => out.push_str(&select_body(q, i.conflict.is_some())),
            }
            if let Some(c) = &i.conflict {
                let target = c.target.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ");
                match &c.action {
                    ConflictAction::Nothing => {
                        let _ = write!(out, " ON CONFLICT ({target}) DO NOTHING");
                    }
                    ConflictAction::Update(s) => {
                        let _ = write!(out, " ON CONFLICT ({target}) DO UPDATE SET {}", sets(s));
                    }
                }
            }
            returning(&mut out, &i.returning);
        }
        StmtKind::Update(u) => {
            let _ = write!(out, "UPDATE {} SET {}", quote_ident(&u.table), sets(&u.sets));
            if !u.wheres.is_empty() {
                let _ = write!(out, " WHERE {}", conjunction(&u.wheres));
            }
            returning(&mut out, &u.returning);
        }
        StmtKind::Delete(d) => {
            let _ = write!(out, "DELETE FROM {}", quote_ident(&d.table));
            if !d.wheres.is_empty() {
                let _ = write!(out, " WHERE {}", conjunction(&d.wheres));
            }
            returning(&mut out, &d.returning);
        }
        StmtKind::Ddl(d) => return ddl(d),
    }
    out.push(';');
    out
}

fn quoted_list(cols: &[String]) -> String {
    cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ")
}

/// A column of `CREATE TABLE` / `ADD COLUMN`. SQLite does not enforce declared types, so the
/// YQL types it would not check are enforced with CHECK constraints.
/// `pk_here`: the column is the whole primary key, declared on the column; `single_pk`: the
/// table's key is this one column (then an `i64` key is `BIGINT`, so it is not a rowid alias).
fn column_sql(c: &ColumnSpec, pk_here: bool, single_pk: bool) -> String {
    let q = quote_ident(&c.name);
    let decl = crate::types::sqlite_decl(&c.ty.base, c.auto, c.pk && single_pk).unwrap_or_default();
    let mut out = format!("{q} {decl}");
    if c.auto {
        // the rowid alias: never NULL, filled in on insert
        out.push_str(" PRIMARY KEY");
    }
    else {
        if !c.ty.nullable {
            out.push_str(" NOT NULL");
        }
        if pk_here {
            out.push_str(" PRIMARY KEY");
        }
    }
    if c.unique {
        out.push_str(" UNIQUE");
    }
    match &c.default {
        Some(DefaultValue::Value(e)) => {
            let _ = write!(out, " DEFAULT {}", expr(e));
        }
        Some(DefaultValue::CurrentTimestamp) => out.push_str(" DEFAULT CURRENT_TIMESTAMP"),
        Some(DefaultValue::CurrentDate) => out.push_str(" DEFAULT CURRENT_DATE"),
        None => {}
    }
    // the storage class: SQLite's type affinity converts what it can but keeps the rest (text in
    // an INTEGER column, a blob in a TEXT one), so every value is checked (the rowid alias is
    // always an integer)
    let storage: &[&str] = match &c.ty.base {
        _ if c.auto => &[],
        Base::I64 => &["integer"],
        Base::F64 => &["real"],
        Base::Decimal => &["integer", "real"],
        Base::Str(_) | Base::Uuid | Base::Json => &["text"],
        Base::Bytes => &["blob"],
        _ => &[],
    };
    if !storage.is_empty() {
        let mut kinds: Vec<String> = storage.iter().map(|k| format!("'{k}'")).collect();
        if c.ty.nullable {
            kinds.push("'null'".into());
        }
        let _ = if kinds.len() == 1 { write!(out, " CHECK (typeof({q}) = {})", kinds[0]) } else { write!(out, " CHECK (typeof({q}) IN ({}))", kinds.join(", ")) };
    }
    match &c.ty.base {
        // SQLite's length() stops at a NUL character, so text must not contain one
        Base::Str(Some(n)) => {
            let _ = write!(out, " CHECK (length({q}) <= {n}) CHECK (instr(CAST({q} AS BLOB), x'00') = 0)");
        }
        Base::Str(None) => {
            let _ = write!(out, " CHECK (instr(CAST({q} AS BLOB), x'00') = 0)");
        }
        Base::Uuid => {
            let _ = write!(out, " CHECK ({q} GLOB '{UUID_GLOB}')");
        }
        Base::Json => {
            let _ = write!(out, " CHECK (json_valid({q}))");
        }
        Base::Bool => {
            let _ = write!(out, " CHECK ({q} IN (0, 1))");
        }
        // the canonical text format, so date functions on the column never give NULL; the check
        // starts with `{q} IS date({q})`, which introspection recognizes
        Base::Date => {
            let _ = write!(out, " CHECK ({q} IS date({q}))");
        }
        Base::DateTime => {
            let _ = write!(out, " CHECK ({q} IS datetime({q}) OR {q} IS strftime('%Y-%m-%d %H:%M:%f', {q}))");
        }
        Base::Time => {
            let _ = write!(out, " CHECK ({q} IS time({q}) OR {q} IS strftime('%H:%M:%f', {q}))");
        }
        _ => {}
    }
    if let Some(r) = &c.refs {
        let _ = write!(out, " REFERENCES {} ({})", quote_ident(&r.table), quote_ident(&r.column));
        if let Some(a) = r.on_delete {
            let _ = write!(out, " ON DELETE {}", a.sql());
        }
        if let Some(a) = r.on_update {
            let _ = write!(out, " ON UPDATE {}", a.sql());
        }
    }
    out
}

fn create_index(name: &str, table: &str, cols: &[String]) -> String {
    format!("CREATE INDEX {} ON {} ({});", quote_ident(name), quote_ident(table), quoted_list(cols))
}

/// A schema change; `create table` with `@index(...)` is several statements.
fn ddl(d: &Ddl) -> String {
    match d {
        Ddl::CreateTable(t) => {
            let single = t.columns.iter().filter(|c| c.pk).count() == 1;
            let mut lines: Vec<String> = t.columns.iter().map(|c| column_sql(c, c.pk && t.pk.is_empty(), single)).collect();
            if !t.pk.is_empty() {
                lines.push(format!("PRIMARY KEY ({})", quoted_list(&t.pk)));
            }
            lines.extend(t.uniques.iter().map(|u| format!("UNIQUE ({})", quoted_list(u))));
            let mut out = format!("CREATE TABLE {} (\n  {}\n);", quote_ident(&t.name), lines.join(",\n  "));
            for (name, cols) in &t.indexes {
                let _ = write!(out, "\n{}", create_index(name, &t.name, cols));
            }
            out
        }
        Ddl::AddColumn { table, col } => format!("ALTER TABLE {} ADD COLUMN {};", quote_ident(table), column_sql(col, false, false)),
        Ddl::RenameColumn { table, from, to } => format!("ALTER TABLE {} RENAME COLUMN {} TO {};", quote_ident(table), quote_ident(from), quote_ident(to)),
        Ddl::DropColumn { table, column } => format!("ALTER TABLE {} DROP COLUMN {};", quote_ident(table), quote_ident(column)),
        Ddl::AddIndex { table, name, cols } => create_index(name, table, cols),
        Ddl::Drop { table } => format!("DROP TABLE {};", quote_ident(table)),
        // SQLite has no TRUNCATE; a DELETE without WHERE empties the table just as fast
        Ddl::Truncate { table } => format!("DELETE FROM {};", quote_ident(table)),
    }
}

/// The SQL counting the rows a write would touch, if it has a filter-shaped source.
pub fn impact_count(s: &Stmt) -> Option<(String, String)> {
    let with = with(&s.ctes);
    let k = &s.kind;
    let filtered = |table: &str, wheres: &[TExpr]| {
        let mut q = format!("{with}SELECT COUNT(*) FROM {}", quote_ident(table));
        if !wheres.is_empty() {
            let _ = write!(q, " WHERE {}", conjunction(wheres));
        }
        (q, format!("SELECT COUNT(*) FROM {}", quote_ident(table)))
    };
    match k {
        StmtKind::Update(u) => Some(filtered(&u.table, &u.wheres)),
        StmtKind::Delete(d) => Some(filtered(&d.table, &d.wheres)),
        StmtKind::Insert(Insert { table, source: InsertSource::Query(q), .. }) => {
            Some((format!("{with}SELECT COUNT(*) FROM ({})", select_body(q, false)), format!("SELECT COUNT(*) FROM {}", quote_ident(table))))
        }
        StmtKind::Ddl(Ddl::Drop { table } | Ddl::Truncate { table }) => Some(filtered(table, &[])),
        _ => None,
    }
}

fn select_body(s: &Select, force_where: bool) -> String {
    select_body_with(s, force_where, None)
}

/// The full SELECT: its core, compound parts, then ordering and limits for the whole.
/// `cols_override` replaces the output columns (e.g. `1` inside EXISTS).
fn select_body_with(s: &Select, force_where: bool, cols_override: Option<&str>) -> String {
    let last = s.compound.is_empty();
    let mut out = select_core(s, force_where && last, cols_override);
    let n = s.compound.len();
    for (i, (op, part)) in s.compound.iter().enumerate() {
        let _ = write!(out, " {} {}", op.sql(), select_core(part, force_where && i + 1 == n, cols_override));
    }
    select_tail(s, &mut out);
    out
}

fn select_core(s: &Select, force_where: bool, cols_override: Option<&str>) -> String {
    let mut out = String::from("SELECT ");
    if s.distinct {
        out.push_str("DISTINCT ");
    }
    match cols_override {
        Some(c) => out.push_str(c),
        None => out.push_str(&columns(&s.cols)),
    }
    let _ = write!(out, " FROM {}", source(&s.from));
    for j in &s.joins {
        let kw = match j.kind {
            JoinKind::Inner => "JOIN",
            JoinKind::Left => "LEFT JOIN",
            JoinKind::Right => "RIGHT JOIN",
            JoinKind::Full => "FULL JOIN",
            JoinKind::Cross => "CROSS JOIN",
        };
        let _ = write!(out, " {kw} {}", source(&j.source));
        if let Some(on) = &j.on {
            let _ = write!(out, " ON {}", expr(on));
        }
    }
    if !s.wheres.is_empty() {
        let _ = write!(out, " WHERE {}", conjunction(&s.wheres));
    }
    else if force_where {
        out.push_str(" WHERE 1");
    }
    if !s.group_by.is_empty() {
        let _ = write!(out, " GROUP BY {}", s.group_by.iter().map(expr).collect::<Vec<_>>().join(", "));
    }
    if !s.having.is_empty() {
        let _ = write!(out, " HAVING {}", conjunction(&s.having));
    }
    out
}

fn select_tail(s: &Select, out: &mut String) {
    if !s.order.is_empty() {
        let keys: Vec<String> = s
            .order
            .iter()
            .map(order_key)
            .collect();
        let _ = write!(out, " ORDER BY {}", keys.join(", "));
    }
    match (&s.limit, &s.offset) {
        (Some(l), Some(o)) => {
            let _ = write!(out, " LIMIT {} OFFSET {}", count(l), count(o));
        }
        (Some(l), None) => {
            let _ = write!(out, " LIMIT {}", count(l));
        }
        (None, Some(o)) => {
            let _ = write!(out, " LIMIT -1 OFFSET {}", count(o));
        }
        (None, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_translation() {
        assert_eq!(like_to_glob("Love%"), "Love*");
        assert_eq!(like_to_glob("a_c"), "a?c");
        assert_eq!(like_to_glob("100\\%"), "100%");
        assert_eq!(like_to_glob("what?*["), "what[?][*][[]");
        assert_eq!(like_to_glob("a\\_b\\\\"), "a_b\\");
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_ident("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(quote_str("it's"), "'it''s'");
    }
}
