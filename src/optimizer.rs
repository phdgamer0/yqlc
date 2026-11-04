//! Semantics-preserving rewrites of the typed IR (docs/SPEC.md §15).
//! Only provably equivalent rewrites are made; anything uncertain is left untouched.
use crate::ast::{BinOp, UnOp};
use crate::ir::*;

/// Constant-folds integer arithmetic exactly as SQLite evaluates it. Returns None on overflow or
/// division by zero (the checker reports those, so they never reach the optimizer).
pub fn fold_int(op: BinOp, a: i64, b: i64) -> Option<i64> {
    match op {
        BinOp::Add => a.checked_add(b),
        BinOp::Sub => a.checked_sub(b),
        BinOp::Mul => a.checked_mul(b),
        // SQL integer division and remainder truncate toward zero, like Rust.
        BinOp::Div => a.checked_div(b),
        // i64::MIN % -1 is 0 (Rust's checked_rem reports it as overflow)
        BinOp::Mod if b == -1 => Some(0),
        BinOp::Mod => a.checked_rem(b),
        BinOp::FloorDiv => {
            let q = a.checked_div(b)?;
            let r = a.checked_rem(b)?;
            if r != 0 && ((r < 0) != (b < 0)) { q.checked_sub(1) } else { Some(q) }
        }
        _ => None,
    }
}

pub fn optimize(stmts: &mut [Stmt], level: u8) {
    if level == 0 {
        return;
    }
    for s in stmts {
        for e in s.kind.exprs_mut() {
            expr(e);
        }
        match &mut s.kind {
            StmtKind::Select(sel) => select(sel),
            StmtKind::Insert(Insert { source: InsertSource::Query(sel), .. }) => select(sel),
            // Filters of writes are only de-duplicated: a write never loses a filter.
            StmtKind::Update(u) => dedupe(&mut u.wheres),
            StmtKind::Delete(d) => dedupe(&mut d.wheres),
            StmtKind::Insert(_) => {}
        }
    }
}

/// Identical predicates are only needed once.
fn dedupe(preds: &mut Vec<TExpr>) {
    let mut unique: Vec<TExpr> = Vec::new();
    for w in preds.drain(..) {
        if !unique.iter().any(|u| u.same(&w)) {
            unique.push(w);
        }
    }
    *preds = unique;
}

fn select(sel: &mut Select) {
    // `where(true)` filters nothing (the checker rejects it, but folding may produce it)
    sel.wheres.retain(|w| !matches!(w.kind, TKind::Bool(true)));
    dedupe(&mut sel.wheres);
    sel.having.retain(|h| !matches!(h.kind, TKind::Bool(true)));
}

fn as_bool(e: &TExpr) -> Option<bool> {
    match e.kind {
        TKind::Bool(b) => Some(b),
        _ => None,
    }
}

/// Bottom-up simplification of a single expression.
pub fn expr(e: &mut TExpr) {
    match &mut e.kind {
        TKind::Unary { expr: inner, .. } => expr(inner),
        TKind::Binary { lhs, rhs, .. } => {
            expr(lhs);
            expr(rhs);
        }
        TKind::IsNull { expr: inner, .. } | TKind::Like { expr: inner, .. } | TKind::Cast { expr: inner, .. } | TKind::Truncate { expr: inner, .. } => expr(inner),
        TKind::StrMatch { expr: a, pat: b, .. } => {
            expr(a);
            expr(b);
        }
        TKind::Func { args, .. } => args.iter_mut().for_each(expr),
        TKind::InList { expr: a, items } => {
            expr(a);
            items.iter_mut().for_each(expr);
        }
        TKind::Between { expr: a, lo, hi } => {
            expr(a);
            expr(lo);
            expr(hi);
        }
        TKind::Agg { arg: Some(a), .. } => expr(a),
        _ => {}
    }
    let replacement: Option<TKind> = match &e.kind {
        TKind::Binary { op, lhs, rhs } => match (op, &lhs.kind, &rhs.kind) {
            (_, TKind::Int(a), TKind::Int(b)) => fold_int(*op, *a, *b).map(TKind::Int),
            (BinOp::Concat, TKind::Str(a), TKind::Str(b)) => Some(TKind::Str(format!("{a}{b}"))),
            // x && true -> x, x && false -> false (operands are non-null bools, so this is exact)
            (BinOp::And, _, _) => match (as_bool(lhs), as_bool(rhs)) {
                (Some(true), _) => Some(rhs.kind.clone()),
                (_, Some(true)) => Some(lhs.kind.clone()),
                (Some(false), _) | (_, Some(false)) => Some(TKind::Bool(false)),
                _ => None,
            },
            (BinOp::Or, _, _) => match (as_bool(lhs), as_bool(rhs)) {
                (Some(false), _) => Some(rhs.kind.clone()),
                (_, Some(false)) => Some(lhs.kind.clone()),
                (Some(true), _) | (_, Some(true)) => Some(TKind::Bool(true)),
                _ => None,
            },
            _ => None,
        },
        TKind::Unary { op: UnOp::Not, expr: inner } => match &inner.kind {
            TKind::Bool(b) => Some(TKind::Bool(!b)),
            TKind::Unary { op: UnOp::Not, expr: x } => Some(x.kind.clone()),
            _ => None,
        },
        TKind::Unary { op: UnOp::Neg, expr: inner } => match &inner.kind {
            TKind::Int(v) => v.checked_neg().map(TKind::Int),
            TKind::Unary { op: UnOp::Neg, expr: x } if x.ty.base.is_integer() || x.ty.base == crate::types::Base::F64 => Some(x.kind.clone()),
            _ => None,
        },
        _ => None,
    };
    if let Some(k) = replacement {
        e.kind = k;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Base, Ty};

    fn int(v: i64) -> TExpr {
        TExpr { kind: TKind::Int(v), ty: Ty::new(Base::I64), span: 0..0 }
    }
    fn b(v: bool) -> TExpr {
        TExpr { kind: TKind::Bool(v), ty: Ty::bool(), span: 0..0 }
    }
    fn col() -> TExpr {
        TExpr { kind: TKind::Column { table: "T".into(), name: "c".into() }, ty: Ty::bool(), span: 0..0 }
    }
    fn bin(op: BinOp, l: TExpr, r: TExpr) -> TExpr {
        let ty = l.ty.clone();
        TExpr { kind: TKind::Binary { op, lhs: Box::new(l), rhs: Box::new(r) }, ty, span: 0..0 }
    }

    #[test]
    fn floor_division_matches_math() {
        for a in -7i64..=7 {
            for d in [-3i64, -2, -1, 1, 2, 3] {
                let expected = (a as f64 / d as f64).floor() as i64;
                assert_eq!(fold_int(BinOp::FloorDiv, a, d), Some(expected), "{a} // {d}");
            }
        }
        assert_eq!(fold_int(BinOp::Div, -7, 2), Some(-3));
        assert_eq!(fold_int(BinOp::Mod, -7, 2), Some(-1));
        assert_eq!(fold_int(BinOp::Div, i64::MIN, -1), None);
        assert_eq!(fold_int(BinOp::Add, i64::MAX, 1), None);
    }

    #[test]
    fn folds_constants_and_booleans() {
        let mut e = bin(BinOp::Mul, int(1000), int(60));
        expr(&mut e);
        assert_eq!(e.kind, TKind::Int(60000));
        let mut e = bin(BinOp::And, col(), b(true));
        expr(&mut e);
        assert_eq!(e.kind, col().kind);
        let mut e = bin(BinOp::Or, col(), b(true));
        expr(&mut e);
        assert_eq!(e.kind, TKind::Bool(true));
        let mut e = TExpr { kind: TKind::Unary { op: UnOp::Not, expr: Box::new(TExpr { kind: TKind::Unary { op: UnOp::Not, expr: Box::new(col()) }, ty: Ty::bool(), span: 0..0 }) }, ty: Ty::bool(), span: 0..0 };
        expr(&mut e);
        assert_eq!(e.kind, col().kind);
    }
}
