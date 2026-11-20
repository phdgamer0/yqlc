//! Semantics-preserving rewrites of the typed IR (docs/SPEC.md §15).
//! Only provably equivalent rewrites are made; anything uncertain is left untouched.
use crate::ast::{BinOp, UnOp};
use crate::ir::*;
use crate::diag::Span;

/// The rewrites made, for `--explain-opt`: where, and what was done.
pub type Log = Vec<(Span, String)>;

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

pub fn optimize(stmts: &mut [Stmt], level: u8) -> Log {
    let mut log = Log::new();
    if level == 0 {
        return log;
    }
    for s in stmts {
        for e in s.kind.exprs_mut() {
            simplify(e, &mut log);
        }
        match &mut s.kind {
            StmtKind::Select(sel) => select(sel, &mut log),
            StmtKind::Insert(Insert { source: InsertSource::Query(sel), .. }) => select(sel, &mut log),
            // Filters of writes are only de-duplicated: a write never loses a filter.
            StmtKind::Update(u) => dedupe(&mut u.wheres, &mut log),
            StmtKind::Delete(d) => dedupe(&mut d.wheres, &mut log),
            StmtKind::Insert(_) | StmtKind::Ddl(_) => {}
        }
        inline_ctes(s, &mut log);
        push_into_grouped_ctes(s, &mut log);
        for_each_select(s, &mut |sel| {
            for e in sel.own_exprs_mut() {
                in_to_exists(e, &mut log);
            }
        });
        if level >= 2 {
            for_each_select(s, &mut |sel| {
                eliminate_left_joins(sel, &mut log);
                drop_distinct(sel, &mut log);
            });
            prune_ctes(s, &mut log);
        }
    }
    log.sort_by_key(|(s, _)| (s.start, s.end));
    log
}

// ----- -O1: `let`s and subqueries -------------------------------------------------------------

/// How many sources (`FROM` / joins, in every select of the statement) read the `let` `name`.
fn source_count(s: &mut Stmt, name: &str) -> usize {
    let mut n = 0;
    for_each_select(s, &mut |sel| {
        n += usize::from(sel.from.table == name) + sel.joins.iter().filter(|j| j.source.table == name).count();
    });
    n
}

/// The statement's own select (a query, or the rows of an insert), if it has one.
fn main_select(s: &mut Stmt) -> Option<&mut Select> {
    match &mut s.kind {
        StmtKind::Select(sel) | StmtKind::Insert(Insert { source: InsertSource::Query(sel), .. }) => Some(sel),
        _ => None,
    }
}

/// Whether a subquery in `e` refers to the source `alias` (a correlated reference).
fn mentioned_in_subquery(e: &TExpr, alias: &str) -> bool {
    if let Some(select) = e.subquery()
        && select.exprs().iter().any(|x| mentions(x, alias))
    {
        return true;
    }
    e.children().iter().any(|c| mentioned_in_subquery(c, alias))
}

/// The source aliases declared by the subqueries in `e`, at any depth.
fn subquery_aliases(e: &TExpr, out: &mut Vec<String>) {
    if let Some(select) = e.subquery() {
        fn of(sel: &Select, out: &mut Vec<String>) {
            out.push(sel.from.alias.clone());
            out.extend(sel.joins.iter().map(|j| j.source.alias.clone()));
            for (_, part) in &sel.compound {
                of(part, out);
            }
            for x in sel.exprs() {
                subquery_aliases(x, out);
            }
        }
        of(select, out);
    }
    for c in e.children() {
        subquery_aliases(c, out);
    }
}

/// Replaces the columns of `alias` with the expressions of the `let`'s output columns.
fn substitute(e: &mut TExpr, alias: &str, cols: &[OutCol]) {
    if let TKind::Column { table, name } = &e.kind
        && table == alias
        && let Some(c) = cols.iter().find(|c| c.name == *name)
    {
        let span = e.span.clone();
        *e = c.expr.clone();
        e.span = span;
        return;
    }
    for c in e.children_mut() {
        substitute(c, alias, cols);
    }
}

/// A `let` that only filters and projects rows (its rows are in one-to-one correspondence with
/// rows of its sources), so its filters and expressions can move into the query that reads it.
fn plain(sel: &Select) -> bool {
    sel.compound.is_empty()
        && sel.group_by.is_empty()
        && sel.having.is_empty()
        && !sel.distinct
        && sel.order.is_empty()
        && sel.limit.is_none()
        && sel.offset.is_none()
        && !sel.one
        && !sel.cols.iter().any(|c| c.expr.has_agg() || c.expr.has_window())
}

/// The outer query keeps every row of its main source through its joins: filtering that source
/// before or after them is the same.
fn joins_keep_main_rows(sel: &Select) -> bool {
    sel.joins.iter().all(|j| matches!(j.kind, JoinKind::Inner | JoinKind::Left | JoinKind::Cross))
}

/// A `let` read once, as the main source of the statement's query, whose query only filters and
/// projects: its sources, joins and filters move into the outer query and its columns are
/// replaced by their expressions (`WITH l AS (SELECT … WHERE a) SELECT … FROM l WHERE b` →
/// `SELECT … WHERE a AND b`).
fn inline_ctes(s: &mut Stmt, log: &mut Log) {
    loop {
        let mut done = None;
        for i in (0..s.ctes.len()).rev() {
            let c = &s.ctes[i];
            if c.recursive || c.values.is_some() || !plain(&c.select) {
                continue;
            }
            let name = c.name.clone();
            if source_count(s, &name) != 1 {
                continue;
            }
            let mut inner = s.ctes[i].select.clone();
            // every alias in the statement, so a renamed one is fresh
            let mut taken: Vec<String> = Vec::new();
            for_each_select(s, &mut |sel| {
                taken.push(sel.from.alias.clone());
                taken.extend(sel.joins.iter().map(|j| j.source.alias.clone()));
            });
            let Some(outer) = main_select(s) else { break };
            if outer.from.table != name || !outer.compound.is_empty() || !joins_keep_main_rows(outer) {
                continue;
            }
            let alias = outer.from.alias.clone();
            if outer.own_exprs_mut().iter().any(|e| mentioned_in_subquery(e, &alias)) {
                continue;
            }
            // an alias of the `let` that the outer query (or one of its subqueries) also declares
            // would make references bind to the wrong table: the `let`'s gets a fresh name
            let mut outer_aliases: Vec<String> = outer.joins.iter().map(|j| j.source.alias.clone()).collect();
            for e in outer.own_exprs_mut() {
                subquery_aliases(e, &mut outer_aliases);
            }
            let inner_aliases: Vec<String> = std::iter::once(inner.from.alias.clone()).chain(inner.joins.iter().map(|j| j.source.alias.clone())).collect();
            for a in inner_aliases.iter().filter(|a| outer_aliases.contains(a)) {
                let fresh = (2..).map(|k| format!("{a}_{k}")).find(|f| !taken.iter().any(|t| t.eq_ignore_ascii_case(f))).expect("a free name");
                inner.rename_alias(a, &fresh);
                taken.push(fresh);
            }
            for e in outer.own_exprs_mut() {
                substitute(e, &alias, &inner.cols);
            }
            outer.from = inner.from;
            outer.joins.splice(0..0, inner.joins);
            outer.wheres.splice(0..0, inner.wheres);
            done = Some(i);
            break;
        }
        let Some(i) = done else { return };
        let c = s.ctes.remove(i);
        let at = c.select.cols.first().map(|c| c.expr.span.clone()).unwrap_or(0..0);
        log.push((at, format!("inlined `let {}`, which is read once, into the query that reads it", c.name)));
    }
}

/// Filters of the outer query on the group keys of a grouped `let` it reads once, as its main
/// source, move into the `let`: filtering rows by a key before grouping keeps exactly the groups
/// that filtering after grouping would keep.
fn push_into_grouped_ctes(s: &mut Stmt, log: &mut Log) {
    for i in 0..s.ctes.len() {
        let c = &s.ctes[i];
        let sel = &c.select;
        if c.recursive || c.values.is_some() || sel.group_by.is_empty() || !sel.compound.is_empty() || sel.limit.is_some() || sel.offset.is_some() || sel.cols.iter().any(|c| c.expr.has_window()) {
            continue;
        }
        let name = c.name.clone();
        if source_count(s, &name) != 1 {
            continue;
        }
        let cols = s.ctes[i].select.cols.clone();
        let keys = s.ctes[i].select.group_by.clone();
        let sources: Vec<From> = std::iter::once(s.ctes[i].select.from.clone()).chain(s.ctes[i].select.joins.iter().map(|j| j.source.clone())).collect();
        let Some(outer) = main_select(s) else { return };
        if outer.from.table != name || !outer.compound.is_empty() || !joins_keep_main_rows(outer) {
            continue;
        }
        let alias = outer.from.alias.clone();
        // columns of the `let` that are group keys. A key with another collation than BINARY groups
        // values that a BINARY comparison (`starts_with`, `++` …) tells apart, so a filter on it is
        // not a filter on groups.
        let key_cols: Vec<&str> = cols.iter().filter(|c| keys.iter().any(|k| k.same(&c.expr)) && (!stored_as_text(&c.expr.ty.base) || expr_collation(&c.expr, &sources) == "BINARY")).map(|c| c.name.as_str()).collect();
        let movable = |w: &TExpr| -> bool {
            fn only_keys(e: &TExpr, alias: &str, keys: &[&str]) -> bool {
                match &e.kind {
                    TKind::Column { table, name } => table == alias && keys.contains(&name.as_str()),
                    TKind::Exists { .. } | TKind::InSubquery { .. } | TKind::Subquery { .. } => false,
                    _ => e.children().iter().all(|c| only_keys(c, alias, keys)),
                }
            }
            !w.has_agg() && !w.has_window() && w.has_column() && only_keys(w, &alias, &key_cols)
        };
        // `a && b` filters like two filters, so each conjunct may move on its own
        fn split(e: TExpr, out: &mut Vec<TExpr>) {
            match e.kind {
                TKind::Binary { op: BinOp::And, lhs, rhs } => {
                    split(*lhs, out);
                    split(*rhs, out);
                }
                _ => out.push(e),
            }
        }
        if !outer.wheres.iter().any(|w| conjuncts(w).iter().any(|c| movable(c))) {
            continue;
        }
        let mut parts = Vec::new();
        for w in std::mem::take(&mut outer.wheres) {
            split(w, &mut parts);
        }
        let (moved, kept): (Vec<TExpr>, Vec<TExpr>) = parts.into_iter().partition(|w| movable(w));
        outer.wheres = kept;
        let target = &mut s.ctes[i].select;
        for mut w in moved {
            substitute(&mut w, &alias, &cols);
            log.push((w.span.clone(), format!("moved a filter on a group key into `let {name}`, before grouping")));
            target.wheres.push(w);
        }
    }
}

/// A correlated `x.in(q)` whose column can't be NULL → `EXISTS (q WHERE x = col)`, which can stop
/// at the first match and use an index on `col`. An uncorrelated one is left alone: SQLite
/// computes it once.
fn in_to_exists(e: &mut TExpr, log: &mut Log) {
    for c in e.children_mut() {
        in_to_exists(c, log);
    }
    let TKind::InSubquery { expr, select, skip_nulls: false, correlated: true } = &e.kind else { return };
    let simple = select.cols.len() == 1 && !select.cols[0].expr.ty.nullable && select.compound.is_empty() && select.group_by.is_empty() && select.limit.is_none() && select.offset.is_none() && !select.cols[0].expr.has_agg() && !select.cols[0].expr.has_window();
    // the receiver moves into the subquery: an alias the subquery declares would capture it
    let declared = std::iter::once(&select.from).chain(select.joins.iter().map(|j| &j.source));
    let captured = declared.clone().any(|s| mentions(expr, &s.alias));
    if !simple || captured || expr.has_agg() || expr.has_window() {
        return;
    }
    let mut sel = (**select).clone();
    let col = sel.cols[0].expr.clone();
    let eq = TExpr { kind: TKind::Binary { op: BinOp::Eq, lhs: expr.clone(), rhs: Box::new(col) }, ty: crate::types::Ty::bool(), span: e.span.clone(), fits: false };
    sel.wheres.push(eq);
    sel.distinct = false;
    log.push((e.span.clone(), "rewrote `.in(subquery)` as EXISTS: the column is never NULL, and EXISTS stops at the first match".to_string()));
    e.kind = TKind::Exists { select: Box::new(sel), correlated: true };
}

// ----- -O2: joins and projections -------------------------------------------------------------

/// Runs `f` on every select of a statement: the statement's own, its `let`s, the parts of set
/// operations and every subquery.
fn for_each_select(s: &mut Stmt, f: &mut dyn FnMut(&mut Select)) {
    fn walk_select(sel: &mut Select, f: &mut dyn FnMut(&mut Select)) {
        f(sel);
        for (_, part) in &mut sel.compound {
            walk_select(part, f);
        }
        for e in sel.own_exprs_mut() {
            walk_expr(e, f);
        }
    }
    fn walk_expr(e: &mut TExpr, f: &mut dyn FnMut(&mut Select)) {
        if let Some(select) = e.subquery_mut() {
            walk_select(select, f);
        }
        for c in e.children_mut() {
            walk_expr(c, f);
        }
    }
    for c in &mut s.ctes {
        walk_select(&mut c.select, f);
    }
    match &mut s.kind {
        StmtKind::Select(sel) | StmtKind::Insert(Insert { source: InsertSource::Query(sel), .. }) => walk_select(sel, f),
        _ => {
            for e in s.kind.exprs_mut() {
                walk_expr(e, f);
            }
        }
    }
}

/// Whether `e` (or a subquery in it) refers to a column of the source named `alias`. Subqueries
/// with a source of the same alias count too, which only makes the caller more careful.
pub(crate) fn mentions(e: &TExpr, alias: &str) -> bool {
    if matches!(&e.kind, TKind::Column { table, .. } if table == alias) {
        return true;
    }
    if let Some(select) = e.subquery()
        && select.exprs().iter().any(|x| mentions(x, alias))
    {
        return true;
    }
    e.children().iter().any(|c| mentions(c, alias))
}

pub(crate) fn conjuncts(e: &TExpr) -> Vec<&TExpr> {
    match &e.kind {
        TKind::Binary { op: BinOp::And, lhs, rhs } => {
            let mut v = conjuncts(lhs);
            v.extend(conjuncts(rhs));
            v
        }
        _ => vec![e],
    }
}

/// The collation SQLite gives `e`: a column's own (through guards and casts), else BINARY.
pub(crate) fn expr_collation<'a>(e: &'a TExpr, sources: &'a [From]) -> &'a str {
    match &e.kind {
        TKind::Guard { how, .. } if how.collate.is_some() => how.collate.as_deref().unwrap_or("BINARY"),
        TKind::Guard { expr, .. } | TKind::Cast { expr, .. } => expr_collation(expr, sources),
        TKind::Column { table, name } => sources.iter().find(|s| s.alias == *table).map_or("BINARY", |s| s.collation(name)),
        _ => "BINARY",
    }
}

/// Values SQLite stores and compares as text, so a collation applies to them.
pub fn stored_as_text(b: &crate::types::Base) -> bool {
    use crate::types::Base;
    !matches!(b, Base::I32 | Base::I64 | Base::F64 | Base::Decimal | Base::Bool | Base::Bytes)
}

/// Whether SQLite may take a collation from `e`: a column, also through `CAST` and unary operators.
pub(crate) fn carries_collation(e: &TExpr) -> bool {
    match &e.kind {
        TKind::Column { .. } => true,
        TKind::Guard { how, .. } if how.collate.is_some() => true,
        TKind::Cast { expr, .. } | TKind::Unary { expr, .. } | TKind::Guard { expr, .. } => carries_collation(expr),
        _ => false,
    }
}

/// The columns of `alias` that a join condition fixes to one value each: conjuncts `alias.c = x`
/// where `x` does not depend on `alias`. SQLite compares text with the collation of the left
/// operand when it is a column, so for text `alias.c` must be on the left, or `x` must not be a
/// column (the key is BINARY; another collation could match several rows).
fn pinned_columns<'a>(on: &'a TExpr, alias: &str, sources: &[From]) -> Vec<&'a str> {
    conjuncts(on)
        .into_iter()
        .filter_map(|c| {
            let TKind::Binary { op: BinOp::Eq, lhs, rhs } = &c.kind else { return None };
            let col = |e: &'a TExpr| match &e.unguarded().kind {
                TKind::Column { table, name } if table == alias => Some(name.as_str()),
                _ => None,
            };
            // the key is BINARY; with the key on the right, a column on the left decides
            let binary_left = |l: &TExpr| !stored_as_text(&l.ty.base) || !carries_collation(l) || expr_collation(l, sources) == "BINARY";
            match (col(lhs), col(rhs)) {
                (Some(n), None) if !mentions(rhs, alias) => Some(n),
                (None, Some(n)) if !mentions(lhs, alias) && binary_left(lhs) => Some(n),
                _ => None,
            }
        })
        .collect()
}

/// A `left_join` none of whose columns are used, joined on a unique key of its table: every row
/// has at most one match, so the join neither adds nor removes rows and can be dropped.
/// A row limit without an order: which rows it keeps depends on the plan, so rewrites that may
/// change the plan are skipped to keep the rows the same at every level.
fn unordered_limit(sel: &Select) -> bool {
    (sel.limit.is_some() || sel.offset.is_some()) && sel.order.is_empty()
}

fn eliminate_left_joins(sel: &mut Select, log: &mut Log) {
    if unordered_limit(sel) {
        return;
    }
    let mut i = sel.joins.len();
    while i > 0 {
        i -= 1;
        let j = &sel.joins[i];
        if j.kind != JoinKind::Left {
            continue;
        }
        let alias = j.source.alias.as_str();
        let Some(on) = &j.on else { continue };
        let sources: Vec<From> = std::iter::once(sel.from.clone()).chain(sel.joins.iter().map(|j| j.source.clone())).collect();
        let pinned = pinned_columns(on, alias, &sources);
        if !j.source.keys.iter().any(|(k, _)| k.iter().all(|c| pinned.contains(&c.as_str()))) {
            continue;
        }
        let used = sel.cols.iter().map(|c| &c.expr).chain(&sel.wheres).chain(&sel.group_by).chain(&sel.having).chain(sel.order.iter().map(|k| &k.expr))
            .chain(sel.joins.iter().enumerate().filter(|(k, _)| *k != i).filter_map(|(_, j)| j.on.as_ref()))
            .any(|e| mentions(e, alias));
        if used {
            continue;
        }
        log.push((on.span.clone(), format!("removed `left_join` of `{}`: none of its columns are used, and it matches at most one row", j.source.table)));
        sel.joins.remove(i);
    }
}

/// `.distinct()` when every row already differs: the selected columns include a NOT NULL unique
/// key of every source.
fn drop_distinct(sel: &mut Select, log: &mut Log) {
    if !sel.distinct || unordered_limit(sel) || !sel.compound.is_empty() || !sel.group_by.is_empty() || sel.cols.iter().any(|c| c.expr.has_agg()) {
        return;
    }
    let selected: Vec<(&str, &str)> = sel
        .cols
        .iter()
        .filter_map(|c| match &c.expr.unguarded().kind {
            TKind::Column { table, name } => Some((table.as_str(), name.as_str())),
            _ => None,
        })
        .collect();
    let keyed = |s: &From| s.keys.iter().any(|(k, not_null)| *not_null && k.iter().all(|c| selected.contains(&(s.alias.as_str(), c.as_str()))));
    if keyed(&sel.from) && sel.joins.iter().all(|j| keyed(&j.source)) {
        let at = sel.cols.first().map(|c| c.expr.span.clone()).unwrap_or(0..0);
        log.push((at, "removed `.distinct()`: the selected columns include a unique key of every table, so the rows are already distinct".to_string()));
        sel.distinct = false;
    }
}

/// Every column name referred to in `e`, including inside subqueries.
fn column_names<'a>(e: &'a TExpr, out: &mut Vec<&'a str>) {
    if let TKind::Column { name, .. } = &e.kind {
        out.push(name);
    }
    if let Some(select) = e.subquery() {
        for x in select.exprs() {
            column_names(x, out);
        }
        // `x.in(q)` reads the subquery's first output column by name
        out.extend(select.cols.iter().map(|c| c.name.as_str()));
    }
    for c in e.children() {
        column_names(c, out);
    }
}

/// Indices of the output columns of `s.ctes[i]` that nothing in the statement reads (any use of
/// the name, in any table, counts as a read). None when they cannot be judged: in a write (its
/// filters and values are not collected here), or for a `let` whose columns decide its rows
/// (recursive, distinct, combined, or limited without an order).
pub(crate) fn unused_cte_columns(s: &Stmt, i: usize) -> Option<Vec<usize>> {
    match &s.kind {
        StmtKind::Select(sel) | StmtKind::Insert(Insert { source: InsertSource::Query(sel), .. }) => unused_columns_of(&s.ctes, sel, i),
        _ => None,
    }
}

/// `unused_cte_columns` for the `let`s `ctes` of the query `main` (a statement's, or a view's).
pub(crate) fn unused_columns_of(ctes: &[crate::ir::Cte], main: &Select, i: usize) -> Option<Vec<usize>> {
    let c = &ctes[i];
    if c.recursive || c.select.distinct || unordered_limit(&c.select) || !c.select.compound.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = Vec::new();
    let mut exprs: Vec<&TExpr> = Vec::new();
    let parts: Vec<&Select> = ctes.iter().enumerate().filter(|(k, _)| *k != i).map(|(_, o)| &o.select).chain(std::iter::once(main)).collect();
    for sel in parts {
        exprs.extend(sel.exprs());
        names.extend(sel.cols.iter().map(|c| c.name.as_str()));
    }
    for e in exprs {
        column_names(e, &mut names);
    }
    Some(c.select.cols.iter().enumerate().filter(|(_, col)| !names.contains(&col.name.as_str())).map(|(k, _)| k).collect())
}

/// Output columns of a `let` that nothing in the statement reads are dropped.
fn prune_ctes(s: &mut Stmt, log: &mut Log) {
    for i in 0..s.ctes.len() {
        if s.ctes[i].values.is_some() {
            continue;
        }
        let Some(unused) = unused_cte_columns(s, i) else { continue };
        // a select needs at least one column
        let unused = if unused.len() == s.ctes[i].select.cols.len() { unused[1..].to_vec() } else { unused };
        if unused.is_empty() {
            continue;
        }
        let c = &mut s.ctes[i];
        let name = c.name.clone();
        for k in unused.into_iter().rev() {
            let col = c.select.cols.remove(k);
            log.push((col.expr.span.clone(), format!("removed column `{}` of `let {name}`: nothing reads it", col.name)));
        }
    }
}

/// Identical predicates are only needed once.
fn dedupe(preds: &mut Vec<TExpr>, log: &mut Log) {
    let mut unique: Vec<TExpr> = Vec::new();
    for w in preds.drain(..) {
        if unique.iter().any(|u| u.same(&w)) {
            log.push((w.span.clone(), "removed a filter that repeats an earlier one".to_string()));
        }
        else {
            unique.push(w);
        }
    }
    *preds = unique;
}

/// Drops filters that folded to `true`; they filter nothing (the checker rejects a literal
/// `where(true)`, but folding may produce one).
fn drop_true(preds: &mut Vec<TExpr>, log: &mut Log) {
    preds.retain(|w| {
        let t = matches!(w.kind, TKind::Bool(true));
        if t {
            log.push((w.span.clone(), "removed a filter that is always true".to_string()));
        }
        !t
    });
}

fn select(sel: &mut Select, log: &mut Log) {
    drop_true(&mut sel.wheres, log);
    dedupe(&mut sel.wheres, log);
    drop_true(&mut sel.having, log);
}

fn as_bool(e: &TExpr) -> Option<bool> {
    match e.kind {
        TKind::Bool(b) => Some(b),
        _ => None,
    }
}

/// Bottom-up simplification of a single expression.
pub fn expr(e: &mut TExpr) {
    simplify(e, &mut Log::new());
}

fn simplify(e: &mut TExpr, log: &mut Log) {
    let mut rec = |x: &mut TExpr| simplify(x, log);
    match &mut e.kind {
        TKind::Unary { expr: inner, .. } => rec(inner),
        TKind::Binary { lhs, rhs, .. } => {
            rec(lhs);
            rec(rhs);
        }
        TKind::IsNull { expr: inner, .. } | TKind::Like { expr: inner, .. } | TKind::Cast { expr: inner, .. } | TKind::Truncate { expr: inner, .. } => rec(inner),
        TKind::StrMatch { expr: a, pat: b, .. } => {
            rec(a);
            rec(b);
        }
        TKind::Func { args, .. } => args.iter_mut().for_each(rec),
        TKind::InList { expr: a, items } => {
            rec(a);
            items.iter_mut().for_each(rec);
        }
        TKind::Between { expr: a, lo, hi } => {
            rec(a);
            rec(lo);
            rec(hi);
        }
        TKind::Agg { arg: Some(a), .. } => rec(a),
        TKind::Window(w) => w.exprs_mut().for_each(rec),
        TKind::Guard { expr: inner, .. } => rec(inner),
        TKind::Case { scrutinee, whens, otherwise } => {
            if let Some(x) = scrutinee {
                rec(x);
            }
            for (w, t) in whens {
                rec(w);
                rec(t);
            }
            if let Some(o) = otherwise {
                rec(o);
            }
        }
        TKind::InSubquery { expr: x, .. } => rec(x),
        _ => {}
    }
    let replacement: Option<(TKind, &str)> = match &e.kind {
        TKind::Binary { op, lhs, rhs } => match (op, &lhs.kind, &rhs.kind) {
            (_, TKind::Int(a), TKind::Int(b)) => fold_int(*op, *a, *b).map(|v| (TKind::Int(v), "folded the constant")),
            (BinOp::Concat, TKind::Str(a), TKind::Str(b)) => Some((TKind::Str(format!("{a}{b}")), "folded the constant")),
            // x && true -> x, x && false -> false (operands are non-null bools, so this is exact)
            (BinOp::And, _, _) => match (as_bool(lhs), as_bool(rhs)) {
                (Some(true), _) => Some((rhs.kind.clone(), "removed `true &&`")),
                (_, Some(true)) => Some((lhs.kind.clone(), "removed `&& true`")),
                (Some(false), _) | (_, Some(false)) => Some((TKind::Bool(false), "`&& false` is always false")),
                _ => None,
            },
            (BinOp::Or, _, _) => match (as_bool(lhs), as_bool(rhs)) {
                (Some(false), _) => Some((rhs.kind.clone(), "removed `false ||`")),
                (_, Some(false)) => Some((lhs.kind.clone(), "removed `|| false`")),
                (Some(true), _) | (_, Some(true)) => Some((TKind::Bool(true), "`|| true` is always true")),
                _ => None,
            },
            _ => None,
        },
        TKind::Unary { op: UnOp::Not, expr: inner } => match &inner.kind {
            TKind::Bool(b) => Some((TKind::Bool(!b), "folded the constant")),
            TKind::Unary { op: UnOp::Not, expr: x } => Some((x.kind.clone(), "removed a double negation")),
            _ => None,
        },
        TKind::Unary { op: UnOp::Neg, expr: inner } => match &inner.kind {
            TKind::Int(v) => v.checked_neg().map(|v| (TKind::Int(v), "folded the constant")),
            TKind::Unary { op: UnOp::Neg, expr: x } if x.ty.base.is_integer() || x.ty.base == crate::types::Base::F64 => Some((x.kind.clone(), "removed a double negation")),
            _ => None,
        },
        _ => None,
    };
    if let Some((k, what)) = replacement {
        let shown = match &k {
            TKind::Int(v) => format!(" to `{v}`"),
            TKind::Bool(b) => format!(" to `{b}`"),
            TKind::Str(s) if s.chars().count() <= 40 => format!(" to `{s:?}`"),
            _ => String::new(),
        };
        let shown = if what == "folded the constant" { shown } else { String::new() };
        log.push((e.span.clone(), format!("{what}{shown}")));
        e.kind = k;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Base, Ty};

    fn int(v: i64) -> TExpr {
        TExpr { kind: TKind::Int(v), ty: Ty::new(Base::I64), span: 0..0, fits: false }
    }
    fn b(v: bool) -> TExpr {
        TExpr { kind: TKind::Bool(v), ty: Ty::bool(), span: 0..0, fits: false }
    }
    fn col() -> TExpr {
        TExpr { kind: TKind::Column { table: "T".into(), name: "c".into() }, ty: Ty::bool(), span: 0..0, fits: false }
    }
    fn bin(op: BinOp, l: TExpr, r: TExpr) -> TExpr {
        let ty = l.ty.clone();
        TExpr { kind: TKind::Binary { op, lhs: Box::new(l), rhs: Box::new(r) }, ty, span: 0..0, fits: false }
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
        let mut e = TExpr { kind: TKind::Unary { op: UnOp::Not, expr: Box::new(TExpr { kind: TKind::Unary { op: UnOp::Not, expr: Box::new(col()) }, ty: Ty::bool(), span: 0..0, fits: false }) }, ty: Ty::bool(), span: 0..0, fits: false };
        expr(&mut e);
        assert_eq!(e.kind, col().kind);
    }
}
