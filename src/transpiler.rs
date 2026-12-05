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

/// The collation a guarded column must state explicitly where SQLite would use the column's own:
/// a CASE has none. (A CAST keeps the collation of what it converts.)
fn coll_of(e: &TExpr) -> Option<&str> {
    match &e.kind {
        TKind::Guard { how, .. } => how.collate.as_deref(),
        TKind::Cast { expr, .. } => coll_of(expr),
        _ => None,
    }
}

/// Whether SQLite takes a collation from `e` when it is the left operand of a comparison.
fn colish(e: &TExpr) -> bool {
    matches!(e.kind, TKind::Column { .. }) || coll_of(e).is_some()
}

/// `e` where SQLite uses the collation of a column: as a comparison operand, a sort, group or
/// partition key, an output column, or the argument of `min` / `max`. A guarded column states its
/// collation there, so it compares exactly like the bare column.
fn direct(e: &TExpr) -> String {
    match coll_of(e) {
        Some(c) => format!("{} COLLATE {c}", expr(e)),
        None => expr(e),
    }
}

fn direct_operand(e: &TExpr) -> String {
    match coll_of(e) {
        Some(c) => format!("{} COLLATE {c}", operand(e)),
        None => operand(e),
    }
}

/// The right operand of a comparison whose left operand is `l`. An explicit COLLATE would win over
/// the left column's own collation, which a bare column on the right never does.
fn compared(l: &TExpr, r: &TExpr) -> String {
    if colish(l) { operand(r) } else { direct_operand(r) }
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
                let _ = write!(out, " {}", direct_operand(x));
            }
            for (w, t) in whens {
                let w = match scrutinee {
                    Some(x) => compared(x, w),
                    None => expr(w),
                };
                let _ = write!(out, " WHEN {w} THEN {}", expr(t));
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
        TKind::Raw { parts, args } => {
            let mut out = String::from("(");
            for (i, p) in parts.iter().enumerate() {
                out.push_str(p);
                if let Some(a) = args.get(i) {
                    let _ = write!(out, "({})", expr(a));
                }
            }
            out.push(')');
            out
        }
        // the value carries no collation: SQLite compares it as BINARY whatever the column's
        TKind::Subquery { select, .. } => format!("({})", select_body(select, false)),
        TKind::InSubquery { expr: x, select, skip_nulls, .. } => {
            // with a column on the left, its collation decides, as for a bare subquery column
            let mut select = select.clone();
            if colish(x)
                && let Some(c) = select.cols.first_mut()
                && let TKind::Guard { how, .. } = &mut c.expr.kind
            {
                how.collate = None;
            }
            let inner = select_body(&select, false);
            if *skip_nulls {
                // membership among the non-NULL values, so the result is a plain true/false
                let col = quote_ident(&select.cols[0].name);
                format!("{} IN (SELECT {col} FROM ({inner}) WHERE {col} IS NOT NULL)", direct_operand(x))
            }
            else {
                format!("{} IN ({inner})", direct_operand(x))
            }
        }
        TKind::Column { table, name } if table.is_empty() => quote_ident(name),
        TKind::Column { table, name } => format!("{}.{}", quote_ident(table), quote_ident(name)),
        // proven to stay in range: no check, and inner links need none either
        TKind::Unary { op: UnOp::Neg, .. } | TKind::Binary { op: BinOp::Add | BinOp::Sub | BinOp::Mul, .. } if e.fits && e.ty.base.is_integer() => arith_raw(e),
        TKind::Unary { op: UnOp::Neg, .. } | TKind::Binary { op: BinOp::Add | BinOp::Sub | BinOp::Mul, .. } if chain(e) => arith_root(e),
        TKind::Binary { op: BinOp::Div | BinOp::FloorDiv, lhs, rhs } if e.ty.base.is_integer() && e.is_runtime() && !e.fits => {
            // i64::MIN / -1 overflows
            checked_int(e, &binary(if matches!(e.kind, TKind::Binary { op: BinOp::Div, .. }) { BinOp::Div } else { BinOp::FloorDiv }, lhs, rhs))
        }
        TKind::Unary { op: UnOp::Neg, expr: x } => format!("-({})", expr(x)),
        TKind::Unary { op: UnOp::Not, expr: x } => format!("NOT {}", operand(x)),
        TKind::Binary { op, lhs, rhs } => binary(*op, lhs, rhs),
        TKind::IsNull { expr: x, negated } => format!("{} IS {}NULL", operand(x), if *negated { "NOT " } else { "" }),
        TKind::StrMatch { kind, expr: x, pat } => str_match(*kind, x, pat),
        TKind::Like { expr: x, pattern } => glob(x, &like_to_glob(pattern)),
        // SQLite's one-argument trim only strips spaces; YQL trims all ASCII whitespace
        TKind::Func { func: Func::Trim, args } => format!("trim({}, char(32, 9, 10, 11, 12, 13))", expr(&args[0])),
        TKind::Func { func, args } => func_call(*func, args),
        TKind::Cast { expr: x, to: Base::Bool } => format!("({} <> 0)", operand(x)),
        // a number outside the i64 range would be clamped
        TKind::Cast { expr: x, to: Base::I64 | Base::I32 } if matches!(x.ty.base, Base::F64 | Base::Decimal) => {
            let range = "v >= -9223372036854775808.0 AND v < 9223372036854775808.0";
            let null = if x.ty.nullable { "v IS NULL OR " } else { "" };
            bind_check(x, |v| {
                let cond = format!("{null}({})", range.replace('v', v));
                format!("CASE WHEN {cond} THEN CAST({v} AS INTEGER) ELSE {} END", guard_error("a number outside the range of i64"))
            })
        }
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
        TKind::InList { expr: x, items } => format!("{} IN ({})", direct_operand(x), items.iter().map(operand).collect::<Vec<_>>().join(", ")),
        TKind::Between { expr: x, lo, hi } => format!("{} BETWEEN {} AND {}", direct_operand(x), compared(x, lo), compared(x, hi)),
        TKind::Truncate { expr: x, len } => format!("substr({}, 1, {len})", expr(x)),
        TKind::Agg { func, arg } => {
            let name = agg_name(*func);
            let s = match arg {
                Some(a) if func.is_distinct() => format!("{name}(DISTINCT {})", direct(a)),
                Some(a) => format!("{name}({})", direct(a)),
                None => format!("{name}(*)"),
            };
            // a sum of +inf and -inf is NaN, which SQLite turns into NULL
            if *func == AggFunc::Sum && e.ty.base == Base::F64 && !e.ty.nullable { format!("coalesce({s}, {})", guard_error("arithmetic gave no number (NaN)")) } else { s }
        }
        // numbered placeholders, so a parameter used twice is bound once
        TKind::Param { index, .. } => format!("?{}", index + 1),
        TKind::Guard { expr: x, how } => guard(x, &how.check, &how.msg),
        TKind::Window(w) => {
            let Window { func, args, partition, order, frame } = &**w;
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
                WinFunc::Agg(f) => format!("{}({})", agg_name(*f), args.iter().map(direct).collect::<Vec<_>>().join(", ")),
            };
            let mut spec = Vec::new();
            if !partition.is_empty() {
                spec.push(format!("PARTITION BY {}", partition.iter().map(direct).collect::<Vec<_>>().join(", ")));
            }
            if !order.is_empty() {
                spec.push(format!("ORDER BY {}", order.iter().map(order_key).collect::<Vec<_>>().join(", ")));
            }
            if let Some((before, after)) = frame {
                let bound = |n: &Option<u64>, side: &str| match n {
                    None => format!("UNBOUNDED {side}"),
                    Some(0) => "CURRENT ROW".to_string(),
                    Some(n) => format!("{n} {side}"),
                };
                spec.push(format!("ROWS BETWEEN {} AND {}", bound(before, "PRECEDING"), bound(after, "FOLLOWING")));
            }
            format!("{call} OVER ({})", spec.join(" "))
        }
    }
}

/// The top of a chain of `+ - *` and negation on integers or `f64` (with a column or parameter in
/// it): SQLite turns an integer overflow into a real number and NaN into NULL, and both carry
/// through the chain, so checking its result checks every step.
fn chain(e: &TExpr) -> bool {
    (e.ty.base.is_integer() || (e.ty.base == Base::F64 && !e.ty.nullable)) && e.is_runtime()
}

fn in_chain(e: &TExpr) -> bool {
    matches!(e.kind, TKind::Unary { op: UnOp::Neg, .. } | TKind::Binary { op: BinOp::Add | BinOp::Sub | BinOp::Mul, .. })
}

/// A chain without its checks: inner links are emitted plainly.
fn arith_raw(e: &TExpr) -> String {
    let link = |x: &TExpr| if in_chain(x) && x.ty.base == e.ty.base { format!("({})", arith_raw(x)) } else { operand(x) };
    match &e.kind {
        TKind::Unary { op: UnOp::Neg, expr: x } => format!("-({})", if in_chain(x) && x.ty.base == e.ty.base { arith_raw(x) } else { expr(x) }),
        TKind::Binary { op, lhs, rhs } => {
            let sym = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                _ => "*",
            };
            format!("{} {sym} {}", link(lhs), link(rhs))
        }
        _ => expr(e),
    }
}

fn arith_root(e: &TExpr) -> String {
    let raw = arith_raw(e);
    if e.ty.base == Base::F64 {
        return format!("coalesce({raw}, {})", guard_error("arithmetic gave no number (NaN)"));
    }
    checked_int(e, &raw)
}

/// `sql`, the value of the integer expression `e`, checked to be an integer (in the i32 range).
fn checked_int(e: &TExpr, sql: &str) -> String {
    let (check, msg) = if e.ty.base == Base::I32 { (Check::I32, "integer overflow (i32)") } else { (Check::Integer, "integer overflow") };
    let null = if e.ty.nullable { "v IS NULL OR " } else { "" };
    let case = |v: &str| format!("CASE WHEN {}({}) THEN {v} ELSE {} END", null.replace('v', v), check_sql(&check, v), guard_error(msg));
    if sql.len() <= 120 && !e.has_agg() && !e.has_window() && !sql.contains("SELECT") {
        // short: repeated, which keeps it readable
        case(&format!("({sql})"))
    }
    else if e.has_agg() || e.has_window() {
        // an aggregate or window function must stay in its query
        case(&format!("({sql})"))
    }
    else {
        format!("(SELECT {} FROM (SELECT {sql} AS v))", case("v"))
    }
}

/// Checks a value with `body(v)`, binding it once unless it is a column or parameter.
fn bind_check(x: &TExpr, body: impl Fn(&str) -> String) -> String {
    if is_atom(x) || x.has_agg() || x.has_window() { body(&operand(x)) } else { format!("(SELECT {} FROM (SELECT {} AS v))", body("v"), expr(x)) }
}

/// Fails the statement with `yqlc: <msg>`: SQLite has no RAISE outside triggers, but an invalid
/// JSON path is an error that carries the text, and CASE / COALESCE evaluate it only when reached.
fn guard_error(msg: &str) -> String {
    format!("json_extract('{{}}', {})", quote_str(&format!("yqlc: {msg}")))
}

/// Four digits and a dash: years 0000-9999.
pub const YEAR_GLOB: &str = "[0-9][0-9][0-9][0-9]-*";

pub const UUID_GLOB: &str = "[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]";

/// The SQL condition that `v` (a column or parameter, used several times) is valid.
pub fn check_sql(check: &Check, v: &str) -> String {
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
        // text (date(NULL) IS NULL), a year 0000-9999 (SQLite also writes negative years), the
        // canonical form (a zero fraction is not written)
        Check::Date => format!("typeof({v}) = 'text' AND {v} GLOB '{YEAR_GLOB}' AND {v} IS date({v})"),
        Check::Time => format!("typeof({v}) = 'text' AND ({v} IS time({v}) OR ({v} IS strftime('%H:%M:%f', {v}) AND {v} NOT GLOB '*.000'))"),
        Check::DateTime => format!(
            "typeof({v}) = 'text' AND {v} GLOB '{YEAR_GLOB}' AND ({v} IS datetime({v}) OR ({v} IS strftime('%Y-%m-%d %H:%M:%f', {v}) AND {v} NOT GLOB '*.000'))"
        ),
        // GLOB and json_valid stop at a NUL character
        Check::Uuid => format!("typeof({v}) = 'text' AND instr(CAST({v} AS BLOB), x'00') = 0 AND {v} GLOB '{UUID_GLOB}'"),
        // a JSON number in a column with numeric affinity is stored as a number
        Check::Json => format!("typeof({v}) IN ('text', 'integer', 'real') AND instr(CAST({v} AS BLOB), x'00') = 0 AND json_valid({v})"),
        Check::Enum(m) => format!("typeof({v}) = 'text' AND {v} IN ({})", m.iter().map(|s| quote_str(s)).collect::<Vec<_>>().join(", ")),
        Check::NotNull => format!("{v} IS NOT NULL"),
    }
}

fn guard(x: &TExpr, check: &Check, msg: &str) -> String {
    let err = guard_error(msg);
    if *check == Check::NotNull {
        // COALESCE evaluates its second argument only for NULL, and needs the value once
        return format!("coalesce({}, {err})", expr(x));
    }
    let case = |v: &str| {
        let cond = check_sql(check, v);
        let cond = if x.ty.nullable { format!("{v} IS NULL OR ({cond})") } else { cond };
        // an integer bound for an `f64` is converted, so arithmetic on it is not integer
        // arithmetic; a JSON number stored as a number is read as its text
        let value = match check {
            Check::Real => format!("CAST({v} AS REAL)"),
            Check::Json => format!("CAST({v} AS TEXT)"),
            _ => v.to_string(),
        };
        format!("CASE WHEN {cond} THEN {value} ELSE {err} END")
    };
    if is_atom(x) || x.has_agg() || x.has_window() {
        // (an aggregate or window function must stay in its query: repeated)
        case(&operand(x))
    }
    else {
        // the check mentions the value several times: bound once
        format!("(SELECT {} FROM (SELECT {} AS v))", case("v"), expr(x))
    }
}

fn agg_name(f: AggFunc) -> &'static str {
    match f {
        AggFunc::Count | AggFunc::CountDistinct => "COUNT",
        AggFunc::Sum | AggFunc::SumDistinct => "SUM",
        AggFunc::Avg | AggFunc::AvgDistinct => "AVG",
        AggFunc::Min => "MIN",
        AggFunc::Max => "MAX",
    }
}

/// A sort or group key. SQLite reads an integer literal there as a column position, which a
/// merged `let` column could produce (`1 as k`), so it is written as an expression.
fn key(e: &TExpr) -> String {
    match e.kind {
        TKind::Int(v) => format!("CAST({v} AS INTEGER)"),
        _ => direct(e),
    }
}

fn order_key(k: &OrderKey) -> String {
    let mut key = key(&k.expr);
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
        Func::Replace => format!("replace({})", list()),
        Func::Find => format!("(NULLIF(instr({}), 0) - 1)", list()),
        Func::Format => format!("strftime({}, {})", expr(&args[1]), expr(&args[0])),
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
        Func::DiffSeconds => {
            let ms = |e: &TExpr| {
                let x = expr(e);
                format!("(CAST(strftime('%s', {x}) AS INTEGER) * 1000 + CAST(substr(strftime('%f', {x}), 4) AS INTEGER))")
            };
            format!("(({} - {}) / 1000)", ms(&args[0]), ms(&args[1]))
        }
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
        Func::ParseInt | Func::ParseReal | Func::ParseDecimal => {
            // JSON number syntax (no `+`, leading zeros, hex, `Infinity` or trailing text;
            // whitespace around it is allowed): SQLite's CAST alone turns any text into a number.
            // CASE runs its tests in order, so `json_type` only sees valid JSON. An integer must
            // also survive the round trip through text, which rejects ones outside i64 (CAST
            // would clamp them). `v` is the text (a column the database does not type may hold
            // the number as a number).
            let case = |v: &str| {
                let valid = format!("instr(CAST({v} AS BLOB), x'00') = 0 AND json_valid({v})");
                match func {
                    Func::ParseInt => {
                        let t = format!("trim({v}, ' ' || char(9, 10, 13))");
                        format!("CASE WHEN {valid} THEN CASE WHEN json_type({v}) = 'integer' AND (CAST(CAST({v} AS INTEGER) AS TEXT) = {t} OR {t} = '-0') THEN CAST({v} AS INTEGER) END END")
                    }
                    // a number too large for a double (`1e400`) reads as infinity: not a number
                    Func::ParseReal => format!("CASE WHEN {valid} THEN CASE WHEN json_type({v}) IN ('integer', 'real') AND abs(CAST({v} AS REAL)) <= 1.7976931348623157e308 THEN CAST({v} AS REAL) END END"),
                    _ => format!("CASE WHEN {valid} THEN CASE WHEN json_type({v}) IN ('integer', 'real') AND abs(CAST({v} AS REAL)) <= 1.7976931348623157e308 THEN CAST({v} AS NUMERIC) END END"),
                }
            };
            let x = &args[0];
            if x.has_agg() || x.has_window() {
                // (an aggregate or window function must stay in its query: repeated)
                case(&format!("CAST({} AS TEXT)", operand(x)))
            }
            else {
                format!("(SELECT {} FROM (SELECT CAST({} AS TEXT) AS v))", case("v"), expr(x))
            }
        }
        Func::ParseJson => {
            let x = expr(&args[0]);
            format!("CASE WHEN json_valid({x}) THEN {x} END")
        }
    }
}

fn binary(op: BinOp, l: &TExpr, r: &TExpr) -> String {
    let (a, b) = if op.is_comparison() || matches!(op, BinOp::Is | BinOp::IsNot) { (direct_operand(l), compared(l, r)) } else { (operand(l), operand(r)) };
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
        _ => format!("{a} {} {b}", op_sql(op)),
    }
}

fn op_sql(op: BinOp) -> &'static str {
    match op {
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
        BinOp::Is => "IS",
        BinOp::IsNot => "IS NOT",
        BinOp::Coalesce | BinOp::FloorDiv => unreachable!("not a plain SQL operator"),
    }
}

/// Whether `d op r` is false, for literals `d` and `r` (the default of a `??` and the value it is
/// compared with): then `(x ?? d) op r` holds only where `x` is not NULL. Text must differ under
/// every collation (BINARY, NOCASE, RTRIM).
pub fn default_never_matches(op: BinOp, d: &TExpr, r: &TExpr) -> bool {
    match (&d.kind, &r.kind) {
        (TKind::Int(x), TKind::Int(y)) => !crate::ir::compare(op, i128::from(*x), i128::from(*y)),
        (TKind::Bool(x), TKind::Bool(y)) => !crate::ir::compare(op, i128::from(*x), i128::from(*y)),
        (TKind::Str(x) | TKind::Date(x) | TKind::Time(x) | TKind::DateTime(x) | TKind::Uuid(x), TKind::Str(y) | TKind::Date(y) | TKind::Time(y) | TKind::DateTime(y) | TKind::Uuid(y)) => {
            op == BinOp::Eq && !x.trim_end_matches(' ').eq_ignore_ascii_case(y.trim_end_matches(' '))
        }
        _ => false,
    }
}

/// For `l op r` that SQLite cannot answer with an index on the column inside `l`: a condition on
/// the bare column that every row the comparison keeps also satisfies, which SQLite can search an
/// index for. The comparison is still evaluated (`P AND l op r`), so the result, and every check
/// a guard makes on the rows it keeps, are unchanged; since P is implied by the comparison, P AND
/// the comparison is the comparison under SQL's three-valued logic too.
///
/// - `guarded column op r`: a valid value is the stored value itself, compared the same way (the
///   guard states the column's own collation), so `column op r` holds whenever the guarded
///   comparison does.
/// - `(column ?? d) op r` on integers (and `==` on text, which is never weaker under the column's
///   collation than under BINARY): if the comparison holds, either the column is NULL and `d op r`,
///   or `column op r`. When `d op r` is known to be false (literals), that is `column op r`;
///   otherwise `(column op r OR column IS NULL)`, which SQLite answers with two index searches.
pub fn index_prefilter(op: BinOp, l: &TExpr, r: &TExpr) -> Option<String> {
    // `r` may read other tables (a join, or the outer row of a correlated subquery): for each
    // row of those, it is a constant SQLite can search the column's index for
    // Text compares under a collation, which SQLite takes from the operands: P has the bare column
    // on the left, so a column in `r` (or a swapped comparison) could make P compare differently
    // from the test. Text therefore gets a prefilter only against a value that reads no column;
    // then both compare under the column's collation (or BINARY, which implies it for `==`).
    let text = crate::optimizer::stored_as_text(&l.unguarded().ty.base) || matches!(&l.kind, TKind::Binary { op: BinOp::Coalesce, lhs, .. } if crate::optimizer::stored_as_text(&lhs.ty.base));
    let other = |e: &TExpr, alias: &str| !crate::optimizer::mentions(e, alias) && !e.has_agg() && !e.has_window() && !matches!(e.kind, TKind::Raw { .. }) && !(text && e.has_column());
    if !matches!(op, BinOp::Eq | BinOp::Lt | BinOp::Lte | BinOp::Gt | BinOp::Gte) {
        return None;
    }
    let sym = op_sql(op);
    match &l.kind {
        TKind::Guard { expr: c, how } if how.collate.is_some() && !how.loud && matches!(&c.kind, TKind::Column { table, .. } if other(r, table)) => Some(format!("{} {sym} {}", operand(c), operand(r))),
        TKind::Binary { op: BinOp::Coalesce, lhs, rhs: d } if !is_loud(lhs) && matches!(&lhs.unguarded().kind, TKind::Column { table, .. } if other(r, table)) && !d.has_column() && !d.has_agg() && !d.has_window() => {
            let c = operand(lhs.unguarded());
            let base = &lhs.ty.base;
            let text = matches!(base, Base::Str(_) | Base::Date | Base::Time | Base::DateTime | Base::Uuid);
            if !(base.is_integer() || *base == Base::Bool || (text && op == BinOp::Eq)) {
                return None;
            }
            let never = default_never_matches(op, d, r);
            let rs = operand(r);
            Some(if never { format!("{c} {sym} {rs}") } else { format!("({c} {sym} {rs} OR {c} IS NULL)") })
        }
        _ => None,
    }
}

/// Case-sensitive substring tests that never treat the argument as a pattern.
/// `x.like(p)` for a pattern known only at run time: `p` is converted to the GLOB pattern that
/// `like_to_glob` would produce (`\\`, `\%`, `\_` first become markers that cannot occur in
/// text, which has no NUL; then GLOB's own wildcards are bracketed). A `\` left after the
/// escapes were taken out is an invalid escape, and fails the statement.
fn like_dynamic(x: &TExpr, pat: &TExpr) -> String {
    const MARK: [(&str, &str); 3] = [("'\\\\'", "'!'||char(0)||'1'"), ("'\\%'", "'!'||char(0)||'2'"), ("'\\_'", "'!'||char(0)||'3'")];
    let mut escaped = expr(pat);
    for (from, to) in MARK {
        escaped = format!("replace({escaped}, {from}, {to})");
    }
    let mut glob = "p".to_string();
    for (from, to) in [("'['", "'[[]'"), ("'*'", "'[*]'"), ("'?'", "'[?]'"), ("'%'", "'*'"), ("'_'", "'?'")] {
        glob = format!("replace({glob}, {from}, {to})");
    }
    for ((_, mark), back) in MARK.iter().zip(["'\\'", "'%'", "'_'"]) {
        glob = format!("replace({glob}, {mark}, {back})");
    }
    let err = guard_error("invalid like pattern: `\\` must be followed by `%`, `_` or `\\`");
    format!("{} GLOB (SELECT CASE WHEN instr(p, '\\') = 0 THEN {glob} ELSE {err} END FROM (SELECT {escaped} AS p))", operand(x))
}

/// A guard under `#guards loud;`: its value is only ever read through the check.
fn is_loud(e: &TExpr) -> bool {
    matches!(&e.kind, TKind::Guard { how, .. } if how.loud)
}

/// The bare column inside a guard that states the column's collation: a valid value is the stored
/// value itself, compared the same way, so a test on the bare column keeps every row the test on
/// the guarded value keeps, and SQLite can search an index for it (see `index_prefilter`).
fn guarded_column(x: &TExpr) -> Option<String> {
    match &x.kind {
        TKind::Guard { expr: c, how } if how.collate.is_some() && !how.loud && matches!(c.kind, TKind::Column { .. }) => Some(operand(c)),
        _ => None,
    }
}

fn glob(x: &TExpr, pattern: &str) -> String {
    format!("{} GLOB {}", operand(x), quote_str(pattern))
}

/// The GLOB pattern of `.starts_with("literal")`, which SQLite can search an index for.
fn prefix_glob(p: &str) -> String {
    format!("{}*", like_to_glob(&p.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")))
}

/// A filter condition (WHERE, ON, HAVING). Wherever a false result only drops the row (through
/// `AND` and `OR`, which are monotone), a test SQLite cannot search an index for gets a
/// `prefilter` on the bare column in front. A row the prefilter drops is one the test would have
/// rejected, or one with an invalid stored value whose guard would have failed the statement;
/// dropping that row reads nothing from it. Elsewhere (outputs, under `NOT`) a prefilter could
/// turn such a failure into a value computed from invalid data, so there are none.
fn cond(e: &TExpr) -> String {
    match &e.kind {
        TKind::Binary { op: op @ (BinOp::And | BinOp::Or), lhs, rhs } => format!("{} {} {}", cond_operand(lhs), op_sql(*op), cond_operand(rhs)),
        _ => match prefilter(e) {
            Some(p) => format!("{p} AND {}", operand(e)),
            None => expr(e),
        },
    }
}

fn cond_operand(e: &TExpr) -> String {
    let s = cond(e);
    if needs_parens(e) || prefilter(e).is_some() { format!("({s})") } else { s }
}

/// A test on the bare column that every row passing `e` also passes (see `cond`).
pub fn prefilter(e: &TExpr) -> Option<String> {
    match &e.kind {
        TKind::Binary { op, lhs, rhs } if op.is_comparison() => index_prefilter(*op, lhs, rhs).or_else(|| index_prefilter(op.flipped(), rhs, lhs)),
        // a guarded column is NULL exactly when the column is
        TKind::IsNull { expr: x, negated: false } if matches!(&x.kind, TKind::Guard { expr: c, how } if !how.loud && matches!(c.kind, TKind::Column { .. })) => Some(format!("{} IS NULL", operand(x.unguarded()))),
        TKind::InList { expr: x, items } if !items.iter().any(|i| i.has_column() || i.has_agg() || i.has_window()) => {
            guarded_column(x).map(|c| format!("{c} IN ({})", items.iter().map(operand).collect::<Vec<_>>().join(", ")))
        }
        TKind::Between { expr: x, lo, hi } if !lo.has_column() && !hi.has_column() && !lo.has_agg() && !hi.has_agg() => {
            guarded_column(x).map(|c| format!("{c} BETWEEN {} AND {}", operand(lo), operand(hi)))
        }
        TKind::Like { expr: x, pattern } => guarded_column(x).map(|c| format!("{c} GLOB {}", quote_str(&like_to_glob(pattern)))),
        TKind::StrMatch { kind: StrMatch::StartsWith, expr: x, pat } => match &pat.kind {
            TKind::Str(p) if !p.is_empty() => guarded_column(x).map(|c| format!("{c} GLOB {}", quote_str(&prefix_glob(p)))),
            _ => None,
        },
        _ => None,
    }
}

fn str_match(kind: StrMatch, x: &TExpr, pat: &TExpr) -> String {
    if kind == StrMatch::Like {
        return like_dynamic(x, pat);
    }
    let xs = expr(x);
    if let TKind::Str(p) = &pat.kind {
        let n = p.chars().count();
        if n == 0 {
            return "1".to_string();
        }
        let q = quote_str(p);
        return match kind {
            StrMatch::Contains => format!("instr({xs}, {q}) > 0"),
            // GLOB with a literal prefix can search an index on the column
            StrMatch::StartsWith => glob(x, &prefix_glob(p)),
            StrMatch::EndsWith | StrMatch::Like => format!("substr({xs}, -{n}) = {q}"),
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
        StrMatch::EndsWith | StrMatch::Like => format!("(length({ps}) = 0 OR substr({xs}, -length({ps})) = {ps})"),
    }
}

fn source(f: &From) -> String {
    let name = match &f.args {
        Some(args) => format!("{}({})", quote_ident(&f.table), args.iter().map(expr).collect::<Vec<_>>().join(", ")),
        None => quote_ident(&f.table),
    };
    if f.alias == f.table && f.args.is_none() { name } else { format!("{name} AS {}", quote_ident(&f.alias)) }
}

fn conjunction(preds: &[TExpr]) -> String {
    if preds.len() == 1 { cond(&preds[0]) } else { preds.iter().map(cond_operand).collect::<Vec<_>>().join(" AND ") }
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
            _ => format!("{} AS {}", direct(&c.expr), quote_ident(&c.name)),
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
    let defs: Vec<String> = ctes
        .iter()
        .map(|c| match &c.values {
            Some(rows) => {
                let cols = c.select.cols.iter().map(|o| quote_ident(&o.name)).collect::<Vec<_>>().join(", ");
                let rows = rows.iter().map(|r| format!("({})", r.iter().map(expr).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join(", ");
                format!("{}({cols}) AS (VALUES {rows})", quote_ident(&c.name))
            }
            None => format!("{} AS ({})", quote_ident(&c.name), select_body(&c.select, false)),
        })
        .collect();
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
            out.push_str(&conflict_sql(&i.conflict));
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

/// ` ON CONFLICT (…) DO …` of an insert, or nothing.
fn conflict_sql(c: &Option<Conflict>) -> String {
    let Some(c) = c else { return String::new() };
    let target = c.target.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ");
    match &c.action {
        ConflictAction::Nothing => format!(" ON CONFLICT ({target}) DO NOTHING"),
        ConflictAction::Update(s) => format!(" ON CONFLICT ({target}) DO UPDATE SET {}", sets(s)),
    }
}

/// ` WHERE c` for a statement of a trigger's `if`, or nothing.
fn when_sql(c: &Option<TExpr>) -> String {
    c.as_ref().map(|c| format!(" WHERE {}", expr(c))).unwrap_or_default()
}

/// A write of a trigger's `if` branch: it runs only when `c` is true. An update or delete gets
/// `c` in its WHERE; an insert reads its rows through `SELECT … WHERE c`.
fn guarded_stmt(k: &StmtKind, c: &TExpr) -> String {
    match k {
        StmtKind::Update(u) => {
            let mut u = u.clone();
            u.wheres.push(c.clone());
            stmt(&StmtKind::Update(u))
        }
        StmtKind::Delete(d) => {
            let mut d = d.clone();
            d.wheres.push(c.clone());
            stmt(&StmtKind::Delete(d))
        }
        StmtKind::Insert(i) => {
            let cond = expr(c);
            let source = match &i.source {
                InsertSource::Values(rows) => rows.iter().map(|r| format!("SELECT {} WHERE {cond}", r.iter().map(expr).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join(" UNION ALL "),
                InsertSource::Query(q) => format!("SELECT * FROM ({}) WHERE {cond}", select_body(q, false)),
            };
            let head = format!("INSERT INTO {} ({}) ", quote_ident(&i.table), i.cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", "));
            // (a trigger's statements have no RETURNING)
            format!("{head}{source}{};", conflict_sql(&i.conflict))
        }
        StmtKind::Select(_) | StmtKind::Ddl(_) => stmt(k),
    }
}

fn quoted_list(cols: &[String]) -> String {
    cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ")
}

/// A column of `CREATE TABLE` / `ADD COLUMN`. SQLite does not enforce declared types, so the
/// YQL types it would not check are enforced with CHECK constraints.
/// `pk_here`: the column is the whole primary key, declared on the column; `single_pk`: the
/// table's key is this one column (then an `i64` key is `BIGINT`, so it is not a rowid alias).
pub fn column_sql(c: &ColumnSpec, pk_here: bool, single_pk: bool) -> String {
    let q = quote_ident(&c.name);
    let mut out = if c.strict {
        let decl = crate::types::sqlite_strict_decl(&c.ty.base, c.auto, c.pk && single_pk).unwrap_or_default();
        // the YQL type, where the declared one would read back as another (SQLite keeps comments)
        let note = if crate::types::strict_needs_type_comment(&c.ty.base) { format!(" /* yqlc: {} */", c.ty.base) } else { String::new() };
        format!("{q} {decl}{note}")
    }
    else {
        format!("{q} {}", crate::types::sqlite_decl(&c.ty.base, c.auto, c.pk && single_pk).unwrap_or_default())
    };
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
        // a STRICT table checks the storage class itself (an ANY column, for Decimal, does not)
        b if c.strict && *b != Base::Decimal => &[],
        // only text equals a listed text, so the list is the whole check
        Base::Enum(_) => &[],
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
            let _ = write!(out, " CHECK (instr(CAST({q} AS BLOB), x'00') = 0) CHECK ({q} GLOB '{UUID_GLOB}')");
        }
        Base::Json => {
            let _ = write!(out, " CHECK (instr(CAST({q} AS BLOB), x'00') = 0) CHECK (json_valid({q}))");
        }
        Base::Bool => {
            let _ = write!(out, " CHECK ({q} IN (0, 1))");
        }
        // the canonical text format, so date functions on the column never give NULL; the check
        // starts with `{q} IS date({q})`, which introspection recognizes
        Base::Date => {
            let _ = write!(out, " CHECK ({q} IS date({q})) CHECK ({q} GLOB '{YEAR_GLOB}')");
        }
        Base::DateTime => {
            let _ = write!(out, " CHECK ({q} IS datetime({q}) OR ({q} IS strftime('%Y-%m-%d %H:%M:%f', {q}) AND {q} NOT GLOB '*.000')) CHECK ({q} GLOB '{YEAR_GLOB}')");
        }
        Base::Time => {
            let _ = write!(out, " CHECK ({q} IS time({q}) OR ({q} IS strftime('%H:%M:%f', {q}) AND {q} NOT GLOB '*.000'))");
        }
        Base::Enum(m) => {
            let _ = write!(out, " CHECK ({q} IN ({}))", m.iter().map(|s| quote_str(s)).collect::<Vec<_>>().join(", "));
        }
        _ => {}
    }
    // a NULL passes a CHECK whose condition is NULL, but a condition such as `if … { … } else { false }`
    // could be false for it: on a nullable column, only the values are checked
    for k in &c.checks {
        let cond = check_cond(k);
        let _ = if c.ty.nullable { write!(out, " CHECK ({q} IS NULL OR {cond})") } else { write!(out, " CHECK ({})", check_cond_bare(k)) };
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

/// The condition of a `@check(...)`: columns without their table (a CHECK names its own table's
/// columns only), and parenthesized (`check_cond`) when it is an operation.
fn check_cond(e: &TExpr) -> String {
    operand(&unqualified(e))
}

fn check_cond_bare(e: &TExpr) -> String {
    expr(&unqualified(e))
}

/// A table's `@check(cond)`, as a table constraint.
pub fn table_check_sql(e: &TExpr) -> String {
    format!("CHECK ({})", check_cond_bare(e))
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
            lines.extend(t.checks.iter().map(table_check_sql));
            let mut out = format!("CREATE TABLE {} (\n  {}\n){};", quote_ident(&t.name), lines.join(",\n  "), if t.strict { " STRICT" } else { "" });
            for (name, cols) in &t.indexes {
                let _ = write!(out, "\n{}", create_index(name, &t.name, cols));
            }
            out
        }
        Ddl::AddColumn { table, col } => format!("ALTER TABLE {} ADD COLUMN {};", quote_ident(table), column_sql(col, false, false)),
        Ddl::RenameColumn { table, from, to } => format!("ALTER TABLE {} RENAME COLUMN {} TO {};", quote_ident(table), quote_ident(from), quote_ident(to)),
        Ddl::RenameTable { table, to } => format!("ALTER TABLE {} RENAME TO {};", quote_ident(table), quote_ident(to)),
        Ddl::DropColumn { table, column } => format!("ALTER TABLE {} DROP COLUMN {};", quote_ident(table), quote_ident(column)),
        Ddl::AddIndex { table, name, cols } => create_index(name, table, cols),
        Ddl::Drop { table } => format!("DROP TABLE {};", quote_ident(table)),
        Ddl::DropView { name } => format!("DROP VIEW {};", quote_ident(name)),
        Ddl::DropTrigger { name, .. } => format!("DROP TRIGGER {};", quote_ident(name)),
        // on one line: tools that split a script at `;` + line break keep the trigger whole
        Ddl::CreateTrigger(t) => {
            use crate::ast::{TriggerEvent, TriggerTiming};
            let timing = match t.timing {
                TriggerTiming::Before => "BEFORE",
                TriggerTiming::After => "AFTER",
                TriggerTiming::InsteadOf => "INSTEAD OF",
            };
            let event = match t.event {
                TriggerEvent::Insert => "INSERT".to_string(),
                TriggerEvent::Delete => "DELETE".to_string(),
                TriggerEvent::Update if t.of.is_empty() => "UPDATE".to_string(),
                TriggerEvent::Update => format!("UPDATE OF {}", quoted_list(&t.of)),
            };
            let when = t.when.as_ref().map(|w| format!(" WHEN {}", expr(w))).unwrap_or_default();
            let body: Vec<String> = t
                .body
                .iter()
                .map(|s| match s {
                    TriggerStmt::Write(k, None) => stmt(k),
                    TriggerStmt::Write(k, Some(c)) => guarded_stmt(k, c),
                    TriggerStmt::Fail(msg, c) => format!("SELECT RAISE(ABORT, {}){};", quote_str(&format!("yqlc: {msg}")), when_sql(c)),
                    TriggerStmt::Skip(c) => format!("SELECT RAISE(IGNORE){};", when_sql(c)),
                })
                .collect();
            format!("CREATE TRIGGER {} {timing} {event} ON {} FOR EACH ROW{when} BEGIN {} END;", quote_ident(&t.name), quote_ident(&t.table), body.join(" "))
        }
        // the `let`s the view reads go inside it: a view cannot see the statement's WITH
        // SQLite keeps the text of a view, comments included, but knows no types for computed
        // columns: the YQL types are recorded in a comment that introspection reads back
        Ddl::CreateView { name, select, temp, ctes } => {
            let types: serde_json::Map<String, serde_json::Value> = select.cols.iter().map(|c| (c.name.clone(), serde_json::Value::String(c.expr.ty.to_string()))).collect();
            let types = serde_json::Value::Object(types).to_string().replace("*/", "*\\/");
            format!("CREATE {}VIEW {} AS /* yqlc: {types} */ {}{};", if *temp { "TEMP " } else { "" }, quote_ident(name), with(ctes), select_body(select, false))
        }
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
            let _ = write!(out, " ON {}", cond(on));
        }
    }
    if !s.wheres.is_empty() {
        let _ = write!(out, " WHERE {}", conjunction(&s.wheres));
    }
    else if force_where {
        out.push_str(" WHERE 1");
    }
    if !s.group_by.is_empty() {
        let _ = write!(out, " GROUP BY {}", s.group_by.iter().map(key).collect::<Vec<_>>().join(", "));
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
