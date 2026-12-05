//! The PostgreSQL forms of expressions (docs/SPEC.md §33). PostgreSQL types every expression and
//! raises errors where SQLite gives NULL or converts, so every form here has exactly the
//! PostgreSQL type of its YQL type (`pg_type`), and gives NULL where YQL says a value may be NULL.
use super::*;

/// The PostgreSQL type that holds a value of a YQL type. A `String<N>` is `text` (a cast to
/// `varchar(n)` would cut a longer value silently), and so is an enum's value.
pub fn pg_type(b: &Base) -> Option<&'static str> {
    Some(match b {
        Base::I32 => "integer",
        Base::I64 => "bigint",
        Base::F64 => "double precision",
        Base::Decimal => "numeric",
        Base::Bool => "boolean",
        Base::Str(_) | Base::Enum(_) => "text",
        Base::Date => "date",
        Base::Time => "time",
        Base::DateTime => "timestamp",
        Base::DateTimeTz => "timestamptz",
        Base::Bytes => "bytea",
        Base::Uuid => "uuid",
        Base::Json => "jsonb",
        Base::Unmappable(_) | Base::Error => return None,
    })
}

/// A string constant. With a backslash it is written as an escape string, which reads the same
/// whatever `standard_conforming_strings` is set to.
pub fn pg_str(s: &str) -> String {
    if s.contains('\\') { format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''")) } else { quote_str(s) }
}

/// A condition that fails the statement with `yqlc: <msg>` when it is evaluated: the text is not
/// a boolean. PostgreSQL has no function that raises an error in plain SQL.
///
/// The planner computes constant expressions ahead of time, in branches that are never taken too,
/// and stable functions when it estimates a filter; `timeofday()` is volatile, which it never
/// computes. A CASE reaches the condition only when no earlier branch was taken.
fn raise(msg: &str) -> String {
    format!("CAST({} || left(timeofday(), 0) AS boolean)", pg_str(&format!("yqlc: {msg}")))
}

/// The collation of the substring tests: bytes, on every column (a column with a nondeterministic
/// collation would compare ignoring case, or refuse the test).
const BYTES: &str = "COLLATE \"C\"";

/// ASCII white space, as an escape string.
const WHITE: &str = "E' \\t\\n\\x0B\\f\\r'";
/// The white space allowed around a number in text.
const NUM_WHITE: &str = "E' \\t\\n\\r'";
const INT_RE: &str = "^[ \\t\\n\\r]*-?(0|[1-9][0-9]*)[ \\t\\n\\r]*$";
const NUM_RE: &str = "^[ \\t\\n\\r]*-?(0|[1-9][0-9]*)(\\.[0-9]+)?([eE][+-]?[0-9]+)?[ \\t\\n\\r]*$";
const DATETIME_RE: &str = "^[0-9]{4}-[0-9]{2}-[0-9]{2}([ T][0-9]{2}:[0-9]{2}(:[0-9]{2}(\\.[0-9]+)?)?)?$";
const TIME_RE: &str = "^[0-9]{2}:[0-9]{2}(:[0-9]{2}(\\.[0-9]+)?)?$";
const UUID_RE: &str = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
/// A like pattern whose every `\` is followed by `%`, `_` or `\`.
/// `\u0000` after an even number of backslashes.
const NUL_ESCAPE_RE: &str = "(^|[^\\\\])(\\\\\\\\)*\\\\u0000";
const LIKE_RE: &str = "^([^\\\\]|\\\\[%_\\\\])*$";

fn is_enum_column(e: &TExpr) -> bool {
    matches!(e.kind, TKind::Column { .. }) && matches!(e.ty.base, Base::Enum(_))
}

fn nonzero_literal(e: &TExpr) -> bool {
    match &e.kind {
        TKind::Int(v) => *v != 0,
        TKind::Float(f) | TKind::Decimal(f) => f.parse::<f64>().is_ok_and(|v| v != 0.0),
        _ => false,
    }
}

impl Gen {
    fn pg_cast_to(&self, sql: &str, b: &Base) -> String {
        match pg_type(b) {
            Some(t) => format!("CAST({sql} AS {t})"),
            None => sql.to_string(),
        }
    }

    /// A count of characters for a function that takes `integer`: negative counts as 0, and
    /// anything above the largest `integer` is that (no text is that long).
    fn pg_count(&self, e: &TExpr, plus: i64) -> String {
        let max = i64::from(i32::MAX) - plus;
        match e.kind {
            TKind::Int(v) => (v.clamp(0, max) + plus).to_string(),
            _ if plus == 0 => format!("CAST(LEAST(GREATEST({}, 0), {max}) AS integer)", self.expr(e)),
            _ => format!("CAST(LEAST(GREATEST({}, 0), {max}) AS integer) + {plus}", self.expr(e)),
        }
    }

    /// The PostgreSQL form of `e`, or `None` where the form is the one SQLite has too.
    pub(super) fn pg_expr(&self, e: &TExpr) -> Option<String> {
        let ty = pg_type(&e.ty.base);
        Some(match &e.kind {
            // a bare number would be `integer` or `numeric` whatever its YQL type is
            TKind::Int(v) => match ty {
                Some(t) if *v < 0 => format!("({v})::{t}"),
                Some(t) => format!("{v}::{t}"),
                None => v.to_string(),
            },
            TKind::Float(f) | TKind::Decimal(f) => {
                let t = ty.unwrap_or("numeric");
                if f.starts_with('-') { format!("({f})::{t}") } else { format!("{f}::{t}") }
            }
            // a bare string has no type until its context gives it one, and some contexts cannot
            TKind::Str(s) => format!("{}::text", pg_str(s)),
            TKind::Date(s) => format!("DATE {}", pg_str(s)),
            TKind::Time(s) => format!("TIME {}", pg_str(s)),
            TKind::DateTime(s) => format!("TIMESTAMP {}", pg_str(s)),
            TKind::Uuid(s) => format!("{}::uuid", pg_str(s)),
            TKind::Bytes(b) => {
                let mut h = String::from("decode('");
                for byte in b {
                    let _ = write!(h, "{byte:02X}");
                }
                h.push_str("', 'hex')");
                h
            }
            TKind::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            TKind::Null => match ty {
                Some(t) => format!("CAST(NULL AS {t})"),
                None => "NULL".to_string(),
            },
            // an enum is its text in YQL: it compares, sorts and concatenates as text
            TKind::Column { table, name } if matches!(e.ty.base, Base::Enum(_)) => {
                let col = if table.is_empty() { quote_ident(name) } else { format!("{}.{}", quote_ident(table), quote_ident(name)) };
                format!("CAST({col} AS text)")
            }
            // the cast fixes the type the application must bind, the same at every use
            TKind::Param { index, .. } => match ty {
                Some(t) => format!("CAST(${} AS {t})", index + 1),
                None => format!("${}", index + 1),
            },
            TKind::Unary { op: UnOp::Neg, expr: x } => format!("-({})", self.expr(x)),
            TKind::Unary { op: UnOp::Not, expr: x } => format!("NOT {}", self.operand(x)),
            TKind::Binary { op, lhs, rhs } => self.pg_binary(*op, lhs, rhs),
            TKind::StrMatch { kind, expr: x, pat } => self.pg_str_match(*kind, x, pat),
            TKind::Like { expr: x, pattern } => format!("{} LIKE {} {BYTES}", self.operand(x), pg_str(pattern)),
            TKind::Func { func, args } => self.pg_func(e, *func, args),
            TKind::Cast { expr: x, to } => self.pg_cast(x, to),
            // equality with the labels themselves keeps an index on the column usable
            TKind::InList { expr: x, items } if is_enum_column(x) && items.iter().all(|i| matches!(i.kind, TKind::Str(_))) => {
                let labels: Vec<String> = items.iter().map(|i| if let TKind::Str(s) = &i.kind { pg_str(s) } else { unreachable!() }).collect();
                format!("{} IN ({})", self.pg_bare_column(x), labels.join(", "))
            }
            TKind::Agg { func, arg } => {
                let name = agg_name(*func);
                let s = match arg {
                    Some(a) if func.is_distinct() => format!("{name}(DISTINCT {})", self.expr(a)),
                    Some(a) => format!("{name}({})", self.expr(a)),
                    None => format!("{name}(*)"),
                };
                // the sum of `bigint`s is `numeric`, the average of integers too
                if matches!(func.plain(), AggFunc::Sum | AggFunc::Avg) { self.pg_cast_to(&s, &e.ty.base) } else { s }
            }
            TKind::Window(w) => {
                let s = self.window(w);
                // (`ntile` is `integer`)
                if matches!(w.func, WinFunc::Ntile(_)) || matches!(w.func, WinFunc::Agg(f) if matches!(f.plain(), AggFunc::Sum | AggFunc::Avg)) { self.pg_cast_to(&s, &e.ty.base) } else { s }
            }
            TKind::Guard { expr: x, how } => self.pg_guard(x, how),
            _ => return None,
        })
    }

    fn pg_bare_column(&self, e: &TExpr) -> String {
        match &e.kind {
            TKind::Column { table, name } if table.is_empty() => quote_ident(name),
            TKind::Column { table, name } => format!("{}.{}", quote_ident(table), quote_ident(name)),
            _ => self.operand(e),
        }
    }

    fn pg_binary(&self, op: BinOp, l: &TExpr, r: &TExpr) -> String {
        let (a, b) = (self.operand(l), self.operand(r));
        match op {
            BinOp::Coalesce => format!("COALESCE({}, {})", self.expr(l), self.expr(r)),
            // PostgreSQL fails on a zero divisor; YQL gives NULL
            BinOp::Div | BinOp::Mod | BinOp::FloorDiv => {
                let d = if nonzero_literal(r) { b } else { format!("NULLIF({}, 0)", self.expr(r)) };
                let floor = |x: &str, d: &str| match r.kind {
                    // positive divisor: only a negative dividend with a remainder rounds differently
                    TKind::Int(v) if v > 0 => format!("{x} / {d} - CASE WHEN {x} % {d} <> 0 AND {x} < 0 THEN 1 ELSE 0 END"),
                    _ => format!("{x} / {d} - CASE WHEN {x} % {d} <> 0 AND ({x} < 0) <> ({d} < 0) THEN 1 ELSE 0 END"),
                };
                match op {
                    BinOp::Div => format!("{a} / {d}"),
                    BinOp::Mod => format!("{a} % {d}"),
                    // the formula mentions each operand several times: complex ones are bound once
                    _ if !self.grouped && !(is_atom(l) && is_atom(r)) && !(l.has_agg() || r.has_agg() || l.has_window() || r.has_window()) => {
                        format!("(SELECT {} FROM (SELECT {} AS x, {d} AS d) AS q)", floor("x", "d"), self.expr(l))
                    }
                    _ => floor(&a, &d),
                }
            }
            BinOp::Is => format!("{a} IS NOT DISTINCT FROM {b}"),
            BinOp::IsNot => format!("{a} IS DISTINCT FROM {b}"),
            // a label compared with the column itself keeps an index on it usable
            BinOp::Eq | BinOp::Neq if is_enum_column(l) && matches!(r.kind, TKind::Str(_)) => {
                let TKind::Str(s) = &r.kind else { unreachable!() };
                format!("{} {} {}", self.pg_bare_column(l), op_sql(op), pg_str(s))
            }
            BinOp::Eq | BinOp::Neq if is_enum_column(r) && matches!(l.kind, TKind::Str(_)) => {
                let TKind::Str(s) = &l.kind else { unreachable!() };
                format!("{} {} {}", pg_str(s), op_sql(op), self.pg_bare_column(r))
            }
            _ => format!("{a} {} {b}", op_sql(op)),
        }
    }

    /// `body(v)` with the value of `x` as `v`. A long value is bound once; a short one, or one
    /// that must stay in its query (an aggregate, a window function), is repeated.
    fn pg_bind(&self, x: &TExpr, body: impl Fn(&str) -> String) -> String {
        self.pg_bind_sql(x, &self.expr(x), body)
    }

    fn pg_bind_sql(&self, x: &TExpr, sql: &str, body: impl Fn(&str) -> String) -> String {
        if is_atom(x) {
            body(sql)
        }
        else if self.grouped || x.has_agg() || x.has_window() || (sql.len() <= 60 && !sql.contains("SELECT")) {
            body(&format!("({sql})"))
        }
        else {
            format!("(SELECT {} FROM (SELECT {sql} AS v) AS q)", body("v"))
        }
    }

    fn pg_str_match(&self, kind: StrMatch, x: &TExpr, pat: &TExpr) -> String {
        let xs = self.expr(x);
        if kind == StrMatch::Like {
            // a `\` that escapes nothing fails the statement; PostgreSQL alone would ignore it
            let checked = self.pg_checked(pat, &self.expr(pat), |p| format!("({p} ~ {}) IS NOT FALSE", pg_str(LIKE_RE)), "invalid like pattern: `\\` must be followed by `%`, `_` or `\\`");
            return format!("{} LIKE ({checked}) {BYTES}", self.operand(x));
        }
        if let TKind::Str(p) = &pat.kind {
            let n = p.chars().count();
            if n == 0 {
                return "TRUE".to_string();
            }
            return match kind {
                StrMatch::Contains => format!("strpos({} {BYTES}, {}) > 0", self.operand(x), pg_str(p)),
                // LIKE with a constant prefix can search an index on the column
                StrMatch::StartsWith => format!("{} LIKE {} {BYTES}", self.operand(x), pg_str(&format!("{}%", p.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")))),
                StrMatch::EndsWith | StrMatch::Like => format!("right({xs}, {n}) = {} {BYTES}", pg_str(p)),
            };
        }
        let ps = self.expr(pat);
        match kind {
            StrMatch::Contains => format!("strpos({} {BYTES}, {ps}) > 0", self.operand(x)),
            StrMatch::StartsWith => format!("starts_with({} {BYTES}, {ps})", self.operand(x)),
            // each text is mentioned once
            StrMatch::EndsWith | StrMatch::Like => format!("strpos(reverse({xs}) {BYTES}, reverse({ps})) = 1"),
        }
    }

    /// `x.format("…")`: each specifier of the (checked) format as its own piece.
    fn pg_format(&self, x: &TExpr, format: &str) -> String {
        let v = self.operand(x);
        let mut pieces: Vec<String> = Vec::new();
        let mut text = String::new();
        let mut cs = format.chars();
        let flush = |text: &mut String, pieces: &mut Vec<String>| {
            if !text.is_empty() {
                pieces.push(pg_str(text));
                text.clear();
            }
        };
        while let Some(c) = cs.next() {
            if c != '%' {
                text.push(c);
                continue;
            }
            let pattern = match cs.next() {
                Some('Y') => "YYYY",
                Some('m') => "MM",
                Some('d') => "DD",
                Some('H') => "HH24",
                Some('M') => "MI",
                Some('S') => "SS",
                Some('f') => "SS.MS",
                Some('j') => "DDD",
                Some('w') => {
                    flush(&mut text, &mut pieces);
                    pieces.push(format!("CAST(EXTRACT(DOW FROM {v}) AS integer)"));
                    continue;
                }
                // weeks that start on Monday, counted from the year's first Monday (00-53)
                Some('W') => {
                    flush(&mut text, &mut pieces);
                    pieces.push(format!("to_char((CAST(EXTRACT(DOY FROM {v}) AS integer) + 6 - (CAST(EXTRACT(DOW FROM {v}) AS integer) + 6) % 7) / 7, 'FM00')"));
                    continue;
                }
                Some(o) => {
                    text.push(o);
                    continue;
                }
                None => continue,
            };
            flush(&mut text, &mut pieces);
            pieces.push(format!("to_char({v}, '{pattern}')"));
        }
        flush(&mut text, &mut pieces);
        match pieces.len() {
            0 => "''::text".to_string(),
            _ => format!("concat({})", pieces.join(", ")),
        }
    }

    fn pg_func(&self, e: &TExpr, func: Func, args: &[TExpr]) -> String {
        let list = || args.iter().map(|x| self.expr(x)).collect::<Vec<_>>().join(", ");
        let valid = |v: &str, t: &str| format!("pg_input_is_valid({v}, '{t}')");
        match func {
            Func::Lower => format!("lower({})", list()),
            Func::Upper => format!("upper({})", list()),
            Func::Trim => format!("btrim({}, {WHITE})", list()),
            Func::Replace => format!("replace({})", list()),
            Func::Find => format!("CAST(NULLIF(strpos({} {BYTES}, {}), 0) - 1 AS bigint)", self.operand(&args[0]), self.expr(&args[1])),
            Func::Format => match &args[1].kind {
                TKind::Str(f) => self.pg_format(&args[0], f),
                _ => unreachable!("the format is a literal"),
            },
            Func::Length => format!("CAST(char_length({}) AS bigint)", list()),
            Func::Abs => format!("abs({})", list()),
            // UTC, to the second, as on SQLite
            Func::Now => "date_trunc('second', now() AT TIME ZONE 'UTC')".to_string(),
            Func::Today => "CAST(now() AT TIME ZONE 'UTC' AS date)".to_string(),
            Func::Extract(c) => {
                let field = match c {
                    'Y' => "YEAR",
                    'm' => "MONTH",
                    'd' => "DAY",
                    'H' => "HOUR",
                    'M' => "MINUTE",
                    'w' => "DOW",
                    _ => "SECOND",
                };
                format!("CAST(trunc(EXTRACT({field} FROM {})) AS integer)", self.expr(&args[0]))
            }
            // text converts only when it is written as a date (or a date and a time); PostgreSQL
            // alone would also read `tomorrow` or `infinity`
            Func::DateOf | Func::DateTimeOf | Func::TimeOf if args[0].ty.base.is_str() => self.pg_bind(&args[0], |v| {
                let stamp = format!("{v} ~ {} AND {}", pg_str(DATETIME_RE), valid(v, "timestamp"));
                match func {
                    Func::DateOf => format!("CASE WHEN {stamp} THEN CAST(CAST({v} AS timestamp) AS date) END"),
                    Func::DateTimeOf => format!("CASE WHEN {stamp} THEN date_trunc('second', CAST({v} AS timestamp)) END"),
                    _ => format!(
                        "CASE WHEN {v} ~ {} AND {} THEN CAST(date_trunc('second', CAST({v} AS time)) AS time) WHEN {stamp} THEN CAST(date_trunc('second', CAST({v} AS timestamp)) AS time) END",
                        pg_str(TIME_RE),
                        valid(v, "time")
                    ),
                }
            }),
            Func::DateOf => format!("CAST({} AS date)", list()),
            Func::DateTimeOf => format!("CAST({} AS timestamp)", list()),
            Func::TimeOf => format!("CAST(date_trunc('second', {}) AS time)", list()),
            Func::DiffDays if args[0].ty.base == Base::Date => format!("CAST({} - {} AS bigint)", self.operand(&args[0]), self.operand(&args[1])),
            Func::DiffDays => format!("CAST(trunc(EXTRACT(EPOCH FROM ({} - {})) / 86400) AS bigint)", self.operand(&args[0]), self.operand(&args[1])),
            Func::DiffSeconds => format!("CAST(trunc(EXTRACT(EPOCH FROM ({} - {}))) AS bigint)", self.operand(&args[0]), self.operand(&args[1])),
            // as on SQLite, the day of the month is kept and overflows into the next month
            // (January 31 and a month is March 2 or 3): the months are added to the month's first
            // day, then the rest of the value is added back
            Func::DateAdd { unit: unit @ (Unit::Months | Unit::Years), sub } => {
                let sign = if sub { "-" } else { "+" };
                let step = match args[1].kind {
                    TKind::Int(n) => format!("INTERVAL '{n} {}'", unit.name()),
                    _ => format!("{} * INTERVAL '1 {}'", self.operand(&args[1]), unit.name()),
                };
                let cast = if args[0].ty.base == Base::Date { ("CAST(", " AS date)") } else { ("(", ")") };
                self.pg_bind_sql(&args[0], &format!("CAST({} AS timestamp)", self.expr(&args[0])), |v| format!("{}date_trunc('month', {v}) {sign} {step} + ({v} - date_trunc('month', {v})){}", cast.0, cast.1))
            }
            Func::DateAdd { unit, sub } => {
                let sign = if sub { "-" } else { "+" };
                let step = match args[1].kind {
                    TKind::Int(n) => format!("INTERVAL '{n} {}'", unit.name()),
                    _ => format!("{} * INTERVAL '1 {}'", self.operand(&args[1]), unit.name()),
                };
                let sum = format!("{} {sign} {step}", self.operand(&args[0]));
                // a date and an interval give a timestamp
                if args[0].ty.base == Base::Date { format!("CAST({sum} AS date)") } else { format!("({sum})") }
            }
            Func::Ceil => format!("ceil({})", list()),
            Func::Floor => format!("floor({})", list()),
            // `round(double precision)` rounds halves to even and takes no digits; `numeric` rounds
            // them away from zero, as SQLite does
            // (through its text: the cast to `numeric` itself keeps 15 digits only)
            Func::Round(n) if e.ty.base == Base::F64 => format!("CAST(round(CAST(CAST({} AS text) AS numeric), {n}) AS double precision)", self.expr(&args[0])),
            Func::Round(n) => format!("round({}, {n})", self.expr(&args[0])),
            Func::Greatest => format!("GREATEST({})", list()),
            Func::Least => format!("LEAST({})", list()),
            // YQL counts from 0; a negative start or length counts as 0 (PostgreSQL would fail)
            Func::Substr => format!("substr({}, {}, {})", self.expr(&args[0]), self.pg_count(&args[1], 1), self.pg_count(&args[2], 0)),
            Func::Repeat => format!("repeat({}, {})", self.expr(&args[0]), self.pg_count(&args[1], 0)),
            Func::ParseUuid => self.pg_bind(&args[0], |v| format!("CASE WHEN lower({v}) ~ {} THEN CAST({v} AS uuid) END", pg_str(UUID_RE))),
            // JSON number syntax, as on SQLite: no `+`, leading zeros, hex or `Infinity`
            Func::ParseInt | Func::ParseReal | Func::ParseDecimal => {
                let (re, t) = match func {
                    Func::ParseInt => (INT_RE, "bigint"),
                    Func::ParseReal => (NUM_RE, "double precision"),
                    _ => (NUM_RE, "numeric"),
                };
                self.pg_bind(&args[0], |v| {
                    let trimmed = format!("btrim({v}, {NUM_WHITE})");
                    format!("CASE WHEN {v} ~ {} AND {} THEN CAST({trimmed} AS {t}) END", pg_str(re), valid(&trimmed, t))
                })
            }
            // (`\u0000` is JSON that `jsonb` cannot hold, and the validity test itself fails on it)
            Func::ParseJson => self.pg_bind(&args[0], |v| format!("CASE WHEN {v} ~ {} THEN NULL WHEN {} THEN CAST({v} AS jsonb) END", pg_str(NUL_ESCAPE_RE), valid(v, "jsonb"))),
        }
    }

    fn pg_cast(&self, x: &TExpr, to: &Base) -> String {
        let from = &x.ty.base;
        match to {
            Base::Bool if *from != Base::Bool => format!("({} <> 0)", self.operand(x)),
            // PostgreSQL rounds; YQL cuts the fraction off
            Base::I64 | Base::I32 if matches!(from, Base::F64 | Base::Decimal) => self.pg_cast_to(&format!("trunc({})", self.expr(x)), to),
            // there is no cast from `boolean` to `bigint`
            Base::I64 if *from == Base::Bool => format!("CAST(CAST({} AS integer) AS bigint)", self.expr(x)),
            // a moment and its date and time in UTC (a cast would use the session's time zone)
            Base::DateTime if *from == Base::DateTimeTz => format!("({} AT TIME ZONE 'UTC')", self.operand(x)),
            Base::DateTimeTz if *from == Base::DateTime => format!("({} AT TIME ZONE 'UTC')", self.operand(x)),
            // the text SQLite holds, whatever `DateStyle` and the session's time zone are
            Base::Str(_) if *from == Base::Date => format!("to_char({}, 'YYYY-MM-DD')", self.expr(x)),
            Base::Str(_) if *from == Base::DateTime => format!("rtrim(rtrim(to_char({}, 'YYYY-MM-DD HH24:MI:SS.US'), '0'), '.')", self.expr(x)),
            Base::Str(_) if *from == Base::Time => format!("rtrim(rtrim(to_char({}, 'HH24:MI:SS.US'), '0'), '.')", self.expr(x)),
            Base::Str(_) if *from == Base::DateTimeTz => format!("rtrim(rtrim(to_char({} AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US'), '0'), '.') || '+00'", self.operand(x)),
            // the text as bytes; a cast would read `\` escapes in it
            Base::Bytes if from.is_str() => format!("convert_to({}, 'UTF8')", self.expr(x)),
            _ => self.pg_cast_to(&self.expr(x), to),
        }
    }

    /// A value checked at run time. The server types every value, so what is left to check is
    /// that a bound parameter (or raw SQL) is not NULL, a `String<N>` is short enough, a text is
    /// one of an enum's values, and a shifted date stays in the years 0001-9999.
    fn pg_guard(&self, x: &TExpr, how: &GuardHow) -> String {
        let unknown = matches!(x.kind, TKind::Param { .. } | TKind::Raw { .. });
        let extra = |v: &str| match &how.check {
            Check::Text { max: Some(n) } => Some(format!("char_length({v}) <= {n}")),
            Check::Enum(m) => Some(format!("{v} IN ({})", m.iter().map(|s| pg_str(s)).collect::<Vec<_>>().join(", "))),
            Check::Date if !unknown => Some(format!("{v} BETWEEN DATE '0001-01-01' AND DATE '9999-12-31'")),
            Check::DateTime if !unknown => Some(format!("{v} >= TIMESTAMP '0001-01-01 00:00:00' AND {v} < TIMESTAMP '10000-01-01 00:00:00'")),
            _ if unknown && !x.ty.nullable => Some(format!("{v} IS NOT NULL")),
            _ => None,
        };
        // raw SQL has whatever type it has
        let value = match (&x.kind, pg_type(&x.ty.base)) {
            (TKind::Raw { .. }, Some(t)) => format!("CAST({} AS {t})", self.expr(x)),
            _ => self.expr(x),
        };
        if extra("v").is_none() {
            return value;
        }
        let nullable = x.ty.nullable;
        self.pg_checked(x, &value, |v| if nullable { format!("{v} IS NULL OR ({})", extra(v).unwrap_or_default()) } else { extra(v).unwrap_or_default() }, &how.msg)
    }

    /// `value` (the SQL of `x`) where `cond` holds for it, and a failed statement where not.
    ///
    /// A value that reads no row (a parameter) is checked in a subquery of its own: the filter
    /// around it then compares with one computed value and can search an index, under a generic
    /// plan too. PostgreSQL may run such a subquery before it is needed (always, under a parallel
    /// plan), which is why the whole check is inside: early or late, it fails for an invalid
    /// value only. A value of the current row is checked in place.
    fn pg_checked(&self, x: &TExpr, value: &str, cond: impl Fn(&str) -> String, msg: &str) -> String {
        let err = raise(msg);
        let case = |v: &str| format!("CASE WHEN {} THEN {v} WHEN {err} THEN {v} END", cond(v));
        if x.has_column() || x.has_agg() || x.has_window() { self.pg_bind_sql(x, value, case) } else { format!("(SELECT {} FROM (SELECT {value} AS v) AS q)", case("v")) }
    }
}

/// `s` with every output column cast to the PostgreSQL type of its YQL type, in each part.
pub(super) fn typed_columns(s: &Select) -> Select {
    fn cast(s: &mut Select) {
        for c in &mut s.cols {
            if let Some(t) = pg_type(&c.expr.ty.base) {
                let inner = std::mem::replace(&mut c.expr.kind, TKind::Null);
                let arg = TExpr { kind: inner, ty: c.expr.ty.clone(), span: c.expr.span.clone(), fits: c.expr.fits };
                c.expr.kind = TKind::Raw { parts: vec!["CAST(".to_string(), format!(" AS {t})")], args: vec![arg] };
            }
        }
    }
    let mut s = s.clone();
    cast(&mut s);
    for (_, part) in &mut s.compound {
        cast(part);
    }
    s
}
