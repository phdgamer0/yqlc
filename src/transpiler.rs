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
        || matches!(e.kind, TKind::Unary { .. } | TKind::InList { .. } | TKind::Between { .. } | TKind::Like { .. } | TKind::StrMatch { .. } | TKind::IsNull { .. })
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
        TKind::Column { table, name } => format!("{}.{}", quote_ident(table), quote_ident(name)),
        TKind::Unary { op: UnOp::Neg, expr: x } => format!("-({})", expr(x)),
        TKind::Unary { op: UnOp::Not, expr: x } => format!("NOT {}", operand(x)),
        TKind::Binary { op, lhs, rhs } => binary(*op, lhs, rhs),
        TKind::IsNull { expr: x, negated } => format!("{} IS {}NULL", operand(x), if *negated { "NOT " } else { "" }),
        TKind::StrMatch { kind, expr: x, pat } => str_match(*kind, x, pat),
        TKind::Like { expr: x, pattern } => format!("{} GLOB {}", operand(x), quote_str(&like_to_glob(pattern))),
        // SQLite's one-argument trim only strips spaces; YQL trims all ASCII whitespace
        TKind::Func { func: Func::Trim, args } => format!("trim({}, char(32, 9, 10, 11, 12, 13))", expr(&args[0])),
        TKind::Func { func, args } => {
            let name = match func {
                Func::Lower => "lower",
                Func::Upper => "upper",
                Func::Trim => "trim",
                Func::Length => "length",
                Func::Abs => "abs",
            };
            format!("{name}({})", args.iter().map(expr).collect::<Vec<_>>().join(", "))
        }
        TKind::Cast { expr: x, to } => {
            let t = match to {
                Base::I32 | Base::I64 => "INTEGER",
                Base::F64 => "REAL",
                Base::Decimal => "NUMERIC",
                _ => "TEXT",
            };
            format!("CAST({} AS {t})", expr(x))
        }
        TKind::InList { expr: x, items } => format!("{} IN ({})", operand(x), items.iter().map(operand).collect::<Vec<_>>().join(", ")),
        TKind::Between { expr: x, lo, hi } => format!("{} BETWEEN {} AND {}", operand(x), operand(lo), operand(hi)),
        TKind::Truncate { expr: x, len } => format!("substr({}, 1, {len})", expr(x)),
        TKind::Agg { func, arg } => {
            let name = match func {
                AggFunc::Count => "COUNT",
                AggFunc::Sum => "SUM",
                AggFunc::Avg => "AVG",
                AggFunc::Min => "MIN",
                AggFunc::Max => "MAX",
            };
            match arg {
                Some(a) => format!("{name}({})", expr(a)),
                None => format!("{name}(*)"),
            }
        }
        // numbered placeholders, so a parameter used twice is bound once
        TKind::Param { index, .. } => format!("?{}", index + 1),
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
        BinOp::FloorDiv if !(is_atom(l) && is_atom(r)) => {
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
    let mut out = String::from("SELECT ");
    if s.distinct {
        out.push_str("DISTINCT ");
    }
    let cols: Vec<String> = s
        .cols
        .iter()
        .map(|c| match &c.expr.kind {
            TKind::Column { name, .. } if *name == c.name => expr(&c.expr),
            _ => format!("{} AS {}", expr(&c.expr), quote_ident(&c.name)),
        })
        .collect();
    out.push_str(&cols.join(", "));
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
    if !s.group_by.is_empty() {
        let _ = write!(out, " GROUP BY {}", s.group_by.iter().map(expr).collect::<Vec<_>>().join(", "));
    }
    if !s.having.is_empty() {
        let _ = write!(out, " HAVING {}", conjunction(&s.having));
    }
    if !s.order.is_empty() {
        let keys: Vec<String> = s
            .order
            .iter()
            .map(|k| {
                let mut key = expr(&k.expr);
                if k.desc {
                    key.push_str(" DESC");
                }
                // YQL sorts NULLs last in both directions, on every dialect.
                if k.expr.ty.nullable {
                    key.push_str(" NULLS LAST");
                }
                key
            })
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
    out.push(';');
    out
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
