//! Date and time functions, intervals, math functions and window functions (docs/SPEC.md §21).
use super::*;

pub(crate) const INTERVALS: &[&str] = &["days", "hours", "minutes", "seconds", "months", "years"];
pub(crate) const WINDOW_FUNCTIONS: &[&str] = &["row_number", "rank", "dense_rank", "percent_rank", "cume_dist", "ntile", "lag", "lead", "first_value"];
/// The functions this module checks (aggregates and casts live in `scalar.rs`).
pub(super) const MILESTONE6_FUNCTIONS: &[&str] = &[
    "now", "today", "days", "hours", "minutes", "seconds", "months", "years", "ceil", "floor", "round", "greatest", "least", "Date", "DateTime", "DateTimeTz", "Time", "row_number", "rank",
    "dense_rank", "percent_rank", "cume_dist", "ntile", "lag", "lead", "first_value",
];
const OVER_ARGS: &[&str] = &["partition_by", "order_by", "preceding", "following"];
const NESTED: &str = "window functions cannot be nested";

fn unit_of(n: &str) -> Unit {
    match n {
        "days" => Unit::Days,
        "hours" => Unit::Hours,
        "minutes" => Unit::Minutes,
        "seconds" => Unit::Seconds,
        "months" => Unit::Months,
        _ => Unit::Years,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The year of a day number from `days_from_civil`.
fn year_from_days(z: i64) -> i64 {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    yoe + era * 400 + i64::from(mp >= 10)
}

/// The year of canonical date text (`YYYY-MM-DD[ HH:MM:SS…]`) shifted by `n` units, or None when
/// the shift itself overflows (then it is certainly out of range: `Some(i64::MAX)`).
fn shifted_year(s: &str, unit: Unit, n: Option<i64>) -> Option<i64> {
    let Some(n) = n else { return Some(i64::MAX) };
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let secs = if s.len() >= 19 { num(11, 13)? * 3600 + num(14, 16)? * 60 + num(17, 19)? } else { 0 };
    let days = days_from_civil(y, m, d);
    let per = match unit {
        Unit::Years => return Some(y.saturating_add(n)),
        // the day may overflow into the next month, but never past December 31
        Unit::Months => return Some((y * 12 + m - 1).saturating_add(n).div_euclid(12)),
        Unit::Days => 86_400,
        Unit::Hours => 3_600,
        Unit::Minutes => 60,
        Unit::Seconds => 1,
    };
    let total = (days * 86_400 + secs).checked_add(n.checked_mul(per)?)?;
    Some(year_from_days(total.div_euclid(86_400)))
}

fn unparen(e: &Expr) -> &Expr {
    match &e.kind {
        ExprKind::Paren(inner) => unparen(inner),
        _ => e,
    }
}

impl<'p> Checker<'p, '_> {
    /// `name(...)` when `name` is a built-in function rather than an fn of the file.
    fn builtin_call<'e>(&self, e: &'e Expr, names: &[&str]) -> Option<(&'e Ident, &'e [Arg])> {
        match &unparen(e).kind {
            ExprKind::Call { name, args } if names.contains(&name.name.as_str()) && (!self.fns.contains_key(&name.name) || self.locals.contains_key(&name.name)) => Some((name, args)),
            _ => None,
        }
    }

    /// `x + days(n)` / `x - days(n)`, or None when `rhs` is not an interval.
    pub(super) fn interval_arith(&mut self, op: BinOp, le: &'p Expr, re: &'p Expr, sp: &Span, row: Option<&Row>) -> Option<Option<TExpr>> {
        if !matches!(op, BinOp::Add | BinOp::Sub) {
            return None;
        }
        if op == BinOp::Add
            && let Some((name, _)) = self.builtin_call(le, INTERVALS)
        {
            let n = name.name.clone();
            if self.builtin_call(re, INTERVALS).is_some() {
                self.emit(
                    Diagnostic::error("E0354", "intervals cannot be added to each other")
                        .primary(sp.clone(), "two intervals")
                        .help("apply them to the date one at a time: `x - days(1) - hours(2)`"),
                );
                return Some(None);
            }
            self.emit(
                Diagnostic::error("E0354", format!("`{n}(...)` must come after the date it is added to"))
                    .primary(le.span.clone(), "interval on the left")
                    .help(format!("write the date first: `date + {n}(…)`")),
            );
            return Some(None);
        }
        let (name, args) = self.builtin_call(re, INTERVALS)?;
        Some(self.date_add(op, le, name, args, sp.clone(), row))
    }

    fn date_add(&mut self, op: BinOp, le: &'p Expr, name: &Ident, args: &'p [Arg], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let l = self.scalar(le, row);
        let n = if self.no_as(name, args) && self.arg_count(name, args, 1, &(name.span.start..sp.end)) { self.scalar(&args[0].expr, row) } else { None };
        let (l, n) = (l?, n?);
        if l.ty.is_error() || n.ty.is_error() {
            return None;
        }
        let unit = unit_of(&name.name);
        match l.ty.base {
            Base::DateTime => {}
            Base::Date if matches!(unit, Unit::Days | Unit::Months | Unit::Years) => {}
            Base::Date => {
                self.emit(
                    Diagnostic::error("E0354", format!("a `Date` has no time of day, so `{}(...)` cannot be added to it", name.name))
                        .primary(name.span.clone(), "a time interval")
                        .secondary(l.span.clone(), "this is `Date`")
                        .help("convert it first: `DateTime(x)`"),
                );
                return None;
            }
            _ => {
                self.emit(
                    Diagnostic::error("E0354", format!("intervals can only be added to or subtracted from a `Date` or `DateTime`, found `{}`", l.ty))
                        .primary(l.span.clone(), format!("this is `{}`", l.ty)),
                );
                return None;
            }
        }
        if n.ty.base != Base::I64 {
            self.emit(Diagnostic::error("E0301", format!("`{}(...)` takes an `i64`, found `{}`", name.name, n.ty)).primary(n.span.clone(), format!("this is `{}`", n.ty)));
            return None;
        }
        // SQLite's dates span the years 0000-9999; a larger constant shift always gives NULL
        let max = match unit {
            Unit::Years => 9999,
            Unit::Months => 9999 * 12,
            Unit::Days => 3_652_425,
            Unit::Hours => 3_652_425 * 24,
            Unit::Minutes => 3_652_425 * 24 * 60,
            Unit::Seconds => 3_652_425 * 24 * 3600,
        };
        // a parameter gets the range in the manifest; any other count may leave it, so the
        // result may be NULL
        let mut nullable = false;
        let param = match &n.unguarded().kind {
            TKind::Param { index, .. } => Some(*index),
            TKind::Unary { op: UnOp::Neg, expr } => match expr.unguarded().kind {
                TKind::Param { index, .. } => Some(index),
                _ => None,
            },
            _ => None,
        };
        match (&n.kind, param) {
            (TKind::Int(_), _) => {}
            (_, Some(index)) => {
                let m = self.param_ranges.entry(index).or_insert(max as i64);
                *m = (*m).min(max as i64);
            }
            _ => nullable = true,
        }
        // a literal date shifted by a constant: the result is known
        if let (TKind::Date(s) | TKind::DateTime(s), TKind::Int(v)) = (&l.kind, &n.kind)
            && let Some(year) = shifted_year(s, unit, if op == BinOp::Sub { v.checked_neg() } else { Some(*v) })
            && !(0..=9999).contains(&year)
        {
            self.emit(
                Diagnostic::error("E0313", format!("the result is in the year {year}, outside 0000-9999"))
                    .primary(sp.clone(), "out of range")
                    .note("SQLite's date functions return NULL outside that range"),
            );
            return None;
        }
        if let TKind::Int(v) = n.kind
            && v.unsigned_abs() > max
        {
            self.emit(
                Diagnostic::error("E0313", format!("`{}({v})` is outside the years 0000-9999", name.name))
                    .primary(n.span.clone(), "too large")
                    .note("SQLite's date functions return NULL outside that range"),
            );
            return None;
        }
        let what = format!("with `{}`", op.symbol());
        if !self.not_null(&l, &what) || !self.not_null(&n, &format!("in `{}(...)`", name.name)) {
            return None;
        }
        let _ = nullable;
        // SQLite gives NULL outside the years 0000-9999: the statement fails instead
        let ty = Ty::new(l.ty.base.clone());
        let check = if l.ty.base == Base::Date { Check::Date } else { Check::DateTime };
        let shifted = texpr(TKind::Func { func: Func::DateAdd { unit, sub: op == BinOp::Sub }, args: vec![l, n] }, ty.clone(), sp.clone());
        Some(texpr(TKind::guard(shifted, check, "a date shifted outside the years 0000-9999", None), ty, sp))
    }

    /// An integer literal argument within `lo..=hi`.
    fn int_arg(&mut self, e: &'p Expr, row: Option<&Row>, what: &str, lo: i64, hi: i64) -> Option<i64> {
        let t = self.scalar(e, row)?;
        if t.ty.is_error() {
            return None;
        }
        match t.kind {
            TKind::Int(v) if t.ty.base == Base::I64 && (lo..=hi).contains(&v) => Some(v),
            TKind::Int(_) if t.ty.base == Base::I64 => {
                let range = if hi == i64::MAX { format!("at least {lo}") } else { format!("from {lo} to {hi}") };
                self.emit(Diagnostic::error("E0313", format!("{what} must be {range}")).primary(t.span, "out of range"));
                None
            }
            _ => {
                self.emit(Diagnostic::error("E0313", format!("{what} must be an integer literal")).primary(t.span, format!("this is `{}`", t.ty)).note("it is needed at compile time"));
                None
            }
        }
    }

    /// `f(x)` where `x` already has the target type: an error with a fix that removes the call.
    fn redundant_call(&mut self, what: &str, arg: &Expr, t: &TExpr, sp: Span) {
        let inner = self.text(&arg.span).to_string();
        let inner = if is_atomic_syntax(arg) { inner } else { format!("({inner})") };
        self.emit(
            Diagnostic::error("E0319", format!("`{}` is already `{}`", self.text(&arg.span), t.ty.base))
                .primary(sp.clone(), format!("{what} does nothing here"))
                .suggest("remove it", sp, inner, Applicability::MachineApplicable),
        );
    }

    pub(super) fn milestone6_call(&mut self, name: &Ident, args: &'p [Arg], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let n = name.name.as_str();
        if INTERVALS.contains(&n) {
            self.emit(
                Diagnostic::error("E0354", format!("`{n}(...)` is an interval; it can only be added to or subtracted from a date"))
                    .primary(sp, "interval used as a value")
                    .help(format!("e.g. `.InvoiceDate + {n}(7)`")),
            );
            return None;
        }
        if WINDOW_FUNCTIONS.contains(&n) {
            self.emit(
                Diagnostic::error("E0352", format!("`{n}({})` is a window function and needs `.over(...)`", if args.is_empty() { "" } else { "…" }))
                    .primary(sp.clone(), "no window")
                    .suggest("add a window", sp.end..sp.end, ".over(order_by: <key>)", Applicability::HasPlaceholders),
            );
            return None;
        }
        if !self.no_as(name, args) {
            return None;
        }
        match n {
            "now" | "today" => {
                if !self.arg_count(name, args, 0, &sp) {
                    return None;
                }
                let (func, base) = if n == "now" { (Func::Now, Base::DateTime) } else { (Func::Today, Base::Date) };
                Some(texpr(TKind::Func { func, args: Vec::new() }, Ty::new(base), sp))
            }
            "ceil" | "floor" | "round" => {
                let ok = if n == "round" {
                    if args.is_empty() || args.len() > 2 {
                        self.emit(Diagnostic::error("E0308", format!("`round` takes 1 or 2 arguments but {} {} given", args.len(), if args.len() == 1 { "was" } else { "were" })).primary(sp.clone(), "expected `round(x)` or `round(x, digits)`"));
                        false
                    }
                    else {
                        true
                    }
                }
                else {
                    self.arg_count(name, args, 1, &sp)
                };
                if !ok {
                    return None;
                }
                let t = self.scalar(&args[0].expr, row)?;
                if t.ty.is_error() {
                    return None;
                }
                let digits = match args.get(1) {
                    Some(a) => self.int_arg(&a.expr, row, "the number of digits of `round`", 0, 15)?,
                    None => 0,
                };
                if t.ty.base.is_integer() {
                    self.redundant_call(&format!("`{n}`"), &args[0].expr, &t, sp);
                    return None;
                }
                if !matches!(t.ty.base, Base::F64 | Base::Decimal) {
                    self.emit(Diagnostic::error("E0316", format!("`{n}` needs `f64` or `Decimal`, found `{}`", t.ty)).primary(t.span.clone(), "not a number"));
                    return None;
                }
                if !self.not_null(&t, &format!("in `{n}`")) {
                    return None;
                }
                if n == "round" && t.ty.base == Base::Decimal && row.is_none_or(|r| r.dialect == Dialect::Sqlite) {
                    self.emit(
                        Diagnostic::lint(Lint::InexactDecimal, "`round` of a `Decimal` is not exact on SQLite")
                            .primary(sp.clone(), "the result might not be the one you are expecting")
                            .note("SQLite rounds in floating point, so `round(2.675d, 2)` is 2.67")
                            .help("for money, store whole cents in an `i64` column and divide only for display")
                            .help("if small rounding errors are fine here, silence this with `#allow(inexact_decimal, \"<why>\")`"),
                    );
                }
                let func = match n {
                    "ceil" => Func::Ceil,
                    "floor" => Func::Floor,
                    _ => Func::Round(digits as u8),
                };
                let ty = t.ty.clone();
                Some(texpr(TKind::Func { func, args: vec![t] }, ty, sp))
            }
            "greatest" | "least" => {
                if args.len() < 2 {
                    self.emit(Diagnostic::error("E0308", format!("`{n}` takes at least 2 arguments but {} {} given", args.len(), if args.len() == 1 { "was" } else { "were" })).primary(sp, "expected two or more values"));
                    return None;
                }
                let mut vals = Vec::new();
                for a in args {
                    let t = self.scalar(&a.expr, row)?;
                    if t.ty.is_error() {
                        return None;
                    }
                    vals.push(t);
                }
                let mut base = vals[0].ty.base.clone();
                for t in &vals {
                    if !t.ty.base.is_orderable() {
                        self.emit(Diagnostic::error("E0316", format!("`{n}` needs orderable values, found `{}`", t.ty)).primary(t.span.clone(), "not orderable"));
                        return None;
                    }
                    if !t.ty.base.same_kind(&base) {
                        self.emit(
                            Diagnostic::error("E0301", format!("the arguments of `{n}` have different types: `{}` and `{}`", vals[0].ty.base, t.ty.base))
                                .primary(t.span.clone(), format!("this is `{}`", t.ty))
                                .secondary(vals[0].span.clone(), format!("this is `{}`", vals[0].ty)),
                        );
                        return None;
                    }
                    if !self.not_null(t, &format!("in `{n}`")) {
                        return None;
                    }
                }
                // text: the enum of every value, or a string as long as the longest
                if let Some(b) = super::scalar::text_union(&vals.iter().collect::<Vec<_>>()) {
                    base = b;
                }
                let func = if n == "greatest" { Func::Greatest } else { Func::Least };
                Some(texpr(TKind::Func { func, args: vals }, Ty::new(base), sp))
            }
            // Date / DateTime / Time conversions
            _ => {
                if !self.arg_count(name, args, 1, &sp) {
                    return None;
                }
                let t = self.scalar(&args[0].expr, row)?;
                if t.ty.is_error() {
                    return None;
                }
                // a moment and its date and time in UTC
                if n == "DateTimeTz" || (n == "DateTime" && t.ty.base == Base::DateTimeTz) {
                    let to = if n == "DateTimeTz" { Base::DateTimeTz } else { Base::DateTime };
                    if t.ty.base == to {
                        self.redundant_call(&format!("`{n}(...)`"), &args[0].expr, &t, sp);
                        return None;
                    }
                    if to == Base::DateTimeTz && t.ty.base != Base::DateTime {
                        self.emit(Diagnostic::error("E0316", format!("cannot convert `{}` to `DateTimeTz`", t.ty)).primary(sp, "unsupported conversion").note("only a `DateTime` converts: it is read as UTC"));
                        return None;
                    }
                    let ty = Ty { base: to.clone(), nullable: t.ty.nullable };
                    return Some(texpr(TKind::Cast { expr: Box::new(t), to }, ty, sp));
                }
                let (to, func, from_ok) = match n {
                    "Date" => (Base::Date, Func::DateOf, t.ty.base == Base::DateTime),
                    "DateTime" => (Base::DateTime, Func::DateTimeOf, t.ty.base == Base::Date),
                    _ => (Base::Time, Func::TimeOf, t.ty.base == Base::DateTime),
                };
                if t.ty.base == to {
                    self.redundant_call(&format!("`{n}(...)`"), &args[0].expr, &t, sp);
                    return None;
                }
                let parse = t.ty.base.is_str();
                if !from_ok && !parse {
                    self.emit(Diagnostic::error("E0316", format!("cannot convert `{}` to `{n}`", t.ty)).primary(sp, "unsupported conversion"));
                    return None;
                }
                // text SQLite cannot read as a date becomes NULL
                let ty = Ty { base: to, nullable: t.ty.nullable || parse };
                Some(texpr(TKind::Func { func, args: vec![t] }, ty, sp))
            }
        }
    }

    /// `.year()` … `.second()`, `.date()` and `.diff_days(other)`.
    pub(super) fn date_method(&mut self, t: TExpr, name: &Ident, args: &'p [Arg], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let m = name.name.as_str();
        let call = name.span.start..sp.end;
        let want: &[Base] = match m {
            "year" | "month" | "day" | "weekday" => &[Base::Date, Base::DateTime],
            "format" => &[Base::Date, Base::DateTime, Base::Time],
            "hour" | "minute" | "second" | "diff_seconds" => &[Base::Time, Base::DateTime],
            _ => &[Base::Date, Base::DateTime],
        };
        if m == "date" && t.ty.base == Base::Date {
            self.emit(
                Diagnostic::error("E0319", format!("`{}` is already `Date`", self.text(&t.span)))
                    .primary(call.clone(), "`.date()` does nothing here")
                    .suggest("remove it", t.span.end..sp.end, "", Applicability::MachineApplicable),
            );
            return None;
        }
        let want: &[Base] = if m == "date" { &[Base::DateTime] } else { want };
        if !want.contains(&t.ty.base) {
            let names = want.iter().map(|b| format!("`{b}`")).collect::<Vec<_>>().join(" or ");
            self.emit(Diagnostic::error("E0316", format!("`.{m}()` works on {names}, found `{}`", t.ty)).primary(t.span.clone(), format!("this is `{}`", t.ty)));
            return None;
        }
        if !self.not_null(&t, &format!("with `.{m}()`")) {
            return None;
        }
        if m == "diff_days" || m == "diff_seconds" {
            if !self.arg_count(name, args, 1, &call) {
                return None;
            }
            let o = self.scalar(&args[0].expr, row)?;
            if o.ty.is_error() {
                return None;
            }
            if o.ty.base != t.ty.base {
                self.emit(
                    Diagnostic::error("E0301", format!("`.{m}()` needs two values of the same type, found `{}` and `{}`", t.ty.base, o.ty))
                        .primary(o.span.clone(), format!("this is `{}`", o.ty))
                        .secondary(t.span.clone(), format!("this is `{}`", t.ty))
                        .help(format!("convert one side with `{}(...)`", t.ty.base)),
                );
                return None;
            }
            if !self.not_null(&o, &format!("in `.{m}()`")) {
                return None;
            }
            let func = if m == "diff_days" { Func::DiffDays } else { Func::DiffSeconds };
            return Some(texpr(TKind::Func { func, args: vec![t, o] }, Ty::new(Base::I64), sp));
        }
        if m == "format" {
            if !self.arg_count(name, args, 1, &call) {
                return None;
            }
            let f = self.scalar(&args[0].expr, row)?;
            // a literal, so every specifier is known to be one SQLite formats (it gives NULL otherwise)
            let allowed = if t.ty.base == Base::Time { "HMSf%" } else { "YmdHMSfjwW%" };
            let bad = match &f.kind {
                TKind::Str(s) => {
                    let mut cs = s.chars();
                    let mut bad = None;
                    while let Some(c) = cs.next() {
                        if c == '%' {
                            match cs.next() {
                                Some(x) if allowed.contains(x) => {}
                                Some(x) => bad = bad.or(Some(format!("`%{x}` is not a specifier for `{}`", t.ty.base))),
                                None => bad = bad.or(Some("`%` at the end; write `%%` for a percent sign".to_string())),
                            }
                        }
                    }
                    bad
                }
                _ => Some("the format must be a string literal".to_string()),
            };
            if let Some(bad) = bad {
                let list = allowed.chars().map(|c| format!("`%{c}`")).collect::<Vec<_>>().join(" ");
                self.emit(Diagnostic::error("E0313", "invalid date format").primary(f.span.clone(), bad).note(format!("specifiers for `{}`: {list}", t.ty.base)));
                return None;
            }
            return Some(texpr(TKind::Func { func: Func::Format, args: vec![t, f] }, Ty::new(Base::Str(None)), sp));
        }
        if !self.arg_count(name, args, 0, &call) {
            return None;
        }
        if m == "date" {
            return Some(texpr(TKind::Func { func: Func::DateOf, args: vec![t] }, Ty::new(Base::Date), sp));
        }
        let c = match m {
            "year" => 'Y',
            "month" => 'm',
            "day" => 'd',
            "weekday" => 'w',
            "hour" => 'H',
            "minute" => 'M',
            _ => 'S',
        };
        Some(texpr(TKind::Func { func: Func::Extract(c), args: vec![t] }, Ty::new(Base::I32), sp))
    }

    /// `f(...).over(partition_by: …, order_by: …)`.
    pub(super) fn window(&mut self, recv: &'p Expr, args: &'p [Arg], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let mut names: Vec<&str> = WINDOW_FUNCTIONS.to_vec();
        names.extend(AGGREGATES);
        let Some((fname, fargs)) = self.builtin_call(recv, &names) else {
            let what = match &unparen(recv).kind {
                ExprKind::Call { name, .. } => format!("`{}(...)` is not a window function", name.name),
                _ => "`.over(...)` can only follow a window function or an aggregate".to_string(),
            };
            self.emit(
                Diagnostic::error("E0352", what)
                    .primary(recv.span.clone(), "no window function here")
                    .note("window functions: row_number, rank, dense_rank, percent_rank, cume_dist, ntile, lag, lead, first_value, and the aggregates count, sum, avg, min, max"),
            );
            return None;
        };
        let Some(row) = row else {
            self.emit(Diagnostic::error("E0351", format!("`{}(...).over(...)` needs the rows of a query", fname.name)).primary(sp, "window function outside of a query"));
            return None;
        };
        if let Some(why) = row.no_window {
            let mut d = Diagnostic::error("E0351", why).primary(sp, "window function here");
            if why != NESTED {
                d = d
                    .note("SQL computes them after filtering and grouping")
                    .help("to filter on one, select it and name the query with `let`, then filter that: `let ranked = …select(…, row_number().over(…) as rn); ranked.where(.rn <= 3)`");
            }
            self.emit(d);
            return None;
        }
        let mut inner = row.clone();
        inner.no_window = Some(NESTED);
        // the window reads other rows: only the facts of `.where` hold for them
        inner.nonnull.truncate(inner.where_facts);
        if inner.agg != AggCtx::Grouped {
            inner.agg = AggCtx::Forbidden("inside a window function of a query without `.group_by(...)`");
        }
        // the window specification
        let mut partition = Vec::new();
        let mut order = Vec::new();
        // rows before / after the current one; a side that is not given is the current row
        let mut frame: Option<(Option<u64>, Option<u64>)> = None;
        let mut seen: Vec<&str> = Vec::new();
        let mut ok = true;
        for a in args {
            let Some(an) = &a.name else {
                self.emit(
                    Diagnostic::error("E0353", "`.over(...)` takes named arguments")
                        .primary(a.expr.span.clone(), "unnamed argument")
                        .help("write `partition_by: …` and/or `order_by: …`"),
                );
                ok = false;
                continue;
            };
            if !OVER_ARGS.contains(&an.name.as_str()) {
                let mut d = Diagnostic::error("E0353", format!("`.over(...)` has no argument `{}`", an.name)).primary(an.span.clone(), "unknown argument");
                if let Some(s) = did_you_mean(&an.name, OVER_ARGS.iter().copied()) {
                    d = d.suggest(format!("did you mean `{s}`?"), an.span.clone(), s, Applicability::MaybeIncorrect);
                }
                self.emit(d);
                ok = false;
                continue;
            }
            if seen.contains(&an.name.as_str()) {
                self.emit(Diagnostic::error("E0353", format!("`{}` is given twice", an.name)).primary(an.span.clone(), "second one").help("pass several keys as a list: `[.A, .B]`"));
                ok = false;
                continue;
            }
            seen.push(&an.name);
            if let Some(al) = &a.alias {
                self.emit(Diagnostic::error("E0106", "`as` can only name columns in `.select(...)`").primary(al.span.clone(), "unexpected `as`"));
                ok = false;
                continue;
            }
            if matches!(an.name.as_str(), "preceding" | "following") {
                // a name of the file's own called `unbounded` would be read as the keyword
                let own = self.locals.contains_key("unbounded") || self.aliases.contains_key("unbounded") || self.fns.contains_key("unbounded");
                let n = match &a.expr.kind {
                    ExprKind::Name(id) if id.name == "unbounded" && !own => Some(None),
                    // SQLite takes offsets up to the largest i64
                    ExprKind::Number(s) => s.parse::<i64>().ok().map(|n| Some(n as u64)),
                    _ => None,
                };
                let Some(n) = n else {
                    self.emit(
                        Diagnostic::error("E0353", format!("`{}:` takes a row count or `unbounded`", an.name))
                            .primary(a.expr.span.clone(), "expected a non-negative integer literal or `unbounded`")
                            .help("e.g. `sum(.Total).over(order_by: .InvoiceDate, preceding: 2)`: this row and the two before it"),
                    );
                    ok = false;
                    continue;
                };
                let f = frame.get_or_insert((Some(0), Some(0)));
                if an.name == "preceding" { f.0 = n } else { f.1 = n }
                continue;
            }
            let items: Vec<&'p Expr> = match &a.expr.kind {
                ExprKind::List(items) => items.iter().collect(),
                _ => vec![&a.expr],
            };
            if items.is_empty() {
                self.emit(Diagnostic::error("E0353", format!("`{}` needs at least one key", an.name)).primary(a.expr.span.clone(), "empty list"));
                ok = false;
                continue;
            }
            for e in items {
                if an.name == "order_by" {
                    match self.order_key(e, &inner) {
                        Some(k) => order.push(k),
                        None => ok = false,
                    }
                    continue;
                }
                match self.scalar(e, Some(&inner)) {
                    Some(t) if !t.ty.is_error() && self.row_dependent(&t, "a partition key") => {
                        if matches!(t.ty.base, Base::Json) {
                            self.emit(Diagnostic::error("E0316", "cannot partition by `Json` values").primary(t.span.clone(), "Json"));
                            ok = false;
                        }
                        else {
                            partition.push(t);
                        }
                    }
                    _ => ok = false,
                }
            }
        }
        // the function
        let fname_s = fname.name.as_str();
        let fspan = recv.span.clone();
        let result = if AGGREGATES.contains(&fname_s) {
            // the frame always contains the current row, so only a nullable argument gives NULL
            let over_groups = inner.agg == AggCtx::Grouped;
            let mut agg_row = inner.clone();
            agg_row.agg = AggCtx::Grouped;
            self.aggregate_in(fname, fargs, fspan.clone(), Some(&agg_row), over_groups).and_then(|t| match t.kind {
                TKind::Agg { func, .. } if func.is_distinct() => {
                    self.emit(Diagnostic::error("E0353", format!("`{fname_s}(...)` cannot be a window function")).primary(fspan, "DISTINCT aggregate").note("SQLite does not support DISTINCT in window aggregates"));
                    None
                }
                TKind::Agg { func, arg } => Some((WinFunc::Agg(func), arg.map(|a| vec![*a]).unwrap_or_default(), t.ty)),
                _ => None,
            })
        }
        else {
            self.window_func(fname, fargs, fspan, &inner)
        };
        let (func, fargs, ty) = result?;
        if !ok {
            return None;
        }
        if !matches!(func, WinFunc::Agg(_)) && order.is_empty() {
            let at = sp.end - 1;
            let d = Diagnostic::error("E0353", format!("`{fname_s}(...)` needs `order_by:` in `.over(...)`")).primary(sp, "no order").note("without an order, which row comes first is arbitrary");
            let d = if args.is_empty() { d.suggest("order the window", at..at, "order_by: <key>", Applicability::HasPlaceholders) } else { d.help("add `order_by: <key>`") };
            self.emit(d);
            return None;
        }
        if frame.is_some() && (order.is_empty() || !matches!(func, WinFunc::Agg(_) | WinFunc::FirstValue)) {
            let why = if order.is_empty() { "rows before and after need an order: add `order_by:`" } else { "only aggregates and `first_value` read a frame of rows" };
            self.emit(Diagnostic::error("E0353", format!("`preceding:` / `following:` cannot be used with this `{fname_s}(...)`")).primary(sp, "frame not allowed").note(why));
            return None;
        }
        Some(texpr(TKind::Window(Box::new(Window { func, args: fargs, partition, order, frame })), ty, sp))
    }

    fn window_func(&mut self, name: &Ident, args: &'p [Arg], sp: Span, row: &Row) -> Option<(WinFunc, Vec<TExpr>, Ty)> {
        let n = name.name.as_str();
        if !self.no_as(name, args) {
            return None;
        }
        match n {
            "row_number" | "rank" | "dense_rank" | "percent_rank" | "cume_dist" => {
                if !self.arg_count(name, args, 0, &sp) {
                    return None;
                }
                let (f, base) = match n {
                    "row_number" => (WinFunc::RowNumber, Base::I64),
                    "rank" => (WinFunc::Rank, Base::I64),
                    "dense_rank" => (WinFunc::DenseRank, Base::I64),
                    "percent_rank" => (WinFunc::PercentRank, Base::F64),
                    _ => (WinFunc::CumeDist, Base::F64),
                };
                Some((f, Vec::new(), Ty::new(base)))
            }
            "ntile" => {
                if !self.arg_count(name, args, 1, &sp) {
                    return None;
                }
                let k = self.int_arg(&args[0].expr, Some(row), "the number of groups of `ntile`", 1, i64::MAX)?;
                Some((WinFunc::Ntile(k as u64), Vec::new(), Ty::new(Base::I64)))
            }
            "first_value" => {
                if !self.arg_count(name, args, 1, &sp) {
                    return None;
                }
                let x = self.scalar(&args[0].expr, Some(row))?;
                if x.ty.is_error() {
                    return None;
                }
                let ty = x.ty.clone();
                Some((WinFunc::FirstValue, vec![x], ty))
            }
            // lag / lead
            _ => {
                if args.is_empty() || args.len() > 3 {
                    self.emit(Diagnostic::error("E0308", format!("`{n}` takes 1 to 3 arguments but {} {} given", args.len(), if args.len() == 1 { "was" } else { "were" })).primary(sp, format!("expected `{n}(x)`, `{n}(x, offset)` or `{n}(x, offset, default)`")));
                    return None;
                }
                let x = self.scalar(&args[0].expr, Some(row))?;
                if x.ty.is_error() {
                    return None;
                }
                let k = match args.get(1) {
                    Some(a) => self.int_arg(&a.expr, Some(row), &format!("the offset of `{n}`"), 0, i64::MAX)? as u64,
                    None => 1,
                };
                let mut out = vec![x];
                let mut ty = out[0].ty.clone();
                if let Some(a) = args.get(2).filter(|a| !matches!(a.expr.kind, ExprKind::Null)) {
                    let d = self.scalar(&a.expr, Some(row))?;
                    if d.ty.is_error() {
                        return None;
                    }
                    if !d.ty.base.same_kind(&ty.base) {
                        self.emit(
                            Diagnostic::error("E0301", format!("the default of `{n}` must be `{}`, found `{}`", ty.base, d.ty))
                                .primary(d.span.clone(), format!("this is `{}`", d.ty))
                                .secondary(out[0].span.clone(), format!("this is `{}`", ty)),
                        );
                        return None;
                    }
                    if let Some(b) = super::scalar::text_union(&[&out[0], &d]) {
                        ty.base = b;
                    }
                    ty.nullable |= d.ty.nullable;
                    out.push(d);
                }
                else if k > 0 || args.len() == 3 {
                    // the first (or last) rows of a partition have no row at that offset
                    ty.nullable = true;
                }
                let f = if n == "lag" { WinFunc::Lag(k) } else { WinFunc::Lead(k) };
                Some((f, out, ty))
            }
        }
    }
}
