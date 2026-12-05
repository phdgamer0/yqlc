//! Scalar expressions: literals, operators, functions and methods on values.
use super::*;

impl<'p> Checker<'p, '_> {
    /// Checks an expression that must be a scalar value. Returns None after reporting an error.
    pub(super) fn scalar(&mut self, e: &'p Expr, row: Option<&Row>) -> Option<TExpr> {
        let t = self.scalar_unnarrowed(e, row)?;
        Some(self.narrow(t, row))
    }

    fn scalar_unnarrowed(&mut self, e: &'p Expr, row: Option<&Row>) -> Option<TExpr> {
        let sp = e.span.clone();
        match &e.kind {
            ExprKind::Number(text) => self.number(text, &sp, false),
            ExprKind::Str(s) => {
                if s.contains('\0') {
                    self.emit(Diagnostic::error("E0313", "string literals cannot contain NUL characters").primary(sp, "contains `\\0`"));
                    return None;
                }
                let n = s.chars().count() as u64;
                Some(texpr(TKind::Str(s.clone()), Ty::new(Base::Str(Some(n))), sp))
            }
            ExprKind::Date(s) => self.date_lit(s, sp),
            ExprKind::Time(s) => self.time_lit(s, sp),
            ExprKind::DateTime(s) => self.datetime_lit(s, sp),
            ExprKind::Uuid(s) => self.uuid_lit(s, sp),
            ExprKind::Bytes(s) => Some(texpr(TKind::Bytes(s.as_bytes().to_vec()), Ty::new(Base::Bytes), sp)),
            ExprKind::Bool(b) => Some(texpr(TKind::Bool(*b), Ty::bool(), sp)),
            ExprKind::Null => {
                self.emit(
                    Diagnostic::error("E0302", "`null` can only be used where a nullable value is expected")
                        .primary(sp, "no nullable value is expected here")
                        .help("to test for NULL use `.is_null()` / `.is_some()`; to replace NULL use `x ?? default`"),
                );
                None
            }
            ExprKind::Column(id) => self.column(id, &sp, row),
            ExprKind::Unary { op, expr } => self.unary(*op, expr, sp, row),
            ExprKind::Binary { op, lhs, rhs } => self.binary(*op, lhs, rhs, sp, row),
            ExprKind::Call { name, args } if !self.fns.contains_key(&name.name) || self.locals.contains_key(&name.name) => self.call(name, args, sp, row),
            ExprKind::Lambda { .. } | ExprKind::Tuple(_) => {
                self.emit(
                    Diagnostic::error("E0312", "a lambda can only be passed directly to a query method")
                        .primary(sp, "not allowed here")
                        .help("e.g. `.where((t, a) => t.AlbumId == a.AlbumId)`"),
                );
                None
            }
            ExprKind::List(_) => {
                self.emit(
                    Diagnostic::error("E0312", "list literals can only be used with `.in([...])`")
                        .primary(sp, "unexpected list")
                        .help("e.g. `.TrackId.in([1, 2, 3])`"),
                );
                None
            }
            ExprKind::Raw { ty, args } => self.raw(ty, args, sp, row),
            ExprKind::If { branches, otherwise } => self.if_expr(branches, otherwise, sp, row),
            ExprKind::Match { scrutinee, arms } => self.match_expr(scrutinee, arms, sp, row),
            ExprKind::Record(_) => {
                self.emit(
                    Diagnostic::error("E0312", "a record `{ … }` can only be passed to `.insert(...)` or `.update(...)`")
                        .primary(sp, "not allowed here")
                        .help("e.g. `DB.Genre.insert({ GenreId: 30, Name: \"x\" })`"),
                );
                None
            }
            // Names, members, method calls, fn calls and parentheses are resolved by `expr`, which
            // sends everything else back here. The list is explicit so that a new kind of
            // expression can never bounce between the two forever.
            ExprKind::Name(_)
            | ExprKind::Member { .. }
            | ExprKind::Method { .. }
            | ExprKind::Call { .. }
            | ExprKind::Paren(_)
            | ExprKind::CreateTable(_)
            | ExprKind::CreateTrigger(_)
            | ExprKind::TriggerIf { .. }
            | ExprKind::AddColumn { .. }
            | ExprKind::Error => match self.expr(e, row) {
                Val::Scalar(t) => Some(t),
                Val::Error => None,
                Val::Query(q) => self.scalar_subquery(*q, sp, row),
                Val::Table { .. } => {
                    self.emit(
                        Diagnostic::error("E0312", "expected a value, found a table")
                            .primary(sp, "this is a table")
                            .help("a query used as a value selects one column and returns at most one row, e.g. `Music.Album.where(.AlbumId == t.AlbumId).select(.Title).first()`"),
                    );
                    None
                }
                Val::Db(name) => {
                    self.emit(Diagnostic::error("E0312", format!("expected a value, found database `{name}`")).primary(sp, "this is a database handle"));
                    None
                }
                Val::RowRef(_) | Val::OuterRef(..) => {
                    self.emit(
                        Diagnostic::error("E0312", "expected a value, found a whole row")
                            .primary(sp, "this is a row")
                            .help(format!("pick a column, e.g. `{}.Name`", self.text(&e.span))),
                    );
                    None
                }
            },
        }
    }

    pub(super) fn number(&mut self, text: &str, sp: &Span, negated: bool) -> Option<TExpr> {
        let (digits, suffix) = match text.find(|c: char| c.is_ascii_alphabetic()) {
            Some(i) => (&text[..i], &text[i..]),
            None => (text, ""),
        };
        let is_float = digits.contains('.');
        let sign = if negated { "-" } else { "" };
        match suffix {
            "" | "i64" | "i32" if !is_float => {
                let v: Option<i128> = digits.parse::<i128>().ok().map(|v| if negated { -v } else { v });
                let (lo, hi, base) = if suffix == "i32" { (i32::MIN as i128, i32::MAX as i128, Base::I32) } else { (i64::MIN as i128, i64::MAX as i128, Base::I64) };
                match v {
                    Some(v) if v >= lo && v <= hi => Some(texpr(TKind::Int(v as i64), Ty::new(base), sp.clone())),
                    _ => {
                        self.emit(
                            Diagnostic::error("E0313", format!("integer literal `{sign}{digits}` is out of range for `{base}`"))
                                .primary(sp.clone(), format!("`{base}` holds {lo} ..= {hi}")),
                        );
                        None
                    }
                }
            }
            "" | "f64" => {
                let lit = if is_float { format!("{sign}{digits}") } else { format!("{sign}{digits}.0") };
                if !lit.parse::<f64>().is_ok_and(f64::is_finite) {
                    self.emit(Diagnostic::error("E0313", "float literal is out of range for `f64`").primary(sp.clone(), "too large"));
                    return None;
                }
                Some(texpr(TKind::Float(lit), Ty::new(Base::F64), sp.clone()))
            }
            "d" => Some(texpr(TKind::Decimal(format!("{sign}{digits}")), Ty::new(Base::Decimal), sp.clone())),
            _ => {
                self.emit(
                    Diagnostic::error("E0313", format!("`{suffix}` suffix cannot be used on `{digits}`"))
                        .primary(sp.clone(), "integer suffix on a fractional number")
                        .help(format!("use `{digits}` (f64) or `{digits}d` (Decimal)")),
                );
                None
            }
        }
    }

    pub(super) fn date_parts(s: &str) -> Option<(u32, u32, u32)> {
        let b = s.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let y: u32 = s[0..4].parse().ok()?;
        let m: u32 = s[5..7].parse().ok()?;
        let d: u32 = s[8..10].parse().ok()?;
        if !s[0..4].bytes().all(|c| c.is_ascii_digit()) || !s[5..7].bytes().all(|c| c.is_ascii_digit()) || !s[8..10].bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let leap = (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
        let dim = match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        (1..=dim).contains(&d).then_some((y, m, d))
    }

    pub(super) fn time_ok(s: &str) -> bool {
        let (hms, frac) = match s.split_once('.') {
            Some((a, f)) => (a, Some(f)),
            None => (s, None),
        };
        let b = hms.as_bytes();
        if b.len() != 8 || b[2] != b':' || b[5] != b':' || !hms.bytes().enumerate().all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit()) {
            return false;
        }
        let h: u32 = hms[0..2].parse().unwrap_or(99);
        let m: u32 = hms[3..5].parse().unwrap_or(99);
        let sec: u32 = hms[6..8].parse().unwrap_or(99);
        let frac_ok = frac.is_none_or(|f| !f.is_empty() && f.len() <= 9 && f.bytes().all(|c| c.is_ascii_digit()) && f.trim_end_matches('0').len() <= 3);
        h < 24 && m < 60 && sec < 60 && frac_ok
    }

    pub(super) fn bad_literal(&mut self, kind: &str, sp: Span, expected: &str) -> Option<TExpr> {
        self.emit(Diagnostic::error("E0006", format!("invalid {kind} literal")).primary(sp, format!("expected {expected}")));
        None
    }

    pub(super) fn date_lit(&mut self, s: &str, sp: Span) -> Option<TExpr> {
        match Self::date_parts(s) {
            Some(_) => Some(texpr(TKind::Date(s.to_string()), Ty::new(Base::Date), sp)),
            None => self.bad_literal("date", sp, "a real calendar date as `YYYY-MM-DD`"),
        }
    }

    /// Canonical text for a time: trailing zeros of the fraction are removed (`12:00:00.500` ->
    /// `12:00:00.5`, `12:00:00.000` -> `12:00:00`) so equal instants compare equal as text.
    pub(super) fn canonical_time(s: &str) -> String {
        match s.split_once('.') {
            Some((hms, frac)) => {
                // milliseconds, as SQLite's `strftime('%f')` writes them; none when they are zero
                let f = frac.trim_end_matches('0');
                if f.is_empty() { hms.to_string() } else { format!("{hms}.{f:0<3}") }
            }
            None => s.to_string(),
        }
    }

    pub(super) fn time_lit(&mut self, s: &str, sp: Span) -> Option<TExpr> {
        if Self::time_ok(s) { Some(texpr(TKind::Time(Self::canonical_time(s)), Ty::new(Base::Time), sp)) } else { self.bad_literal("time", sp, "`HH:MM:SS` or `HH:MM:SS.fff` (24-hour, at most milliseconds)") }
    }

    pub(super) fn datetime_lit(&mut self, s: &str, sp: Span) -> Option<TExpr> {
        let ok = s.len() > 11 && matches!(s.as_bytes()[10], b'T' | b' ') && Self::date_parts(&s[..10]).is_some() && Self::time_ok(&s[11..]);
        if ok {
            let norm = format!("{} {}", &s[..10], Self::canonical_time(&s[11..]));
            Some(texpr(TKind::DateTime(norm), Ty::new(Base::DateTime), sp))
        }
        else {
            self.bad_literal("datetime", sp, "`YYYY-MM-DDTHH:MM:SS[.fff]` (a space instead of `T` also works)")
        }
    }

    pub(super) fn uuid_lit(&mut self, s: &str, sp: Span) -> Option<TExpr> {
        let groups: Vec<&str> = s.split('-').collect();
        let ok = groups.len() == 5 && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| g.len() == n && g.bytes().all(|c| c.is_ascii_hexdigit()));
        // the canonical text form is lowercase (RFC 9562), so equal UUIDs compare equal as text
        if ok { Some(texpr(TKind::Uuid(s.to_ascii_lowercase()), Ty::new(Base::Uuid), sp)) } else { self.bad_literal("uuid", sp, "`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (hex)") }
    }

    // ----- scalars ----------------------------------------------------------------------------

    /// Filters and ordering keys must depend on the row; constants are mistakes (and in SQL,
    /// `ORDER BY 1` would even mean "the first output column").
    pub(super) fn row_dependent(&mut self, t: &TExpr, what: &str) -> bool {
        if t.has_column() || t.has_agg() {
            return true;
        }
        self.emit(
            Diagnostic::error("E0320", format!("{what} does not depend on the row"))
                .primary(t.span.clone(), "this is the same for every row")
                .help("refer to a column of the row, e.g. `.Col`"),
        );
        false
    }

    pub(super) fn expect_bool(&mut self, t: &TExpr, what: &str) -> bool {
        if t.ty.is_error() {
            return false;
        }
        if t.ty.base != Base::Bool {
            self.emit(Diagnostic::error("E0301", format!("{what} must be `bool`, found `{}`", t.ty)).primary(t.span.clone(), format!("this is `{}`", t.ty)));
            return false;
        }
        if t.ty.nullable {
            let sp = t.span.clone();
            let txt = self.text(&sp).to_string();
            self.emit(
                Diagnostic::error("E0302", format!("{what} must be `bool`, found `bool?`"))
                    .primary(sp.clone(), "may be NULL")
                    .note("in SQL a NULL condition silently drops the row; YQL makes you decide")
                    .suggest("treat NULL as false", sp, format!("({txt} ?? false)"), Applicability::MaybeIncorrect),
            );
            return false;
        }
        true
    }

    /// Reports a nullable operand where a non-null one is required.
    pub(super) fn not_null(&mut self, t: &TExpr, ctx: &str) -> bool {
        if !t.ty.nullable || t.ty.is_error() {
            return true;
        }
        let sp = t.span.clone();
        let txt = self.text(&sp).to_string();
        let base = t.ty.base.clone();
        let default = match base {
            Base::I32 | Base::I64 => "0",
            Base::F64 => "0.0",
            Base::Decimal => "0d",
            Base::Str(_) => "\"\"",
            Base::Bool => "false",
            _ => "<default>",
        };
        let app = if default == "<default>" { Applicability::HasPlaceholders } else { Applicability::MaybeIncorrect };
        let division = matches!(t.unguarded().kind, TKind::Binary { op: BinOp::Div | BinOp::FloorDiv | BinOp::Mod, .. });
        let d = Diagnostic::error("E0302", format!("`{}` may be NULL and cannot be used {ctx}", t.ty)).primary(sp.clone(), format!("this is `{}`", t.ty));
        let d = if division {
            d.note("SQL gives NULL when dividing by zero, and the divisor is not known to be nonzero")
                .suggest("provide a value for a zero divisor", sp, format!("({txt} ?? {default})"), app)
                .help("a divisor whose CHECK constraint excludes 0 (e.g. `CHECK (x > 0)`), a nonzero literal or `count()` of a group gives a result that is never NULL")
        }
        else {
            d.note("NULL never compares equal to anything in SQL, so rows would silently disappear or produce NULL")
                .suggest("provide a default for NULL", sp, format!("({txt} ?? {default})"), app)
                .help("or test it first: values are not NULL after `x.is_some() && …`, in `if x.is_some() { … }`, and after `.where(x.is_some())`")
        };
        self.emit(d);
        false
    }

    /// Suggests a typed literal when a literal's type does not match the other operand.
    pub(super) fn literal_fix(&self, lit: &TExpr, want: &Base) -> Option<String> {
        match (&lit.kind, want) {
            (TKind::Int(v), Base::Decimal) => Some(format!("{v}d")),
            (TKind::Float(f), Base::Decimal) => Some(format!("{}d", f.strip_suffix(".0").unwrap_or(f))),
            (TKind::Int(v), Base::F64) => Some(format!("{v}.0")),
            (TKind::Int(v), Base::I32) if i32::try_from(*v).is_ok() => Some(format!("{v}i32")),
            (TKind::Int(v), Base::I64) => Some(v.to_string()),
            (TKind::Float(f), Base::I64) => f.strip_suffix(".0").filter(|i| i.parse::<i64>().is_ok()).map(str::to_string),
            (TKind::Float(f), Base::I32) => f.strip_suffix(".0").filter(|i| i.parse::<i32>().is_ok()).map(|i| format!("{i}i32")),
            (TKind::Decimal(d), Base::I64) if !d.contains('.') => Some(d.clone()),
            (TKind::Decimal(d), Base::I32) if !d.contains('.') && d.parse::<i32>().is_ok() => Some(format!("{d}i32")),
            (TKind::Decimal(d), Base::F64) => Some(if d.contains('.') { d.clone() } else { format!("{d}.0") }),
            _ => None,
        }
    }

    pub(super) fn mismatch(&mut self, op: BinOp, l: &TExpr, r: &TExpr) {
        let mut d = Diagnostic::error("E0301", format!("mismatched types: `{}` {} `{}`", l.ty, op.symbol(), r.ty))
            .primary(r.span.clone(), format!("this is `{}`", r.ty))
            .secondary(l.span.clone(), format!("this is `{}`", l.ty))
            .note("YQL never converts types implicitly");
        // `.x ?? "a" == "b"` is `.x ?? ("a" == "b")`: `??` binds less tightly than comparisons
        if op == BinOp::Coalesce
            && let TKind::Binary { op: cmp, lhs: a, rhs: b } = &r.kind
            && cmp.is_comparison()
            && l.ty.base != Base::Bool
        {
            let fixed = format!("({} ?? {}) {} {}", self.text(&l.span), self.text(&a.span), cmp.symbol(), self.text(&b.span));
            self.emit(d.note("`??` binds less tightly than comparisons").suggest("add parentheses", l.span.start..r.span.end, fixed, Applicability::MachineApplicable));
            return;
        }
        let fix = if is_lit(r) { self.literal_fix(r, &l.ty.base).map(|f| (r.span.clone(), f)) } else { None }
            .or_else(|| if is_lit(l) { self.literal_fix(l, &r.ty.base).map(|f| (l.span.clone(), f)) } else { None });
        match fix {
            Some((s, f)) => d = d.suggest(format!("write the literal as `{f}`"), s, f, Applicability::MachineApplicable),
            None => {
                if l.ty.base.is_numeric() && r.ty.base.is_numeric() {
                    // convert the value that is not a literal, to the literal's type: `f64(.x) + 1.5`
                    let (target, to) = if is_lit(r) && !is_lit(l) { (l, &r.ty.base) } else { (r, &l.ty.base) };
                    let ctor = match to {
                        Base::I32 => "i32",
                        Base::I64 => "i64",
                        Base::F64 => "f64",
                        _ => "Decimal",
                    };
                    let txt = self.text(&target.span).to_string();
                    d = d.suggest(format!("convert explicitly with `{ctor}(...)`"), target.span.clone(), format!("{ctor}({txt})"), Applicability::MaybeIncorrect);
                }
            }
        }
        self.emit(d);
    }

    /// Decimal `+ - * /` on constants is computed exactly here (`/` only when the quotient ends), at every optimizer level. Decimal
    /// arithmetic that involves a column runs in floating point on SQLite, so it gets a warning.
    pub(super) fn decimal_arith(&mut self, e: TExpr, row: Option<&Row>) -> TExpr {
        let TKind::Binary { op, lhs, rhs } = &e.kind else { return e };
        if e.ty.base != Base::Decimal || !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
            return e;
        }
        if let (TKind::Decimal(a), TKind::Decimal(b)) = (&lhs.kind, &rhs.kind) {
            let (a, b) = (Dec::parse(a), Dec::parse(b));
            let exact = a.zip(b).and_then(|(a, b)| match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                _ => a.checked_div(b),
            });
            if let Some(v) = exact {
                return texpr(TKind::Decimal(v.to_text()), e.ty.clone(), e.span.clone());
            }
            if *op == BinOp::Div && row.is_some_and(|r| r.dialect == Dialect::Sqlite) {
                self.emit(
                    Diagnostic::lint(Lint::InexactDecimal, "this `Decimal` division has no exact result")
                        .primary(e.span.clone(), "the quotient does not end, e.g. 1 / 3 = 0.333…")
                        .note("SQLite computes it in floating point")
                        .help("if a rounded value is fine here, silence this with `#allow(inexact_decimal, \"<why>\")`"),
                );
                return e;
            }
        }
        let inner_warned = |x: &TExpr| matches!(&x.kind, TKind::Binary { op, .. } if x.ty.base == Base::Decimal && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div));
        if row.is_some_and(|r| r.dialect == Dialect::Sqlite) && !inner_warned(lhs) && !inner_warned(rhs) {
            self.emit(
                Diagnostic::lint(Lint::InexactDecimal, "this `Decimal` arithmetic is not exact on SQLite")
                    .primary(e.span.clone(), "the result might not be the one you are expecting")
                    .note("SQLite has no exact decimal type and computes this in floating point, e.g. 0.1 + 0.2 = 0.30000000000000004")
                    .note("constant expressions like `0.1d + 0.2d` are computed exactly by yqlc; only values from columns are affected")
                    .help("for money, store whole cents in an `i64` column and divide only for display")
                    .help("compare results with a tolerance, e.g. `.between(x - 0.005d, x + 0.005d)`, instead of `==`")
                    .help("if small rounding errors are fine here, silence this with `#allow(inexact_decimal, \"<why>\")`"),
            );
        }
        e
    }

    pub(super) fn unary(&mut self, op: UnOp, inner: &'p Expr, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        if op == UnOp::Neg
            && let ExprKind::Number(text) = &inner.kind {
                return self.number(text, &sp, true);
            }
        let t = self.scalar(inner, row)?;
        if t.ty.is_error() {
            return None;
        }
        match op {
            UnOp::Neg => {
                if !t.ty.base.is_numeric() {
                    self.emit(Diagnostic::error("E0316", format!("cannot negate `{}`", t.ty)).primary(t.span.clone(), "not a number"));
                    return None;
                }
                if !self.not_null(&t, "in arithmetic") {
                    return None;
                }
            }
            UnOp::Not => {
                if !self.expect_bool(&t, "the operand of `!`") {
                    return None;
                }
            }
        }
        let ty = t.ty.clone();
        if op == UnOp::Neg && ty.base.is_integer() && !matches!(t.kind, TKind::Int(_)) {
            let mut e = texpr(TKind::Unary { op, expr: Box::new(t) }, ty, sp);
            self.prove_fits(&mut e, row);
            return Some(e);
        }
        if let (UnOp::Neg, TKind::Decimal(d)) = (op, &t.kind)
            && let Some(n) = Dec::parse(d).and_then(Dec::checked_neg) {
                return Some(texpr(TKind::Decimal(n.to_text()), ty, sp));
            }
        if let (UnOp::Neg, TKind::Int(v)) = (op, &t.kind) {
            let neg = v.checked_neg().filter(|n| ty.base != Base::I32 || i32::try_from(*n).is_ok());
            return match neg {
                Some(n) => Some(texpr(TKind::Int(n), ty, sp)),
                None => {
                    self.emit(Diagnostic::error("E0313", "integer overflow in constant expression").primary(sp, format!("does not fit in `{}`", ty.base)));
                    None
                }
            };
        }
        Some(texpr(TKind::Unary { op, expr: Box::new(t) }, ty, sp))
    }

    pub(super) fn binary(&mut self, op: BinOp, le: &'p Expr, re: &'p Expr, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        if op == BinOp::Coalesce {
            return self.coalesce(le, re, sp, row);
        }
        if let Some(r) = self.interval_arith(op, le, re, &sp, row) {
            return r;
        }
        if op.is_comparison() && matches!(op, BinOp::Eq | BinOp::Neq)
            && let Some(d) = self.null_comparison(op, le, re, &sp) {
                self.emit(d);
                return None;
            }
        // only this comparison may use the join-key exception, never comparisons nested inside it
        let join_row = row.filter(|r| r.on_cond).map(|r| Row { on_cond: false, ..r.clone() });
        let operand_row = join_row.as_ref().or(row);
        let l = self.scalar(le, operand_row);
        // the right operand of `&&` (`||`) matters only when the left one is true (false)
        let narrowed = match (&l, operand_row) {
            (Some(l), Some(r)) if matches!(op, BinOp::And | BinOp::Or) => Some(r.knowing(l, op == BinOp::And)),
            _ => None,
        };
        let r = self.scalar(re, narrowed.as_ref().or(operand_row));
        let (l, r) = (l?, r?);
        if l.ty.is_error() || r.ty.is_error() {
            return None;
        }
        let ty = match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod => {
                for t in [&l, &r] {
                    if !t.ty.base.is_numeric() {
                        let mut d = Diagnostic::error("E0316", format!("`{}` cannot be used with `{}`", t.ty, op.symbol())).primary(t.span.clone(), "not a number");
                        if op == BinOp::Add && l.ty.base.is_str() && r.ty.base.is_str() {
                            let os = self.op_span(&l, &r, "+");
                            d = d.suggest("strings are concatenated with `++`", os, "++", Applicability::MachineApplicable);
                        }
                        if let ExprKind::Call { name, .. } = &re.kind
                            && funcs::INTERVALS.contains(&name.name.as_str())
                            && self.fns.contains_key(&name.name)
                        {
                            d = d.note(format!("`{}(...)` here calls the fn `{}` of this file, which hides the built-in interval", name.name, name.name));
                        }
                        else if matches!(l.ty.base, Base::Date | Base::DateTime) && matches!(op, BinOp::Add | BinOp::Sub) {
                            d = d.help(if op == BinOp::Sub && r.ty.base == l.ty.base { "for the days between two dates use `a.diff_days(b)`" } else { "shift a date with an interval: `x + days(n)`, `x - hours(n)`" });
                        }
                        self.emit(d);
                        return None;
                    }
                }
                if !l.ty.base.same_kind(&r.ty.base) {
                    self.mismatch(op, &l, &r);
                    return None;
                }
                if matches!(op, BinOp::FloorDiv | BinOp::Mod) && !l.ty.base.is_integer() {
                    let mut d = Diagnostic::error("E0316", format!("`{}` only works on integers, found `{}`", op.symbol(), l.ty.base)).primary(sp.clone(), "not an integer operation");
                    if op == BinOp::FloorDiv {
                        let os = self.op_span(&l, &r, "//");
                        d = d.suggest("use `/` for fractional division", os, "/", Applicability::MaybeIncorrect);
                    }
                    self.emit(d);
                    return None;
                }
                if !self.not_null(&l, "in arithmetic") | !self.not_null(&r, "in arithmetic") {
                    return None;
                }
                let mut nullable = false;
                if matches!(op, BinOp::Div | BinOp::FloorDiv | BinOp::Mod) {
                    let zero = match &r.kind {
                        TKind::Float(f) | TKind::Decimal(f) => f.parse::<f64>().is_ok_and(|v| v == 0.0),
                        _ => r.const_int() == Some(Some(0)),
                    };
                    if zero {
                        self.emit(Diagnostic::error("E0317", "division by zero").primary(r.span.clone(), "this is zero"));
                        return None;
                    }
                    // SQL returns NULL when dividing by zero, so a divisor that is not a known
                    // nonzero constant makes the result nullable.
                    nullable = !(is_lit(&r) || r.const_int().is_some() || self.nonzero(&r, row));
                }
                // Integer constants are computed here, exactly as SQLite would, so every constant
                // expression is a literal afterwards (and overflow is an error, not a silent
                // switch to floating point).
                if let (TKind::Int(a), TKind::Int(b)) = (&l.kind, &r.kind) {
                    let v = crate::optimizer::fold_int(op, *a, *b).filter(|v| l.ty.base != Base::I32 || i32::try_from(*v).is_ok());
                    return match v {
                        Some(v) => Some(texpr(TKind::Int(v), Ty::new(l.ty.base.clone()), sp)),
                        None => {
                            self.emit(Diagnostic::error("E0313", "integer overflow in constant expression").primary(sp, format!("does not fit in `{}`", l.ty.base)));
                            None
                        }
                    };
                }
                Ty { base: l.ty.base.clone(), nullable }
            }
            BinOp::Concat => {
                for t in [&l, &r] {
                    if !t.ty.base.is_str() {
                        self.emit(
                            Diagnostic::error("E0316", format!("`++` concatenates strings, found `{}`", t.ty))
                                .primary(t.span.clone(), "not a string")
                                .help("convert it first with `String(...)`"),
                        );
                        return None;
                    }
                }
                if !self.not_null(&l, "in `++`") | !self.not_null(&r, "in `++`") {
                    return None;
                }
                let len = match (&l.ty.base.as_str(), &r.ty.base.as_str()) {
                    (Base::Str(Some(a)), Base::Str(Some(b))) => a.checked_add(*b),
                    _ => None,
                };
                Ty::new(Base::Str(len))
            }
            BinOp::Eq | BinOp::Neq | BinOp::Lt | BinOp::Lte | BinOp::Gt | BinOp::Gte => {
                if !l.ty.base.same_kind(&r.ty.base) {
                    self.mismatch(op, &l, &r);
                    return None;
                }
                let ordering = !matches!(op, BinOp::Eq | BinOp::Neq);
                if ordering && !l.ty.base.is_orderable() {
                    self.emit(
                        Diagnostic::error("E0316", format!("`{}` cannot be compared with `{}`", l.ty.base, op.symbol()))
                            .primary(sp.clone(), "not orderable")
                            .note("only numbers, strings, dates and times can be ordered"),
                    );
                    return None;
                }
                if l.ty.base == Base::Json {
                    self.emit(Diagnostic::error("E0316", "`Json` values cannot be compared").primary(sp.clone(), "comparison of Json"));
                    return None;
                }
                if !ordering && !self.enum_literal(&l, &r) {
                    return None;
                }
                let join_key = op == BinOp::Eq && row.is_some_and(|r| r.on_cond) && matches!(l.unguarded().kind, TKind::Column { .. }) && matches!(r.unguarded().kind, TKind::Column { .. });
                if !join_key && (!self.not_null(&l, "in a comparison") | !self.not_null(&r, "in a comparison")) {
                    return None;
                }
                if !ordering && l.ty.base == Base::F64 {
                    self.emit(
                        Diagnostic::lint(Lint::FloatEquality, format!("comparing `f64` values with `{}`", op.symbol()))
                            .primary(sp.clone(), "floating point values are rarely exactly equal")
                            .help("compare with a tolerance, e.g. `abs(a - b) < 0.000001`, or use `Decimal`"),
                    );
                }
                Ty::bool()
            }
            BinOp::And | BinOp::Or => {
                let what = if op == BinOp::And { "an operand of `&&`" } else { "an operand of `||`" };
                if !self.expect_bool(&l, what) | !self.expect_bool(&r, what) {
                    return None;
                }
                Ty::bool()
            }
            BinOp::Coalesce | BinOp::Is | BinOp::IsNot => unreachable!("not an operator of the syntax"),
        };
        let mut e = texpr(TKind::Binary { op, lhs: Box::new(l), rhs: Box::new(r) }, ty, sp);
        if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv) {
            self.prove_fits(&mut e, row);
        }
        Some(self.decimal_arith(e, row))
    }

    /// Span of the operator token between two operands (for fix-its).
    pub(super) fn op_span(&self, l: &TExpr, r: &TExpr, op: &str) -> Span {
        let between = self.text(&(l.span.end..r.span.start));
        match between.find(op) {
            Some(i) => l.span.end + i..l.span.end + i + op.len(),
            None => l.span.end..r.span.start,
        }
    }

    pub(super) fn null_comparison(&self, op: BinOp, le: &Expr, re: &Expr, sp: &Span) -> Option<Diagnostic> {
        let other = match (&le.kind, &re.kind) {
            (_, ExprKind::Null) => le,
            (ExprKind::Null, _) => re,
            _ => return None,
        };
        let txt = self.text(&other.span);
        let txt = if is_atomic_syntax(other) { txt.to_string() } else { format!("({txt})") };
        let (method, means) = if op == BinOp::Eq { ("is_null", "is NULL") } else { ("is_some", "is not NULL") };
        Some(
            Diagnostic::error("E0302", format!("comparing with `null` using `{}`", op.symbol()))
                .primary(sp.clone(), "in SQL this is never true")
                .suggest(format!("to check whether the value {means}, use `.{method}()`"), sp.clone(), format!("{txt}.{method}()"), Applicability::MachineApplicable),
        )
    }

    pub(super) fn coalesce(&mut self, le: &'p Expr, re: &'p Expr, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        if matches!(re.kind, ExprKind::Null) {
            self.emit(Diagnostic::error("E0302", "`?? null` has no effect").primary(re.span.clone(), "the default is NULL").help("remove `?? null`"));
            return None;
        }
        let l = self.scalar(le, row);
        let r = self.scalar(re, row);
        let (l, r) = (l?, r?);
        if l.ty.is_error() || r.ty.is_error() {
            return None;
        }
        if !l.ty.base.same_kind(&r.ty.base) {
            self.mismatch(BinOp::Coalesce, &l, &r);
            return None;
        }
        if !l.ty.nullable {
            self.emit(
                Diagnostic::lint(Lint::UselessDefault, format!("`??` on a value that is never NULL (`{}`)", l.ty))
                    .primary(l.span.clone(), "this can never be NULL")
                    .suggest("remove the default", l.span.end..r.span.end, "", Applicability::MachineApplicable),
            );
        }
        let base = text_union(&[&l, &r]).unwrap_or_else(|| l.ty.base.clone());
        let ty = Ty { base, nullable: r.ty.nullable };
        Some(texpr(TKind::Binary { op: BinOp::Coalesce, lhs: Box::new(l), rhs: Box::new(r) }, ty, sp))
    }

    pub(super) fn call(&mut self, name: &Ident, args: &'p [Arg], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let n = name.name.as_str();
        if let Some(members) = self.enum_type(n) {
            return self.enum_conversion(members, args, name, sp, row);
        }
        if AGGREGATES.contains(&n) {
            return self.aggregate(name, args, sp, row);
        }
        if funcs::MILESTONE6_FUNCTIONS.contains(&n) {
            return self.milestone6_call(name, args, sp, row);
        }
        if !FUNCTIONS.contains(&n) {
            if FUTURE_FUNCTIONS.contains(&n) {
                // `raw(...)`: the result type is missing
                self.emit(
                    Diagnostic::error("E0357", "`raw` needs the type of its result")
                        .primary(name.span.clone(), "`raw<T>(...)`")
                        .help("write `raw<i64>(\"sql with {} slots\", values…)`, with the type the SQL returns"),
                );
            }
            else {
                let shown = self.written_name(n).unwrap_or(n).to_string();
                let mut d = Diagnostic::error("E0203", format!("cannot find function `{shown}`")).primary(name.span.clone(), "unknown function");
                // the file's own fns (in its names), then the built-in functions
                let own: Vec<&str> = self.fns.keys().filter_map(|f| self.written_name(f)).collect();
                if let Some(s) = did_you_mean(&shown, own.into_iter().chain(FUNCTIONS.iter().copied())) {
                    d = d.suggest(format!("did you mean `{s}`?"), name.span.clone(), s, Applicability::MaybeIncorrect);
                }
                self.emit(d);
            }
            return None;
        }
        if !self.no_as(name, args) || !self.arg_count(name, args, 1, &sp) {
            return None;
        }
        let t = self.scalar(&args[0].expr, row)?;
        if t.ty.is_error() {
            return None;
        }
        if n == "abs" {
            if !t.ty.base.is_numeric() {
                self.emit(Diagnostic::error("E0316", format!("`abs` needs a number, found `{}`", t.ty)).primary(t.span.clone(), "not a number"));
                return None;
            }
            if !self.not_null(&t, "in `abs`") {
                return None;
            }
            let min = if t.ty.base == Base::I32 { i64::from(i32::MIN) } else { i64::MIN };
            if t.const_int() == Some(Some(min)) {
                self.emit(Diagnostic::error("E0313", "integer overflow in constant expression").primary(sp, format!("`abs` of the smallest `{}` does not fit", t.ty.base)));
                return None;
            }
            let ty = t.ty.clone();
            // abs(-2147483648) is 2147483648, outside i32 (an i64 overflow is an error in SQLite)
            let may_leave_i32 = ty.base == Base::I32 && self.int_range(&t, row).is_none_or(|(lo, _)| lo <= i128::from(i32::MIN));
            let abs = texpr(TKind::Func { func: Func::Abs, args: vec![t] }, ty.clone(), sp.clone());
            if may_leave_i32 {
                return Some(texpr(TKind::guard(abs, Check::I32, "integer overflow (i32)".to_string(), None), ty, sp));
            }
            return Some(abs);
        }
        let to = match n {
            "i32" => Base::I32,
            "i64" => Base::I64,
            "f64" => Base::F64,
            "Decimal" => Base::Decimal,
            "bool" => Base::Bool,
            "Bytes" => Base::Bytes,
            "Uuid" => Base::Uuid,
            "Json" => Base::Json,
            _ => Base::Str(None),
        };
        if t.ty.base.same_kind(&to) {
            let inner = self.text(&args[0].expr.span).to_string();
            let inner = if is_atomic_syntax(&args[0].expr) { inner } else { format!("({inner})") };
            self.emit(
                Diagnostic::error("E0319", format!("`{}` is already `{}`", self.text(&args[0].expr.span), t.ty.base))
                    .primary(sp.clone(), "redundant conversion")
                    .suggest("remove the conversion", sp, inner, Applicability::MachineApplicable),
            );
            return None;
        }
        let from = &t.ty.base;
        // text that spells a number exactly, else NULL (SQLite's CAST would turn any text into a number)
        if from.is_str() && matches!(to, Base::I64 | Base::F64 | Base::Decimal) {
            let func = match to {
                Base::I64 => Func::ParseInt,
                Base::F64 => Func::ParseReal,
                _ => Func::ParseDecimal,
            };
            if let TKind::Str(text) = &t.kind {
                let text = text.clone();
                return self.parse_number_literal(&text, &to, t, func, sp);
            }
            return Some(texpr(TKind::Func { func, args: vec![t] }, Ty { base: to, nullable: true }, sp));
        }
        let allowed = match &to {
            Base::Str(_) => !matches!(from, Base::Bytes | Base::Bool),
            Base::I64 | Base::I32 => from.is_numeric() || *from == Base::Bool,
            Base::Bool => from.is_integer(),
            Base::Bytes | Base::Uuid | Base::Json => from.is_str(),
            _ => from.is_numeric(),
        };
        if !allowed {
            let why = match (&to, from) {
                (Base::Bool, _) => "only integers convert to `bool` (0 is false, anything else true); for text, compare it: `x == \"true\"`",
                (Base::Bytes | Base::Uuid | Base::Json, _) => "only text converts to this type",
                (Base::Str(_), Base::Bytes) => "bytes are not necessarily valid text",
                (Base::Str(_), Base::Bool) => "write the text you want: `if b { \"yes\" } else { \"no\" }`",
                (Base::I32, Base::Str(_)) => "parse the text with `i64(x)`, which is NULL for text that is not a number, then narrow it with `i32(...)`",
                _ => "these types cannot be converted",
            };
            self.emit(Diagnostic::error("E0316", format!("cannot convert `{}` to `{to}`", t.ty)).primary(sp, "unsupported conversion").note(why));
            return None;
        }
        // text that is not a valid UUID or JSON document becomes NULL
        if matches!(to, Base::Uuid | Base::Json) {
            let func = if to == Base::Uuid { Func::ParseUuid } else { Func::ParseJson };
            return Some(texpr(TKind::Func { func, args: vec![t] }, Ty { base: to, nullable: true }, sp));
        }
        let ty = Ty { base: to.clone(), nullable: t.ty.nullable };
        // a value already known to be in the i32 range needs no check
        let in_i32 = self.int_range(&t, row).is_some_and(|(lo, hi)| lo >= i128::from(i32::MIN) && hi <= i128::from(i32::MAX));
        let narrow = to == Base::I32 && t.ty.base != Base::Bool && !in_i32;
        let cast = texpr(TKind::Cast { expr: Box::new(t), to }, ty.clone(), sp.clone());
        self.lint_money_cast(&cast);
        if narrow {
            // SQLite has only 64-bit integers: a value outside the range of i32 fails the statement
            return Some(texpr(TKind::guard(cast, Check::I32, "a number outside the range of i32".to_string(), None), ty, sp));
        }
        Some(cast)
    }

    /// `i64("42")` with a literal: computed now, by the same rules as at run time (JSON number
    /// syntax, surrounding whitespace allowed). Text that is not a number is an error. Numbers
    /// with an exponent are left to run time for `f64` and `Decimal`.
    fn parse_number_literal(&mut self, text: &str, to: &Base, t: TExpr, func: Func, sp: Span) -> Option<TExpr> {
        let s = text.trim_matches([' ', '\t', '\n', '\r']);
        let number = !s.is_empty() && serde_json::from_str::<serde_json::Value>(s).is_ok_and(|v| v.is_number());
        let plain = s.strip_prefix('-').unwrap_or(s).chars().all(|c| c.is_ascii_digit() || c == '.');
        let lit = match to {
            Base::I64 if number => s.parse::<i64>().ok().map(|v| texpr(TKind::Int(v), Ty::new(Base::I64), sp.clone())),
            Base::F64 | Base::Decimal if number && !plain => return Some(texpr(TKind::Func { func, args: vec![t] }, Ty { base: to.clone(), nullable: true }, sp)),
            Base::F64 | Base::Decimal if number && !s.parse::<f64>().is_ok_and(f64::is_finite) => None,
            Base::F64 if number => Some(texpr(TKind::Float(if s.contains('.') { s.to_string() } else { format!("{s}.0") }), Ty::new(Base::F64), sp.clone())),
            Base::Decimal if number => Some(texpr(TKind::Decimal(s.to_string()), Ty::new(Base::Decimal), sp.clone())),
            _ => None,
        };
        if lit.is_none() {
            self.emit(
                Diagnostic::error("E0313", format!("`{text:?}` is not {}", if *to == Base::I64 { "an integer that fits in `i64`" } else { "a number" }))
                    .primary(sp, "invalid constant")
                    .note("text converts to a number only when it is written like one: digits with an optional `-`, fraction and exponent (`-12`, `1.5`, `2e3`)"),
            );
        }
        lit
    }

    /// A branch value of `if` / `match`: `null` is allowed, its type comes from the other branches.
    fn branch(&mut self, e: &'p Expr, row: Option<&Row>) -> Option<Option<TExpr>> {
        if matches!(e.kind, ExprKind::Null) {
            return Some(None);
        }
        let t = self.scalar(e, row)?;
        (!t.ty.is_error()).then_some(Some(t))
    }

    /// The common type of `if` / `match` branches: the same type everywhere (string lengths may
    /// differ; the result has the longest). Nullable if any branch is nullable or `null`.
    pub(super) fn unify(&mut self, values: &[(Option<TExpr>, Span)], what: &str) -> Option<Ty> {
        let typed: Vec<&TExpr> = values.iter().filter_map(|(v, _)| v.as_ref()).collect();
        let Some(first) = typed.first() else {
            let sp = values.first().map(|v| v.1.clone()).unwrap_or(0..0);
            self.emit(Diagnostic::error("E0302", format!("every branch of this {what} is `null`")).primary(sp, "the type cannot be known").help("give at least one branch a value"));
            return None;
        };
        let mut nullable = values.iter().any(|(v, _)| v.as_ref().is_none_or(|t| t.ty.nullable));
        for t in &typed[1..] {
            if !t.ty.base.same_kind(&first.ty.base) {
                self.emit(
                    Diagnostic::error("E0301", format!("the branches of this {what} have different types: `{}` and `{}`", first.ty.base, t.ty.base))
                        .primary(t.span.clone(), format!("this is `{}`", t.ty))
                        .secondary(first.span.clone(), format!("this is `{}`", first.ty))
                        .note("every branch must produce the same type; YQL never converts implicitly"),
                );
                return None;
            }
            nullable |= t.ty.nullable;
        }
        let base = text_union(&typed).unwrap_or_else(|| first.ty.base.clone());
        Some(Ty { base, nullable })
    }

    pub(super) fn fill_nulls(values: Vec<(Option<TExpr>, Span)>, ty: &Ty) -> Vec<TExpr> {
        values.into_iter().map(|(v, sp)| v.unwrap_or_else(|| texpr(TKind::Null, ty.clone(), sp))).collect()
    }

    /// `if c { a } else if d { b } else { e }` → searched `CASE`.
    fn if_expr(&mut self, branches: &'p [(Expr, Expr)], otherwise: &'p Expr, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let mut conds = Vec::new();
        let mut values: Vec<(Option<TExpr>, Span)> = Vec::new();
        let mut ok = true;
        // a branch runs only when its condition is true and every earlier one is not
        let mut here = row.cloned();
        for (c, v) in branches {
            let cond = self.scalar(c, here.as_ref());
            let then_row = match (&cond, &here) {
                (Some(t), Some(r)) => Some(r.knowing(t, true)),
                _ => here.clone(),
            };
            match self.branch(v, then_row.as_ref()) {
                Some(t) => values.push((t, v.span.clone())),
                None => ok = false,
            }
            if let (Some(t), Some(r)) = (&cond, &here) {
                here = Some(r.knowing(t, false));
            }
            match cond {
                Some(t) if self.expect_bool(&t, "an `if` condition") => conds.push(t),
                _ => ok = false,
            }
        }
        let row = here.as_ref();
        match self.branch(otherwise, row) {
            Some(t) => values.push((t, otherwise.span.clone())),
            None => ok = false,
        }
        if !ok {
            return None;
        }
        let ty = self.unify(&values, "`if`")?;
        let mut values = Self::fill_nulls(values, &ty);
        let otherwise = values.pop().expect("else branch");
        let whens = conds.into_iter().zip(values).collect();
        Some(texpr(TKind::Case { scrutinee: None, whens, otherwise: Some(Box::new(otherwise)) }, ty, sp))
    }

    /// `match x { lit => a, …, _ => z }` → simple `CASE`.
    fn match_expr(&mut self, scrutinee: &'p Expr, arms: &'p [(Pattern, Expr)], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let x = self.scalar(scrutinee, row)?;
        if x.ty.is_error() || !self.not_null(&x, "in `match`") {
            return None;
        }
        if matches!(x.ty.base, Base::Json | Base::Bytes) {
            self.emit(Diagnostic::error("E0316", format!("cannot `match` on `{}`", x.ty)).primary(x.span.clone(), "not comparable with literals"));
            return None;
        }
        if x.ty.base == Base::F64 {
            self.emit(
                Diagnostic::lint(Lint::FloatEquality, "matching `f64` values against literals")
                    .primary(x.span.clone(), "floating point values are rarely exactly equal")
                    .help("match on a `Decimal` or an integer instead"),
            );
        }
        let mut patterns: Vec<TExpr> = Vec::new();
        let mut values: Vec<(Option<TExpr>, Span)> = Vec::new();
        let mut wildcard: Option<Span> = None;
        let mut ok = true;
        for (pat, v) in arms {
            if let Some(w) = &wildcard {
                let psp = match pat {
                    Pattern::Lit(e) => e.span.clone(),
                    Pattern::Wildcard(s) => s.clone(),
                };
                self.emit(Diagnostic::error("E0339", "unreachable `match` arm").primary(psp, "never reached").secondary(w.clone(), "`_` already matches everything"));
                ok = false;
                continue;
            }
            match pat {
                Pattern::Wildcard(s) => wildcard = Some(s.clone()),
                Pattern::Lit(e) => match self.scalar(e, row) {
                    Some(p) if p.ty.is_error() => ok = false,
                    Some(p) if !is_lit(&p) => {
                        self.emit(Diagnostic::error("E0312", "`match` patterns must be literals").primary(p.span.clone(), "not a literal").help("for conditions, use `if … { } else if … { } else { }`"));
                        ok = false;
                    }
                    Some(p) if !p.ty.base.same_kind(&x.ty.base) => {
                        self.mismatch(BinOp::Eq, &x, &p);
                        ok = false;
                    }
                    Some(p) if !self.enum_literal(&x, &p) => ok = false,
                    Some(p) => {
                        if let Some(prev) = patterns.iter().find(|q| same_literal(q, &p)) {
                            self.emit(Diagnostic::error("E0339", "unreachable `match` arm").primary(p.span.clone(), "this value is already matched").secondary(prev.span.clone(), "first match"));
                            ok = false;
                        }
                        else {
                            patterns.push(p);
                        }
                    }
                    None => ok = false,
                },
            }
            match self.branch(v, row) {
                Some(t) => values.push((t, v.span.clone())),
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        let exhaustive_bool = x.ty.base == Base::Bool && [true, false].iter().all(|b| patterns.iter().any(|p| p.kind == TKind::Bool(*b)));
        let exhaustive_enum = x.ty.base.members().is_some_and(|m| m.iter().all(|v| patterns.iter().any(|p| matches!(&p.kind, TKind::Str(s) if s == v))));
        if let (true, Some(w)) = (exhaustive_bool || exhaustive_enum, &wildcard) {
            let what = if exhaustive_bool { "`true` and `false` are already covered" } else { "every value of the enum is already covered" };
            self.emit(Diagnostic::error("E0339", "unreachable `match` arm").primary(w.clone(), what));
            return None;
        }
        if wildcard.is_none() && !exhaustive_bool && !exhaustive_enum {
            let at = sp.end - 1;
            let missing = x.ty.base.members().map(|m| m.iter().filter(|v| !patterns.iter().any(|p| matches!(&p.kind, TKind::Str(s) if s == *v))).map(|v| format!("{v:?}")).collect::<Vec<_>>());
            self.emit(
                Diagnostic::error("E0340", "this `match` does not cover every value")
                    .primary(sp.clone(), match &missing { Some(m) => format!("{} not covered", m.join(", ")), None => "no `_` arm".to_string() })
                    .note("a value that matches no arm would silently become NULL in SQL")
                    .suggest("add a catch-all arm", at..at, ", _ => <value> ", Applicability::HasPlaceholders),
            );
            return None;
        }
        let ty = self.unify(&values, "`match`")?;
        let mut values = Self::fill_nulls(values, &ty);
        // an exhaustive match on an enum: its last arm is the ELSE, so the CASE is never NULL
        let otherwise = if wildcard.is_some() || exhaustive_enum { Some(Box::new(values.pop().expect("wildcard or last arm"))) } else { None };
        if exhaustive_enum && wildcard.is_none() {
            patterns.pop();
        }
        let whens = patterns.into_iter().zip(values).collect();
        Some(texpr(TKind::Case { scrutinee: Some(Box::new(x)), whens, otherwise }, ty, sp))
    }

    /// A query used as a value: `(SELECT …)`. It must select one column and provably return at
    /// most one row; SQLite would silently take the first of several. No row gives NULL, so the
    /// value is nullable unless the query aggregates without grouping (always exactly one row).
    pub(super) fn scalar_subquery(&mut self, q: QState, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        if let Some(db) = row.map(|r| r.db.clone()).or_else(|| self.value_db.clone())
            && db != q.db
        {
            self.emit(Diagnostic::error("E0204", format!("a subquery on `{}` cannot be used in a query on `{db}`", q.db)).primary(sp, format!("this runs on `{}`", q.db)).note("a query runs on one database"));
            return None;
        }
        let correlated = q.correlated;
        self.lint_ignored_order(&q, "a query used as a value");
        let sel = self.finish_select(q, &sp, sp.end, false)?;
        if sel.cols.len() != 1 {
            self.emit(
                Diagnostic::error("E0344", format!("a query used as a value must return one column, not {}", sel.cols.len()))
                    .primary(sp, "select exactly one column with `.select(.Col)`"),
            );
            return None;
        }
        let rows = super::query::value_rows(&sel);
        if rows == super::query::ValueRows::Many {
            let at = sp.end;
            self.emit(
                Diagnostic::error("E0355", "a query used as a value must return at most one row")
                    .primary(sp, "this query may return several rows")
                    .note("SQLite would silently use the first row and drop the others")
                    .note("yqlc accepts an aggregate without `.group_by(...)`, `.first()`, `.limit(1)`, or a `.where(...)` that fixes every column of a unique key with `==`")
                    .suggest("keep one row", at..at, ".first()", Applicability::MaybeIncorrect),
            );
            return None;
        }
        let mut ty = sel.cols[0].expr.ty.clone();
        ty.nullable |= rows == super::query::ValueRows::AtMostOne;
        Some(texpr(TKind::Subquery { select: Box::new(sel), correlated }, ty, sp))
    }

    /// `raw<T>("sql {}", args…)`: SQL that yqlc does not check. The text must be a string literal
    /// that is one expression on its own; values enter only through `{}` slots. The result is
    /// checked at run time to be a `T`, like any value the database does not enforce.
    fn raw(&mut self, ty: &TypeExpr, args: &'p [Arg], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let ty = match self.resolve_type(ty)? {
            PType::Value(t) => t,
            _ => {
                self.emit(Diagnostic::error("E0208", "`raw<T>` produces a value").primary(ty.span.clone(), "a query type"));
                return None;
            }
        };
        let Some(first) = args.first() else {
            self.emit(Diagnostic::error("E0308", "`raw<T>(...)` needs the SQL text").primary(sp, "e.g. `raw<f64>(\"random()\")`"));
            return None;
        };
        let ExprKind::Str(text) = &first.expr.kind else {
            self.emit(
                Diagnostic::error("E0357", "the SQL of `raw<T>(...)` must be a string literal")
                    .primary(first.expr.span.clone(), "not a literal")
                    .note("text built at run time could carry SQL injection")
                    .help("write the SQL as a literal and pass values through `{}` slots: `raw<bool>(\"{} > 0\", x)`"),
            );
            return None;
        };
        let parts = match raw_parts(text) {
            Ok(p) => p,
            Err(why) => {
                self.emit(Diagnostic::error("E0357", "invalid `raw<T>(...)` SQL").primary(first.expr.span.clone(), why).note("the text must be one SQL expression; values go through `{}` slots"));
                return None;
            }
        };
        if parts.len() != args.len() {
            self.emit(
                Diagnostic::error("E0308", format!("the SQL has {} slot{} but {} value{} given", parts.len() - 1, if parts.len() == 2 { "" } else { "s" }, args.len() - 1, if args.len() == 2 { " was" } else { "s were" }))
                    .primary(sp, "each `{}` takes one value"),
            );
            return None;
        }
        let mut vals = Vec::new();
        for a in &args[1..] {
            vals.push(self.scalar(&a.expr, row)?);
        }
        self.emit(Diagnostic::lint(Lint::RawSql, "`raw<T>(...)` is SQL that yqlc does not check").primary(sp.clone(), "unchecked SQL").note(format!("its result is checked at run time to be `{ty}`")));
        let raw = texpr(TKind::Raw { parts, args: vals }, ty.clone(), sp.clone());
        let check = match Check::for_type(&ty.base) {
            Some(c) => c,
            None if !ty.nullable => Check::NotNull,
            None => return Some(raw),
        };
        Some(texpr(TKind::guard(raw, check, format!("raw SQL returned a value that is not {ty}"), None), ty, sp))
    }

    /// `x.in(query)`: membership in the single column of a subquery.
    fn in_subquery(&mut self, t: TExpr, arg: &'p Expr, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        let before = self.outer_hits;
        let q = match self.expr(arg, row) {
            Val::Query(q) => *q,
            Val::Table { db, table, span } => self.new_query(db, table, span),
            Val::Error => return None,
            _ => {
                self.emit(Diagnostic::error("E0312", "`.in(...)` takes a list `[a, b]` or a query").primary(arg.span.clone(), "neither"));
                return None;
            }
        };
        let correlated = self.outer_hits > before || q.correlated;
        if let Some(db) = row.map(|r| r.db.clone()).or_else(|| self.value_db.clone())
            && db != q.db
        {
            self.emit(Diagnostic::error("E0204", format!("a subquery on `{}` cannot be used in a query on `{db}`", q.db)).primary(arg.span.clone(), format!("this runs on `{}`", q.db)).note("a query runs on one database"));
            return None;
        }
        self.lint_ignored_order(&q, "the subquery of `.in(...)`");
        let sel = self.finish_select(q, &arg.span, arg.span.end, false)?;
        if sel.cols.len() != 1 {
            self.emit(
                Diagnostic::error("E0344", format!("the subquery of `.in(...)` must return one column, not {}", sel.cols.len()))
                    .primary(arg.span.clone(), "select exactly one column with `.select(.Col)`"),
            );
            return None;
        }
        let col = &sel.cols[0].expr;
        if !col.ty.base.same_kind(&t.ty.base) {
            self.mismatch(BinOp::Eq, &t, col);
            return None;
        }
        if t.ty.base == Base::Json {
            self.emit(Diagnostic::error("E0316", "`Json` values cannot be compared").primary(t.span.clone(), "Json"));
            return None;
        }
        let skip_nulls = col.ty.nullable;
        Some(texpr(TKind::InSubquery { expr: Box::new(t), select: Box::new(sel), skip_nulls, correlated }, Ty::bool(), sp))
    }

    pub(super) fn aggregate(&mut self, name: &Ident, args: &'p [Arg], sp: Span, row: Option<&Row>) -> Option<TExpr> {
        self.aggregate_in(name, args, sp, row, false)
    }

    /// `over_groups`: the aggregate is a window over the groups of a grouped query, so its
    /// argument may use the groups' aggregates (`sum(count()).over(...)`).
    pub(super) fn aggregate_in(&mut self, name: &Ident, args: &'p [Arg], sp: Span, row: Option<&Row>, over_groups: bool) -> Option<TExpr> {
        let n = name.name.as_str();
        let Some(row) = row else {
            self.emit(
                Diagnostic::error("E0325", format!("`{n}(...)` needs rows to aggregate"))
                    .primary(sp, "aggregate outside of a query")
                    .help("use aggregates in `.select(...)`, e.g. `.select(count() as n)`"),
            );
            return None;
        };
        if let AggCtx::Forbidden(why) = row.agg {
            self.emit(Diagnostic::error("E0325", format!("aggregate `{n}(...)` is not allowed {why}")).primary(sp, "aggregate here").help("aggregates belong in `.select(...)`, in a `.where(...)` after `.group_by(...)`, or in `.order_by(...)` after `.group_by(...)`"));
            return None;
        }
        if !self.no_as(name, args) {
            return None;
        }
        let func = match n {
            "count" => AggFunc::Count,
            "sum" => AggFunc::Sum,
            "avg" => AggFunc::Avg,
            "min" => AggFunc::Min,
            "count_distinct" => AggFunc::CountDistinct,
            "sum_distinct" => AggFunc::SumDistinct,
            "avg_distinct" => AggFunc::AvgDistinct,
            _ => AggFunc::Max,
        };
        if func == AggFunc::Count && args.is_empty() {
            return Some(texpr(TKind::Agg { func, arg: None }, Ty::new(Base::I64), sp));
        }
        if !self.arg_count(name, args, 1, &sp) {
            return None;
        }
        let mut inner = row.clone();
        if !over_groups {
            inner.agg = AggCtx::Forbidden("inside another aggregate");
        }
        inner.no_window = Some("window functions cannot be used inside an aggregate");
        let a = self.scalar(&args[0].expr, Some(&inner))?;
        if a.ty.is_error() || !self.row_dependent(&a, &format!("the argument of `{n}`")) {
            return None;
        }
        // an aggregate over only the enclosing query's columns would be computed by the outer query
        fn own_column(e: &TExpr, aliases: &[&str]) -> bool {
            matches!(&e.kind, TKind::Column { table, .. } if aliases.contains(&table.as_str())) || e.children().into_iter().any(|c| own_column(c, aliases))
        }
        let aliases: Vec<&str> = row.sources.iter().map(|s| s.alias.as_str()).collect();
        if !own_column(&a, &aliases) && !(over_groups && a.has_agg()) {
            self.emit(
                Diagnostic::error("E0345", format!("`{n}(...)` must aggregate a column of its own query"))
                    .primary(a.span.clone(), "only columns of an enclosing query")
                    .note("SQL would compute this aggregate in the enclosing query instead, changing what that query returns"),
            );
            return None;
        }
        // In a group every aggregate sees at least one row; over a whole (possibly empty) table
        // `sum`, `avg`, `min` and `max` return NULL when there are no rows.
        let nullable = a.ty.nullable || row.agg == AggCtx::Whole;
        let base = match func.plain() {
            AggFunc::Count => {
                // a NOT NULL column of an outer join's optional side is NULL exactly when the row
                // has no match: counting it counts the matches, which is what it is written for
                let counts_matches = matches!(&a.unguarded().kind, TKind::Column { table, name: col }
                    if row.sources.iter().any(|s| s.alias == *table && s.nullable && s.table.column(col).is_some_and(|c| !c.ty.nullable)));
                // `count_distinct` counts different values, and NULL is not one
                if a.ty.nullable && func == AggFunc::Count && !counts_matches {
                    self.emit(
                        Diagnostic::lint(Lint::CountNullable, format!("`{n}({})` skips NULL values", self.text(&args[0].expr.span)))
                            .primary(a.span.clone(), format!("this is `{}`", a.ty))
                            .help("to count rows, use `count()`")
                            .help("if counting the non-NULL values is intended (e.g. matches of a `left_join`), say so with `#allow(count_nullable, \"<why>\")`"),
                    );
                }
                if a.ty.base == Base::Json {
                    self.emit(Diagnostic::error("E0316", "`Json` values cannot be counted").primary(a.span.clone(), "Json"));
                    return None;
                }
                return Some(texpr(TKind::Agg { func, arg: Some(Box::new(a)) }, Ty::new(Base::I64), sp));
            }
            AggFunc::Sum | AggFunc::Avg => {
                if !a.ty.base.is_numeric() {
                    self.emit(Diagnostic::error("E0316", format!("`{n}` needs numbers, found `{}`", a.ty)).primary(a.span.clone(), "not a number"));
                    return None;
                }
                if a.ty.base == Base::Decimal && row.dialect == Dialect::Sqlite {
                    self.emit(
                        Diagnostic::lint(Lint::InexactDecimal, format!("`{n}` of `Decimal` values is not exact on SQLite"))
                            .primary(sp.clone(), "the result might not be the one you are expecting")
                            .note("SQLite has no exact decimal type and adds these in floating point")
                            .help("for money, store whole cents in an `i64` column and divide only for display")
                            .help("if small rounding errors are fine here, silence this with `#allow(inexact_decimal, \"<why>\")`"),
                    );
                }
                match (func.plain(), &a.ty.base) {
                    (AggFunc::Avg, Base::I32 | Base::I64 | Base::F64) => Base::F64,
                    (AggFunc::Sum, Base::I32) => Base::I64,
                    (_, b) => b.clone(),
                }
            }
            _ => {
                if !a.ty.base.is_orderable() {
                    self.emit(Diagnostic::error("E0316", format!("`{n}` needs orderable values, found `{}`", a.ty)).primary(a.span.clone(), "not orderable"));
                    return None;
                }
                a.ty.base.clone()
            }
        };
        Some(texpr(TKind::Agg { func, arg: Some(Box::new(a)) }, Ty { base, nullable }, sp))
    }

    pub(super) fn scalar_method(&mut self, t: TExpr, name: &Ident, args: &'p [Arg], whole: &'p Expr, row: Option<&Row>) -> Val {
        match self.scalar_method_inner(t, name, args, whole, row) {
            Some(t) => Val::Scalar(t),
            None => Val::Error,
        }
    }

    pub(super) fn scalar_method_inner(&mut self, t: TExpr, name: &Ident, args: &'p [Arg], whole: &'p Expr, row: Option<&Row>) -> Option<TExpr> {
        let m = name.name.as_str();
        let sp = whole.span.clone();
        if t.ty.is_error() {
            return None;
        }
        if !SCALAR_METHODS.contains(&m) {
            if m == "desc" || m == "asc" {
                self.emit(Diagnostic::error("E0312", format!("`.{m}()` can only be used inside `.order_by(...)`")).primary(name.span.clone(), "not in an ordering"));
            }
            else if m == "unwrap" || m == "expect" {
                self.emit(
                    Diagnostic::error("E0206", format!("there is no `.{m}()` in YQL"))
                        .primary(name.span.clone(), "nullable values cannot be unwrapped")
                        .help("use `x ?? default`, or filter with `.is_some()` first"),
                );
            }
            else {
                let mut d = Diagnostic::error("E0206", format!("`{}` has no method `{m}`", t.ty)).primary(name.span.clone(), "unknown method");
                if let Some(s) = did_you_mean(m, SCALAR_METHODS.iter().copied()) {
                    d = d.suggest(format!("did you mean `.{s}()`?"), name.span.clone(), s, Applicability::MaybeIncorrect);
                }
                else if QUERY_METHODS.contains(&m) {
                    d = d.help(format!("`.{m}()` is a query method, but this is a value"));
                }
                self.emit(d);
            }
            return None;
        }
        if !self.no_as(name, args) {
            return None;
        }
        let call = whole.span.clone();
        let want_str = |s: &mut Self, t: &TExpr| -> bool {
            if t.ty.base.is_str() {
                true
            }
            else {
                s.emit(Diagnostic::error("E0316", format!("`.{m}()` works on strings, found `{}`", t.ty)).primary(t.span.clone(), "not a string"));
                false
            }
        };
        match m {
            "year" | "month" | "day" | "weekday" | "hour" | "minute" | "second" | "date" | "diff_days" | "diff_seconds" | "format" => self.date_method(t, name, args, sp, row),
            "map" => {
                // `x.map(v => f(v))`: NULL when `x` is, else `f(x)`: `CASE WHEN x IS NOT NULL THEN f(x) END`
                if !self.arg_count(name, args, 1, &call) || !self.no_as(name, args) {
                    return None;
                }
                let ExprKind::Lambda { params, body } = &args[0].expr.kind else {
                    self.emit(Diagnostic::error("E0312", "`.map(...)` takes a lambda").primary(args[0].expr.span.clone(), "expected e.g. `v => v + 1`"));
                    return None;
                };
                let [p] = params.as_slice() else {
                    self.emit(Diagnostic::error("E0329", "the lambda of `.map(...)` takes one parameter").primary(args[0].expr.span.clone(), "the value, e.g. `v => v + 1`"));
                    return None;
                };
                if !t.ty.nullable {
                    self.emit(
                        Diagnostic::lint(Lint::UselessNullCheck, format!("`.map(...)` on a value that is never NULL (`{}`)", t.ty))
                            .primary(t.span.clone(), "this can never be NULL")
                            .help("compute with the value directly"),
                    );
                }
                self.check_shadow(p);
                let mut inner = t.clone();
                inner.ty.nullable = false;
                let saved = self.locals.insert(p.name.clone(), Local { kind: LocalKind::Value(inner), span: p.span.clone(), used: Cell::new(false) });
                let v = self.scalar(body, row);
                let used = self.locals.get(&p.name).is_some_and(|l| l.used.get());
                match saved {
                    Some(l) => {
                        self.locals.insert(p.name.clone(), l);
                    }
                    None => {
                        self.locals.remove(&p.name);
                    }
                }
                let v = v?;
                if v.ty.is_error() {
                    return None;
                }
                if !used {
                    self.emit(Diagnostic::lint(Lint::UnusedParam, format!("`{}` is never used", p.name)).primary(p.span.clone(), "the value is not used").help("use `if x.is_some() { … } else { null }` for a value that does not depend on it"));
                }
                let ty = Ty { base: v.ty.base.clone(), nullable: true };
                let test = texpr(TKind::IsNull { expr: Box::new(t), negated: true }, Ty::bool(), sp.clone());
                Some(texpr(TKind::Case { scrutinee: None, whens: vec![(test, v)], otherwise: None }, ty, sp))
            }
            "is" | "is_not" => {
                if !self.arg_count(name, args, 1, &call) || !self.no_as(name, args) {
                    return None;
                }
                if matches!(args[0].expr.kind, ExprKind::Null) {
                    let method = if m == "is" { "is_null" } else { "is_some" };
                    self.emit(
                        Diagnostic::error("E0302", format!("`.{m}(null)` is a NULL test"))
                            .primary(sp.clone(), "compares with NULL")
                            .suggest(format!("use `.{method}()`"), name.span.start..sp.end, format!("{method}()"), Applicability::MachineApplicable),
                    );
                    return None;
                }
                let r = self.scalar(&args[0].expr, row)?;
                if r.ty.is_error() {
                    return None;
                }
                let op = if m == "is" { BinOp::Is } else { BinOp::IsNot };
                if !t.ty.base.same_kind(&r.ty.base) {
                    self.mismatch(op, &t, &r);
                    return None;
                }
                if t.ty.base == Base::Json {
                    self.emit(Diagnostic::error("E0316", "`Json` values cannot be compared").primary(sp, "comparison of Json"));
                    return None;
                }
                if !t.ty.nullable && !r.ty.nullable {
                    let eq = if m == "is" { "==" } else { "!=" };
                    self.emit(
                        Diagnostic::lint(Lint::UselessNullCheck, format!("`.{m}(...)` compares values that are never NULL"))
                            .primary(sp.clone(), "neither side can be NULL")
                            .help(format!("use `{eq}`")),
                    );
                }
                Some(texpr(TKind::Binary { op, lhs: Box::new(t), rhs: Box::new(r) }, Ty::bool(), sp))
            }
            "is_null" | "is_some" => {
                if !self.arg_count(name, args, 0, &call) {
                    return None;
                }
                if !t.ty.nullable {
                    self.emit(
                        Diagnostic::lint(Lint::UselessNullCheck, format!("`.{m}()` on a value that is never NULL (`{}`)", t.ty))
                            .primary(t.span.clone(), "this can never be NULL")
                            .note(format!("the check is always {}", if m == "is_null" { "false" } else { "true" })),
                    );
                }
                Some(texpr(TKind::IsNull { expr: Box::new(t), negated: m == "is_some" }, Ty::bool(), sp))
            }
            "len" | "lower" | "upper" | "trim" => {
                if !self.arg_count(name, args, 0, &call) || !want_str(self, &t) || !self.not_null(&t, &format!("with `.{m}()`")) {
                    return None;
                }
                let ascii_literal = matches!(&t.kind, TKind::Str(v) if v.is_ascii());
                if matches!(m, "lower" | "upper") && row.is_some_and(|r| r.dialect == Dialect::Sqlite) && !ascii_literal {
                    self.emit(
                        Diagnostic::lint(Lint::AsciiCaseMapping, format!("`.{m}()` only changes ASCII letters on SQLite"))
                            .primary(name.span.clone(), "non-ASCII letters are left unchanged")
                            .note(format!("on SQLite, `\"É\".{m}()` keeps `É` as it is, unlike Postgres and MySQL"))
                            .help("if the text is ASCII-only, silence this with `#allow(ascii_case_mapping, \"<why>\")`"),
                    );
                }
                // the result is text, no longer a value of an enum
                let text = Ty { base: t.ty.base.as_str(), nullable: t.ty.nullable };
                let (func, ty) = match m {
                    "len" => (Func::Length, Ty::new(Base::I64)),
                    "lower" => (Func::Lower, text),
                    "upper" => (Func::Upper, text),
                    _ => (Func::Trim, text),
                };
                Some(texpr(TKind::Func { func, args: vec![t] }, ty, sp))
            }
            "replace" | "find" => {
                let n = if m == "replace" { 2 } else { 1 };
                if !self.arg_count(name, args, n, &call) || !want_str(self, &t) || !self.not_null(&t, &format!("with `.{m}()`")) {
                    return None;
                }
                let mut all = vec![t];
                for a in args {
                    let p = self.scalar(&a.expr, row)?;
                    if p.ty.is_error() || !want_str(self, &p) || !self.not_null(&p, &format!("as an argument of `.{m}()`")) {
                        return None;
                    }
                    all.push(p);
                }
                if m == "find" {
                    return Some(texpr(TKind::Func { func: Func::Find, args: all }, Ty::new(Base::I64).with_nullable(true), sp));
                }
                // the text cannot grow when the replacement is no longer than what it replaces
                let len = |e: &TExpr| match &e.kind {
                    TKind::Str(s) => Some(s.chars().count()),
                    _ => None,
                };
                let keeps = matches!((len(&all[1]), len(&all[2])), (Some(a), Some(b)) if b <= a);
                let base = if keeps { all[0].ty.base.as_str() } else { Base::Str(None) };
                Some(texpr(TKind::Func { func: Func::Replace, args: all }, Ty::new(base), sp))
            }
            "contains" | "starts_with" | "ends_with" => {
                if !self.arg_count(name, args, 1, &call) || !want_str(self, &t) || !self.not_null(&t, &format!("with `.{m}()`")) {
                    return None;
                }
                let p = self.scalar(&args[0].expr, row)?;
                if p.ty.is_error() || !want_str(self, &p) || !self.not_null(&p, &format!("as the argument of `.{m}()`")) {
                    return None;
                }
                let kind = match m {
                    "contains" => StrMatch::Contains,
                    "starts_with" => StrMatch::StartsWith,
                    _ => StrMatch::EndsWith,
                };
                Some(texpr(TKind::StrMatch { kind, expr: Box::new(t), pat: Box::new(p) }, Ty::bool(), sp))
            }
            "like" => {
                if !self.arg_count(name, args, 1, &call) || !want_str(self, &t) || !self.not_null(&t, "with `.like()`") {
                    return None;
                }
                let p = self.scalar(&args[0].expr, row)?;
                let TKind::Str(pattern) = &p.kind else {
                    if p.ty.is_error() || !want_str(self, &p) || !self.not_null(&p, "as a `.like()` pattern") {
                        return None;
                    }
                    if p.has_param() {
                        self.emit(
                            Diagnostic::lint(Lint::LikeParam, "the caller controls the wildcards of this pattern")
                                .primary(p.span.clone(), "a parameter in a `.like()` pattern")
                                .note("`%` and `_` in the value match any text; `\\` must be followed by `%`, `_` or `\\`, or the statement fails")
                                .help("to match the text as it is, use `.contains(...)`, `.starts_with(...)` or `.ends_with(...)`"),
                        );
                    }
                    return Some(texpr(TKind::StrMatch { kind: StrMatch::Like, expr: Box::new(t), pat: Box::new(p) }, Ty::bool(), sp));
                };
                if let Some(bad) = like_pattern_error(pattern) {
                    self.emit(Diagnostic::error("E0006", "invalid like pattern").primary(p.span.clone(), bad).note("in patterns `%` matches any text, `_` one character, and `\\` escapes `%`, `_` or `\\`"));
                    return None;
                }
                Some(texpr(TKind::Like { expr: Box::new(t), pattern: pattern.clone() }, Ty::bool(), sp))
            }
            "substr" | "repeat" => {
                let n_args = if m == "substr" { 2 } else { 1 };
                if !self.arg_count(name, args, n_args, &call) || !want_str(self, &t) || !self.not_null(&t, &format!("with `.{m}()`")) {
                    return None;
                }
                let mut nums = Vec::new();
                for (k, a) in args.iter().enumerate() {
                    let v = self.scalar(&a.expr, row)?;
                    if v.ty.is_error() {
                        return None;
                    }
                    let what = match (m, k) {
                        ("substr", 0) => "the start of `.substr()`",
                        ("substr", _) => "the length of `.substr()`",
                        _ => "the count of `.repeat()`",
                    };
                    if v.ty.base != Base::I64 {
                        self.emit(Diagnostic::error("E0301", format!("{what} must be `i64`, found `{}`", v.ty)).primary(v.span.clone(), format!("this is `{}`", v.ty)));
                        return None;
                    }
                    if !self.not_null(&v, &format!("as {what}")) {
                        return None;
                    }
                    if let TKind::Int(x) = v.kind
                        && x < 0
                    {
                        self.emit(Diagnostic::error("E0313", format!("{what} cannot be negative")).primary(v.span.clone(), "negative"));
                        return None;
                    }
                    nums.push(v);
                }
                let bound = match t.ty.base.as_str() {
                    Base::Str(b) => b,
                    _ => None,
                };
                let lit = |e: &TExpr| match e.kind {
                    TKind::Int(v) => Some(v as u64),
                    _ => None,
                };
                let (func, len) = if m == "substr" {
                    // at most `len` characters, and never longer than the text
                    let len = match (lit(&nums[1]), bound) {
                        (Some(l), Some(n)) => Some(l.min(n)),
                        (Some(l), None) => Some(l),
                        (None, b) => b,
                    };
                    (Func::Substr, len)
                }
                else {
                    let len = match (lit(&nums[0]), bound) {
                        // SQLite's default limit on the length of a string or blob
                        (Some(k), Some(n)) => match n.checked_mul(k).filter(|l| *l <= 1_000_000_000) {
                            Some(l) => Some(l),
                            None => {
                                self.emit(Diagnostic::error("E0313", "the repeated text would be too long").primary(nums[0].span.clone(), "too many repetitions").note("SQLite's strings are at most 1,000,000,000 bytes by default"));
                                return None;
                            }
                        },
                        _ => None,
                    };
                    (Func::Repeat, len)
                };
                let mut all = vec![t];
                all.extend(nums);
                Some(texpr(TKind::Func { func, args: all }, Ty::new(Base::Str(len)), sp))
            }
            "truncate" => {
                if !self.arg_count(name, args, 1, &call) || !want_str(self, &t) || !self.not_null(&t, "with `.truncate()`") {
                    return None;
                }
                let n = self.count_lit(&args[0].expr, row)?;
                // at most n characters, and never longer than it already was
                let len = match t.ty.base.as_str() {
                    Base::Str(Some(m)) => m.min(n as u64),
                    _ => n as u64,
                };
                Some(texpr(TKind::Truncate { expr: Box::new(t), len: n as u64 }, Ty::new(Base::Str(Some(len))), sp))
            }
            "in" => {
                if !self.arg_count(name, args, 1, &call) || !self.not_null(&t, "with `.in()`") {
                    return None;
                }
                let ExprKind::List(items) = &args[0].expr.kind else {
                    return self.in_subquery(t, &args[0].expr, sp, row);
                };
                if items.is_empty() {
                    self.emit(Diagnostic::error("E0318", "`.in([])` with an empty list is always false").primary(args[0].expr.span.clone(), "empty list"));
                    return None;
                }
                if t.ty.base == Base::Json {
                    self.emit(Diagnostic::error("E0316", "`Json` values cannot be compared").primary(t.span.clone(), "Json"));
                    return None;
                }
                let mut out = Vec::new();
                let mut ok = true;
                for it in items {
                    let Some(v) = self.scalar(it, row) else {
                        ok = false;
                        continue;
                    };
                    if v.ty.is_error() {
                        ok = false;
                    }
                    else if !v.ty.base.same_kind(&t.ty.base) {
                        self.mismatch(BinOp::Eq, &t, &v);
                        ok = false;
                    }
                    else if !self.not_null(&v, "in an `.in([...])` list") || !self.enum_literal(&t, &v) {
                        ok = false;
                    }
                    else {
                        out.push(v);
                    }
                }
                if !ok {
                    return None;
                }
                if t.ty.base == Base::F64 {
                    self.emit(
                        Diagnostic::lint(Lint::FloatEquality, "comparing `f64` values with `.in([...])`")
                            .primary(sp.clone(), "floating point values are rarely exactly equal")
                            .help("use `Decimal`, or compare ranges with `.between(lo, hi)`"),
                    );
                }
                Some(texpr(TKind::InList { expr: Box::new(t), items: out }, Ty::bool(), sp))
            }
            "between" => {
                if !self.arg_count(name, args, 2, &call) {
                    return None;
                }
                let lo = self.scalar(&args[0].expr, row);
                let hi = self.scalar(&args[1].expr, row);
                let (lo, hi) = (lo?, hi?);
                if lo.ty.is_error() || hi.ty.is_error() {
                    return None;
                }
                if !t.ty.base.is_orderable() {
                    self.emit(Diagnostic::error("E0316", format!("`{}` is not orderable", t.ty)).primary(t.span.clone(), "cannot use `.between()`"));
                    return None;
                }
                for b in [&lo, &hi] {
                    if !b.ty.base.same_kind(&t.ty.base) {
                        self.mismatch(BinOp::Gte, &t, b);
                        return None;
                    }
                }
                if !self.not_null(&t, "with `.between()`") | !self.not_null(&lo, "as a bound") | !self.not_null(&hi, "as a bound") {
                    return None;
                }
                Some(texpr(TKind::Between { expr: Box::new(t), lo: Box::new(lo), hi: Box::new(hi) }, Ty::bool(), sp))
            }
            _ => unreachable!("checked against SCALAR_METHODS"),
        }
    }
}

/// Whether two literals are the same value (`1.0d` and `1d`, `0.99d` and `0.990d` are).
fn same_literal(a: &TExpr, b: &TExpr) -> bool {
    match (&a.kind, &b.kind) {
        (TKind::Decimal(x), TKind::Decimal(y)) => Dec::parse(x).zip(Dec::parse(y)).is_some_and(|(x, y)| x.checked_sub(y).is_some_and(|d| d.to_text().trim_start_matches('-').chars().all(|c| c == '0' || c == '.'))),
        (TKind::Float(x), TKind::Float(y)) => x.parse::<f64>().ok() == y.parse::<f64>().ok(),
        (x, y) => x == y,
    }
}

/// Syntax that binds tighter than any operator, so it can be used as an operand without parentheses.
pub(super) fn is_atomic_syntax(e: &Expr) -> bool {
    !matches!(e.kind, ExprKind::Binary { .. } | ExprKind::Unary { .. })
}

/// Validates a YQL like pattern: `\` may only escape `%`, `_` or `\`.
pub fn like_pattern_error(p: &str) -> Option<String> {
    let mut it = p.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('%' | '_' | '\\') => {}
                Some(o) => return Some(format!("`\\{o}` is not a valid escape")),
                None => return Some("pattern ends with a lone `\\`".to_string()),
            }
        }
    }
    None
}


/// The SQL text of `raw<T>(...)` split at its `{}` slots (`{{` and `}}` are literal braces). The
/// text must stay one expression: no `;`, comments or parameter markers, balanced parentheses
/// and quotes, and no aggregate, window function or `select`, which would change the shape of
/// the query around it without the checker knowing.
pub(super) fn raw_parts(text: &str) -> Result<Vec<String>, String> {
    // words that change the shape of the query, wherever they appear
    const SHAPE: &[&str] = &["select", "values", "over", "filter", "window", "within", "from", "join", "union"];
    // the only calls allowed: deterministic scalar functions of SQLite (an aggregate, a window
    // function or a non-deterministic function such as `random()` would change the query or be
    // computed once for the whole statement), and keywords that may precede `(`
    const CALLS: &[&str] = &[
        "abs", "char", "coalesce", "concat", "concat_ws", "format", "printf", "glob", "hex", "unhex", "ifnull", "iif", "if", "instr", "length", "octet_length", "like",
        "lower", "upper", "ltrim", "rtrim", "trim", "nullif", "quote", "replace", "round", "sign", "substr", "substring", "typeof", "unicode", "zeroblob",
        "date", "time", "datetime", "julianday", "unixepoch", "strftime", "timediff", "acos", "acosh", "asin", "asinh", "atan", "atan2", "atanh", "ceil", "ceiling",
        "cos", "cosh", "degrees", "exp", "floor", "ln", "log", "log10", "log2", "mod", "pi", "pow", "power", "radians", "sin", "sinh", "sqrt", "tan", "tanh", "trunc",
        "json", "jsonb", "json_array", "jsonb_array", "json_array_length", "json_error_position", "json_extract", "jsonb_extract", "json_insert", "jsonb_insert",
        "json_object", "jsonb_object", "json_patch", "jsonb_patch", "json_pretty", "json_remove", "jsonb_remove", "json_replace", "jsonb_replace", "json_set",
        "jsonb_set", "json_type", "json_valid", "json_quote", "cast", "and", "or", "not", "in", "is", "when", "then", "else", "between", "case", "escape",
    ];
    // the next character that is not white space
    let next_solid = |it: &std::iter::Peekable<std::str::Chars>| it.clone().find(|c: &char| !c.is_whitespace());
    let mut parts = vec![String::new()];
    let mut depth = 0usize;
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\'' | '"' | '`' | '[' => {
                let close = if c == '[' { ']' } else { c };
                let cur = parts.last_mut().expect("one part");
                cur.push(c);
                loop {
                    match it.next() {
                        Some('\0') => return Err("a NUL character".into()),
                        Some(x) if x == close => {
                            cur.push(x);
                            // a doubled quote is an escaped quote
                            if close != ']' && it.peek() == Some(&close) {
                                cur.push(it.next().expect("peeked"));
                                continue;
                            }
                            break;
                        }
                        Some(x) => cur.push(x),
                        None => return Err(format!("unclosed `{c}`")),
                    }
                }
                if c != '\'' && next_solid(&it) == Some('(') {
                    return Err("a quoted name cannot be called; use a function by its plain name".into());
                }
            }
            '{' if it.peek() == Some(&'{') => {
                it.next();
                parts.last_mut().expect("one part").push('{');
            }
            '}' if it.peek() == Some(&'}') => {
                it.next();
                parts.last_mut().expect("one part").push('}');
            }
            '{' if it.peek() == Some(&'}') => {
                it.next();
                parts.push(String::new());
            }
            '{' | '}' => return Err("a lone brace; write `{}` for a slot, `{{` or `}}` for a brace".into()),
            ';' => return Err("`;` would end the statement".into()),
            '-' if it.peek() == Some(&'-') => return Err("comments are not allowed".into()),
            '/' if it.peek() == Some(&'*') => return Err("comments are not allowed".into()),
            '?' | ':' | '@' | '$' | '#' => return Err(format!("`{c}` would be a parameter; pass values through `{{}}` slots")),
            '\0' => return Err("a NUL character".into()),
            '(' => {
                depth += 1;
                parts.last_mut().expect("one part").push(c);
            }
            ')' => {
                depth = depth.checked_sub(1).ok_or("unbalanced `)`")?;
                parts.last_mut().expect("one part").push(c);
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut word = String::from(c);
                while let Some(&n) = it.peek() {
                    if n.is_ascii_alphanumeric() || n == '_' || n == '$' {
                        word.push(n);
                        it.next();
                    }
                    else {
                        break;
                    }
                }
                let lower = word.to_ascii_lowercase();
                if SHAPE.contains(&lower.as_str()) {
                    return Err(format!("`{word}` is not allowed in raw SQL; use the YQL form and pass its value through a `{{}}` slot"));
                }
                match next_solid(&it) {
                    Some('(') if !CALLS.contains(&lower.as_str()) => {
                        return Err(format!("`{word}(…)` is not a deterministic scalar function of SQLite; aggregates, window functions, `random()` and table-valued functions are not allowed"));
                    }
                    // `x IN table` / `x IN f(…)` reads rows from somewhere else
                    Some(n) if lower == "in" && n != '(' => return Err("`IN` must be followed by a list in parentheses".into()),
                    _ => {}
                }
                parts.last_mut().expect("one part").push_str(&word);
            }
            c => parts.last_mut().expect("one part").push(c),
        }
    }
    if depth != 0 {
        return Err("unbalanced `(`".into());
    }
    if parts.iter().all(|p| p.trim().is_empty()) && parts.len() == 1 {
        return Err("empty SQL".into());
    }
    Ok(parts)
}

/// The type of values that may come from any of `values`, when they are text: an enum if every
/// one is a value of an enum or a literal (the enum of all of them), otherwise a string as long as
/// the longest. None when they are not text.
pub(super) fn text_union(values: &[&TExpr]) -> Option<Base> {
    if !values.iter().all(|v| v.ty.base.is_str()) {
        return None;
    }
    if values.iter().any(|v| v.ty.base.members().is_some()) {
        let mut all: Vec<String> = Vec::new();
        let ok = values.iter().all(|v| match (v.ty.base.members(), super::constraints::literal_texts(v)) {
            (Some(m), _) => {
                all.extend(m.iter().cloned());
                true
            }
            (None, Some(ts)) => {
                all.extend(ts.into_iter().map(str::to_string));
                true
            }
            _ => false,
        });
        if ok {
            return Some(Base::enum_of(all));
        }
    }
    let mut len = Some(0u64);
    for v in values {
        len = match (len, v.ty.base.as_str()) {
            (Some(a), Base::Str(Some(b))) => Some(a.max(b)),
            _ => None,
        };
    }
    Some(Base::Str(len))
}
