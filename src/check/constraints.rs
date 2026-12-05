//! What the compiler proves with CHECK constraints and enums (docs/SPEC.md §29): `@check(...)`,
//! enum values, constant writes that a constraint rejects, duplicate keys among inserted rows, and
//! the integer ranges that let arithmetic go without overflow checks.
use super::*;
use crate::facts::{Lit, same};

/// Bounds of an integer type.
fn type_range(b: &Base) -> (i128, i128) {
    match b {
        Base::I32 => (i128::from(i32::MIN), i128::from(i32::MAX)),
        Base::Bool => (0, 1),
        _ => (i128::from(i64::MIN), i128::from(i64::MAX)),
    }
}

fn union(a: (i128, i128), b: (i128, i128)) -> (i128, i128) {
    (a.0.min(b.0), a.1.max(b.1))
}

fn magnitude(r: (i128, i128)) -> i128 {
    r.0.abs().max(r.1.abs())
}

/// The value of a constant as the facts reader compares it (None: not a constant it knows).
pub(super) fn lit_of(e: &TExpr) -> Option<Lit> {
    Some(match &e.kind {
        TKind::Null => Lit::Null,
        TKind::Int(v) => Lit::Int(*v),
        TKind::Bool(b) => Lit::Int(i64::from(*b)),
        TKind::Float(f) => Lit::Real(f.parse().ok()?),
        // a NUMERIC column stores a whole number as an integer
        TKind::Decimal(d) => match d.parse::<i64>() {
            Ok(v) => Lit::Int(v),
            Err(_) => Lit::Real(d.parse().ok()?),
        },
        TKind::Str(s) | TKind::Date(s) | TKind::Time(s) | TKind::DateTime(s) | TKind::Uuid(s) => Lit::Text(s.clone()),
        _ => return None,
    })
}

/// The texts an expression can be, if it is built only from string literals: a literal, or a
/// branch of `if` / `match` / `??` whose values all are.
pub(super) fn literal_texts(e: &TExpr) -> Option<Vec<&str>> {
    match &e.kind {
        TKind::Str(s) => Some(vec![s.as_str()]),
        TKind::Case { whens, otherwise, .. } => {
            let mut out = Vec::new();
            for (_, v) in whens {
                out.extend(literal_texts(v)?);
            }
            if let Some(o) = otherwise {
                out.extend(literal_texts(o)?);
            }
            Some(out)
        }
        TKind::Null => Some(Vec::new()),
        _ => None,
    }
}

/// Whether a value may go where `want` is expected: its type fits, or `want` is an enum and the
/// value is built from literals that are all members of it.
pub(super) fn accepts(v: &TExpr, want: &Ty) -> bool {
    if fits(&v.ty, want) {
        return true;
    }
    let Some(members) = want.base.members() else { return false };
    (want.nullable || !v.ty.nullable) && literal_texts(v).is_some_and(|ts| ts.iter().all(|t| members.iter().any(|m| m == t)))
}

impl<'p> Checker<'p, '_> {
    /// `@check(cond)` on the column `own`, or (`own` None) after the columns, on the table. The
    /// condition is a `bool` over the table's columns; on a column, over that column only, which
    /// is not NULL there (a NULL is not checked).
    pub(super) fn check_attr(&mut self, db: &str, table: &Table, a: &'p Attr, own: Option<&ColumnSpec>) -> Option<TExpr> {
        let [cond] = a.args.as_slice() else {
            self.emit(Diagnostic::error("E0308", "`@check(...)` takes one condition").primary(a.span.clone(), format!("{} given", a.args.len())).help("join conditions with `&&`"));
            return None;
        };
        let t = match own {
            Some(c) => {
                // another column in a column's check: say where such a check goes
                let mut stack = vec![cond];
                while let Some(e) = stack.pop() {
                    if let ExprKind::Column(id) = &e.kind
                        && id.name != c.name
                    {
                        self.emit(
                            Diagnostic::error("E0347", format!("the check of `{}` can only use `.{}`", c.name, c.name))
                                .primary(e.span.clone(), "another column")
                                .help("a check over several columns goes after the columns: `@check(.a <= .b)`"),
                        );
                        return None;
                    }
                    stack.extend(lints::expr_children(e));
                }
                let col = crate::schema::Column { name: c.name.clone(), ty: Ty::new(c.ty.base.clone()), type_checked: true, format_checked: true, length_checked: true, collation: "BINARY".into(), ..Default::default() };
                Table { name: table.name.clone(), columns: vec![col], ..Default::default() }
            }
            None => table.clone(),
        };
        let src = Source { name: t.name.clone(), alias: t.name.clone(), table: Rc::new(t), nullable: false };
        let row = Row {
            sources: vec![src],
            dialect: self.dialect(db).unwrap_or(Dialect::Sqlite),
            lambda: Vec::new(),
            on_cond: false,
            agg: AggCtx::Forbidden("in a check"),
            no_window: Some("window functions are not allowed in a check"),
            outputs: Vec::new(),
            selected: Vec::new(),
            selected_only: Vec::new(),
            db: db.to_string(),
            nonnull: Vec::new(),
            where_facts: 0,
        };
        let t = self.scalar(cond, Some(&row))?;
        if t.ty.is_error() || !self.expect_bool(&t, "a check") {
            return None;
        }
        if let Some((sp, why)) = not_for_check(&t) {
            self.emit(Diagnostic::error("E0347", format!("a check cannot use {why}")).primary(sp, "not allowed in a check").note("a CHECK constraint tests one row by itself, the same way every time"));
            return None;
        }
        if !t.has_column() {
            self.emit(Diagnostic::error("E0320", "the check does not depend on the row").primary(t.span.clone(), "the same for every row").help("refer to a column, e.g. `.Col`"));
            return None;
        }
        if (crate::transpiler::Gen { d: crate::types::Dialect::Sqlite }).expr(&t).contains("(SELECT ") {
            self.emit(
                Diagnostic::error("E0347", "this check needs a subquery in SQL, which a CHECK constraint cannot have")
                    .primary(t.span.clone(), "too complex for a check")
                    .help("simplify it: long integer arithmetic (checked for overflow), `//`, and `ceil` / `floor` of a computed value use one"),
            );
            return None;
        }
        match t.always() {
            Some(false) => {
                self.emit(Diagnostic::error("E0347", "this check rejects every row").primary(t.span.clone(), "never true"));
                None
            }
            Some(true) => {
                self.emit(Diagnostic::error("E0347", "this check accepts every row").primary(t.span.clone(), "always true").help("remove it"));
                None
            }
            None => Some(t),
        }
    }

    /// A row of constants that a CHECK constraint of `table` certainly rejects: `values` are the
    /// columns written; for an insert, the columns left out are NULL unless they have a default.
    pub(super) fn check_row(&mut self, table: &Table, values: &[(&str, &TExpr)], insert: bool, at: Span) {
        // a trigger may skip the row (`RAISE(IGNORE)`) or change it before the checks run
        let event = if insert { TriggerEvent::Insert } else { TriggerEvent::Update };
        if table.triggers.iter().any(|g| g.event == event && g.timing != TriggerTiming::After) {
            return;
        }
        let value = |c: &str| -> Option<Lit> {
            if let Some((_, v)) = values.iter().find(|(n, _)| *n == c) {
                return lit_of(v);
            }
            let col = table.column(c)?;
            (insert && !col.has_default && !col.rowid_alias && !col.generated).then_some(Lit::Null)
        };
        let Some(k) = table.checks.iter().find(|k| k.rule.eval(&value) == Some(false)) else { return };
        let shown: Vec<String> = k.cols.iter().filter_map(|c| value(c).map(|v| format!("`{c}` = {v}"))).collect();
        let mut d = Diagnostic::error("E0360", format!("this row breaks a CHECK constraint of `{}`", table.name)).primary(at, if shown.is_empty() { "rejected".to_string() } else { shown.join(", ") });
        d = d.note(format!("the constraint: CHECK ({})", k.rule));
        self.emit(d.note("the database would reject the write when it runs"));
    }

    /// Rows of one insert that have the same value for a unique key: the database would reject the
    /// second one.
    pub(super) fn duplicate_keys(&mut self, table: &Table, cols: &[String], rows: &[Vec<TExpr>]) {
        // `UNIQUE ON CONFLICT REPLACE` / `IGNORE` accepts a repeated key, and a trigger may skip a
        // row or change a stored key between the rows
        if table.conflict_clause || table.triggers.iter().any(|g| g.event == TriggerEvent::Insert) {
            return;
        }
        for key in &table.unique_keys {
            let Some(idx): Option<Vec<usize>> = key.iter().map(|k| cols.iter().position(|c| c == k)).collect() else { continue };
            let mut seen: Vec<(Vec<Lit>, Span)> = Vec::new();
            for r in rows {
                let Some(vals): Option<Vec<Lit>> = idx.iter().map(|&i| lit_of(&r[i])).collect() else { continue };
                // NULLs never collide in a unique index
                if vals.contains(&Lit::Null) {
                    continue;
                }
                let span = r[idx[0]].span.start..r[*idx.last().expect("a key has columns")].span.end;
                if let Some((_, prev)) = seen.iter().find(|(v, _)| v.iter().zip(&vals).all(|(a, b)| same(a, b) == Some(true))) {
                    self.emit(
                        Diagnostic::error("E0361", format!("two inserted rows have the same {} of `{}`", if key.len() == 1 { format!("`{}`", key[0]) } else { format!("key ({})", key.join(", ")) }, table.name))
                            .primary(span, "the second row")
                            .secondary(prev.clone(), "the first row")
                            .note("the key is unique, so the database would reject the insert"),
                    );
                    return;
                }
                seen.push((vals, span));
            }
        }
    }

    /// A value written into an enum column, or passed where an enum is expected: a member, an enum
    /// within it, or literals that all are. Reports anything else.
    pub(super) fn enum_value(&mut self, v: &TExpr, want: &Ty, what: &str) -> bool {
        let Some(members) = want.base.members() else { return true };
        if accepts(v, want) || v.ty.base.members().is_some_and(|m| m.iter().all(|x| members.contains(x))) {
            return true;
        }
        if let Some(ts) = literal_texts(v)
            && let Some(bad) = ts.iter().find(|t| !members.iter().any(|m| m == *t))
        {
            self.not_a_member(bad, members, v.span.clone(), what);
            return false;
        }
        let mut d = Diagnostic::error("E0359", format!("{what} is `{}`, which may be another text", want.base)).primary(v.span.clone(), format!("this is `{}`", v.ty));
        if let Some(m) = v.ty.base.members() {
            let extra: Vec<String> = m.iter().filter(|x| !members.contains(x)).map(|x| format!("{x:?}")).collect();
            d = d.note(format!("it can be {}", extra.join(", ")));
        }
        self.emit(d.help("convert it with the enum type's name, e.g. `Status(x)`, which is NULL for other texts"));
        false
    }

    pub(super) fn not_a_member(&mut self, bad: &str, members: &[String], sp: Span, what: &str) {
        let mut d = Diagnostic::error("E0359", format!("{bad:?} is not a value of {what}")).primary(sp.clone(), format!("not one of {}", members.iter().map(|m| format!("{m:?}")).collect::<Vec<_>>().join(", ")));
        if let Some(s) = did_you_mean(bad, members.iter().map(String::as_str)) {
            d = d.suggest(format!("did you mean {s:?}?"), sp, format!("{s:?}"), Applicability::MaybeIncorrect);
        }
        self.emit(d);
    }

    /// Comparing an enum with a literal: the literal must be a member (a typo would compare with a
    /// value the column never holds).
    pub(super) fn enum_literal(&mut self, a: &TExpr, b: &TExpr) -> bool {
        for (e, lit) in [(a, b), (b, a)] {
            if let (Some(members), TKind::Str(s)) = (e.ty.base.members(), &lit.kind)
                && !members.iter().any(|m| m == s)
            {
                self.not_a_member(s, members, lit.span.clone(), &format!("`{}`", e.ty.base));
                return false;
            }
        }
        true
    }

    /// `Status(x)`: the text as a value of the enum type `Status`, NULL when it is not one.
    pub(super) fn enum_conversion(&mut self, members: Vec<String>, args: &'p [Arg], name: &Ident, sp: Span, row: Option<&Row>) -> Option<TExpr> {
        if !self.no_as(name, args) || !self.arg_count(name, args, 1, &sp) {
            return None;
        }
        let x = self.scalar(&args[0].expr, row)?;
        if x.ty.is_error() {
            return None;
        }
        let want = Ty::nullable(Base::Enum(members.clone()));
        if !x.ty.base.is_str() {
            self.emit(Diagnostic::error("E0316", format!("cannot convert `{}` to `{}`", x.ty, name.name)).primary(x.span.clone(), "not text"));
            return None;
        }
        if let TKind::Str(s) = &x.kind {
            // a literal is checked now: write it without the conversion
            if members.contains(s) {
                self.emit(
                    Diagnostic::error("E0319", format!("{s:?} is already a value of `{}`", name.name))
                        .primary(sp.clone(), "redundant conversion")
                        .suggest("remove the conversion", sp, format!("{s:?}"), Applicability::MachineApplicable),
                );
            }
            else {
                self.not_a_member(s, &members, x.span.clone(), &format!("`{}`", name.name));
            }
            return None;
        }
        let items: Vec<TExpr> = members.iter().map(|m| texpr(TKind::Str(m.clone()), Ty::new(Base::Str(Some(m.chars().count() as u64))), sp.clone())).collect();
        // `IN` compares with x's collation (NOCASE would let 'OPEN' through): BINARY, as the column's check
        let binary = texpr(TKind::Raw { parts: vec![String::new(), " COLLATE BINARY".to_string()], args: vec![x.clone()] }, x.ty.clone(), sp.clone());
        let test = texpr(TKind::InList { expr: Box::new(binary), items }, Ty::bool(), sp.clone());
        // `x IN (…)` is NULL for a NULL x, and CASE takes that as no match
        Some(texpr(TKind::Case { scrutinee: None, whens: vec![(test, x)], otherwise: None }, want, sp))
    }

    /// The integers an expression can be when it is not NULL, if it stays in its type's range at
    /// every step (integer arithmetic that the checker proved, `fits`, is followed into).
    pub(super) fn int_range(&self, e: &TExpr, row: Option<&Row>) -> Option<(i128, i128)> {
        let ty = type_range(&e.ty.base);
        let r = match &e.kind {
            TKind::Int(v) => (i128::from(*v), i128::from(*v)),
            TKind::Bool(b) => (i128::from(*b), i128::from(*b)),
            TKind::Column { table, name } => {
                let rows = row.into_iter().chain(self.outer.iter().rev());
                let col = rows.flat_map(|r| r.sources.iter()).find(|s| s.alias == *table).and_then(|s| s.table.column(name));
                col.and_then(|c| c.range).map_or(ty, |(lo, hi)| (i128::from(lo), i128::from(hi)))
            }
            TKind::Guard { expr, how } => {
                let inner = if expr.ty.base.is_integer() { self.int_range(expr, row).unwrap_or(ty) } else { ty };
                match how.check {
                    Check::I32 => (inner.0.max(i128::from(i32::MIN)), inner.1.min(i128::from(i32::MAX))),
                    _ => inner,
                }
            }
            TKind::Unary { op: UnOp::Neg, expr } => {
                if !e.fits {
                    return None;
                }
                let r = self.int_range(expr, row)?;
                (-r.1, -r.0)
            }
            TKind::Binary { op, lhs, rhs } if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv) => {
                if !e.fits {
                    return None;
                }
                self.arith(*op, lhs, rhs, row)?
            }
            TKind::Binary { op: BinOp::Mod, lhs, rhs } => {
                let a = self.int_range(lhs, row).unwrap_or(type_range(&lhs.ty.base));
                let b = self.int_range(rhs, row).unwrap_or(type_range(&rhs.ty.base));
                // |a % b| < |b| and |a % b| <= |a|; the sign is the dividend's
                let m = magnitude(a).min((magnitude(b) - 1).max(0));
                (if a.0 < 0 { -m } else { 0 }, if a.1 > 0 { m } else { 0 })
            }
            TKind::Binary { op: BinOp::Coalesce, lhs, rhs } => union(self.int_range(lhs, row).unwrap_or(ty), self.int_range(rhs, row).unwrap_or(ty)),
            TKind::Case { whens, otherwise, .. } => {
                let mut r: Option<(i128, i128)> = None;
                for v in whens.iter().map(|(_, v)| v).chain(otherwise.iter().map(|b| &**b)) {
                    let x = self.int_range(v, row).unwrap_or(ty);
                    r = Some(r.map_or(x, |r| union(r, x)));
                }
                r.unwrap_or(ty)
            }
            TKind::Func { func: Func::Length, .. } => (0, i128::from(i32::MAX)),
            TKind::Func { func: Func::Extract(_), .. } => (0, 9999),
            // dates are in the years 0000-9999
            TKind::Func { func: Func::DiffDays, .. } => (-3_660_000, 3_660_000),
            TKind::Func { func: Func::DiffSeconds, .. } => (-316_224_000_000, 316_224_000_000),
            TKind::Func { func: Func::Abs, args } => {
                let m = magnitude(self.int_range(&args[0], row).unwrap_or(ty));
                (0, m)
            }
            TKind::Func { func: Func::Greatest | Func::Least, args } => args.iter().map(|a| self.int_range(a, row).unwrap_or(ty)).reduce(union).unwrap_or(ty),
            // a group has at least one row
            // (and so has every value that is never NULL)
            TKind::Agg { func: AggFunc::Count | AggFunc::CountDistinct, arg } if row.is_some_and(|r| r.agg == AggCtx::Grouped) && arg.as_ref().is_none_or(|a| !a.ty.nullable) => (1, i128::from(i64::MAX)),
            TKind::Agg { func: AggFunc::Count | AggFunc::CountDistinct, .. } => (0, i128::from(i64::MAX)),
            TKind::Agg { func: AggFunc::Min | AggFunc::Max, arg: Some(a) } => self.int_range(a, row).unwrap_or(ty),
            TKind::Cast { expr, .. } if expr.ty.base == Base::Bool => (0, 1),
            TKind::Window(w) if matches!(w.func, WinFunc::RowNumber | WinFunc::Rank | WinFunc::DenseRank) => (1, i128::from(i64::MAX)),
            TKind::Window(w) if matches!(w.func, WinFunc::Ntile(_)) => (1, i128::from(i64::MAX)),
            _ => ty,
        };
        Some((r.0.max(ty.0), r.1.min(ty.1)))
    }

    /// Whether the integer ranges of a condition's operands make it true for every row:
    /// `id >= -9223372036854775808`, `s.len() >= 0`, `qty > 0` under `CHECK (qty >= 1)`. A
    /// `.where` with such a condition filters nothing, so it must not replace `.all_rows()`.
    pub(super) fn always_by_range(&self, e: &TExpr, row: Option<&Row>) -> bool {
        if e.always() == Some(true) {
            return true;
        }
        let range = |x: &TExpr| if x.ty.nullable { None } else { self.int_range(x, row) };
        match &e.kind {
            TKind::Binary { op: BinOp::And, lhs, rhs } => self.always_by_range(lhs, row) && self.always_by_range(rhs, row),
            TKind::Binary { op: BinOp::Or, lhs, rhs } => self.always_by_range(lhs, row) || self.always_by_range(rhs, row),
            TKind::Binary { op, lhs, rhs } => {
                let (Some(a), Some(b)) = (range(lhs), range(rhs)) else { return false };
                match op {
                    BinOp::Lt => a.1 < b.0,
                    BinOp::Lte => a.1 <= b.0,
                    BinOp::Gt => a.0 > b.1,
                    BinOp::Gte => a.0 >= b.1,
                    BinOp::Neq => a.1 < b.0 || a.0 > b.1,
                    BinOp::Eq => a.0 == a.1 && b.0 == b.1 && a.0 == b.0,
                    _ => false,
                }
            }
            TKind::Between { expr, lo, hi } => match (range(expr), range(lo), range(hi)) {
                (Some(x), Some(l), Some(h)) => x.0 >= l.1 && x.1 <= h.0,
                _ => false,
            },
            _ => false,
        }
    }

    /// Whether `e` is never zero: an integer whose range excludes 0 (a CHECK such as `price > 0`,
    /// `count()` of a group), or a conversion of one to another number type.
    pub(super) fn nonzero(&self, e: &TExpr, row: Option<&Row>) -> bool {
        let e = e.unguarded();
        let int = match &e.kind {
            TKind::Cast { expr, .. } if expr.ty.base.is_integer() && e.ty.base.is_numeric() => &**expr,
            _ if e.ty.base.is_integer() => e,
            _ => return false,
        };
        self.int_range(int, row).is_some_and(|(lo, hi)| lo > 0 || hi < 0)
    }

    /// The range of `a op b`, if every value of it fits the type.
    fn arith(&self, op: BinOp, a: &TExpr, b: &TExpr, row: Option<&Row>) -> Option<(i128, i128)> {
        let ty = type_range(&a.ty.base);
        let (x, y) = (self.int_range(a, row)?, self.int_range(b, row)?);
        let r = match op {
            BinOp::Add => (x.0 + y.0, x.1 + y.1),
            BinOp::Sub => (x.0 - y.1, x.1 - y.0),
            BinOp::Mul => {
                let c = [x.0 * y.0, x.0 * y.1, x.1 * y.0, x.1 * y.1];
                (*c.iter().min().expect("four"), *c.iter().max().expect("four"))
            }
            // the quotient is never larger than the dividend, except for MIN / -1; a divisor of 0
            // gives NULL
            _ => {
                let m = magnitude(x);
                if x.0 == ty.0 && y.0 <= -1 && y.1 >= -1 {
                    return None;
                }
                (-m, m)
            }
        };
        (r.0 >= ty.0 && r.1 <= ty.1).then_some(r)
    }

    /// Marks integer arithmetic that stays in range, so it needs no overflow check.
    pub(super) fn prove_fits(&self, e: &mut TExpr, row: Option<&Row>) {
        if !e.ty.base.is_integer() {
            return;
        }
        let proven = match &e.kind {
            TKind::Unary { op: UnOp::Neg, expr } => self.int_range(expr, row).is_some_and(|r| { let t = type_range(&e.ty.base); -r.1 >= t.0 && -r.0 <= t.1 }),
            TKind::Binary { op, lhs, rhs } if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv) => self.arith(*op, lhs, rhs, row).is_some(),
            _ => false,
        };
        e.fits = proven;
    }
}

/// The first part of a check that a CHECK constraint cannot have.
fn not_for_check(e: &TExpr) -> Option<(Span, &'static str)> {
    let why = match &e.kind {
        TKind::Exists { .. } | TKind::InSubquery { .. } | TKind::Subquery { .. } => Some("other rows or tables"),
        TKind::Raw { .. } => Some("raw SQL"),
        TKind::Func { func: Func::Now | Func::Today, .. } => Some("the current time, which changes"),
        TKind::Param { .. } => Some("a parameter"),
        TKind::StrMatch { kind: StrMatch::Like, .. } => Some("a `.like(...)` pattern that is not a literal"),
        _ => None,
    };
    if let Some(w) = why {
        return Some((e.span.clone(), w));
    }
    e.children().into_iter().find_map(not_for_check)
}
