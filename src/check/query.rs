//! Query methods: safety markers, clause order, joins, grouping, and firing (docs/SPEC.md §4, §9, §16).
use super::*;

#[derive(Clone)]
pub(super) struct QState {
    pub(super) db: String,
    /// The FROM table first, then one entry per join.
    pub(super) sources: Vec<Source>,
    /// One per joined source (`sources[i + 1]`).
    pub(super) joins: Vec<(JoinKind, Option<TExpr>, Span)>,
    pub(super) source_span: Span,
    /// Set when the query comes from an alias or fn whose body already applied methods.
    pub(super) via_alias: Option<String>,
    pub(super) all_rows: Option<Span>,
    pub(super) first_where: Option<Span>,
    pub(super) wheres: Vec<TExpr>,
    pub(super) group: Option<(Vec<TExpr>, Span)>,
    pub(super) having: Vec<(TExpr, Span)>,
    pub(super) select: Option<(Vec<OutCol>, Span)>,
    pub(super) all_cols: Option<Span>,
    pub(super) order: Option<(Vec<OrderKey>, Span)>,
    pub(super) limit: Option<(TExpr, Span)>,
    pub(super) offset: Option<(TExpr, Span)>,
    pub(super) distinct: Option<Span>,
    pub(super) first: Option<Span>,
    /// `.insert(...)`, `.update(...)` or `.delete()`.
    pub(super) dml: Option<(Dml, Span)>,
    /// `.on_conflict(cols)` target, and what to do on a conflict.
    pub(super) conflict: Option<(Vec<String>, Span)>,
    pub(super) conflict_action: Option<(ConflictAction, Span)>,
    pub(super) returning: Option<(Vec<OutCol>, Span)>,
    /// A method argument referred to an enclosing query's row (this is a correlated subquery).
    pub(super) correlated: bool,
    /// After `.union(...)` & co: the combined select, whose output columns are now the source.
    pub(super) compound: Option<(Select, Span)>,
}

#[derive(Clone)]
pub(super) enum Dml {
    Insert { cols: Vec<String>, source: InsertSource },
    Update(Vec<(String, TExpr)>),
    Delete,
    /// A schema change (checked in `ddl.rs`).
    Ddl(Box<Ddl>),
}

impl Dml {
    pub(super) fn verb(&self) -> &'static str {
        match self {
            Dml::Insert { .. } => "insert",
            Dml::Update(_) => "update",
            Dml::Delete => "delete",
            Dml::Ddl(d) => Dml::ddl_verb(d),
        }
    }
}

/// Column names that suggest the value is a credential (`plaintext_secret`).
const SECRET_WORDS: &[&str] = &["password", "passwd", "pwd", "secret", "token", "api_key", "apikey"];

impl QState {
    pub(super) fn new(db: String, table: Rc<Table>, source_span: Span, alias: String) -> Self {
        let name = table.name.clone();
        Self {
            db,
            sources: vec![Source { name, alias, table, nullable: false }],
            joins: Vec::new(),
            source_span,
            via_alias: None,
            all_rows: None,
            first_where: None,
            wheres: Vec::new(),
            group: None,
            having: Vec::new(),
            select: None,
            all_cols: None,
            order: None,
            limit: None,
            offset: None,
            distinct: None,
            first: None,
            dml: None,
            conflict: None,
            conflict_action: None,
            returning: None,
            correlated: false,
            compound: None,
        }
    }

    /// Clauses that cannot be combined with an update or delete.
    pub(super) fn has_compound(&self) -> bool {
        self.compound.is_some()
    }

    pub(super) fn read_only_clause(&self) -> Option<(&'static str, Span)> {
        Self::earliest(vec![
            ("join", self.joins.first().map(|j| j.2.clone())),
            ("group_by", self.group.as_ref().map(|g| g.1.clone())),
            ("select", self.select.as_ref().map(|s| s.1.clone())),
            ("all_cols", self.all_cols.clone()),
            ("order_by", self.order.as_ref().map(|o| o.1.clone())),
            ("limit", self.limit.as_ref().map(|l| l.1.clone())),
            ("offset", self.offset.as_ref().map(|o| o.1.clone())),
            ("distinct", self.distinct.clone()),
            ("first", self.first.clone()),
        ])
    }

    /// Renames the SQL alias of one of the query's tables, everywhere it is referred to.
    pub(super) fn rename_alias(&mut self, from: &str, to: &str) {
        for s in &mut self.sources {
            if s.alias == from {
                s.alias = to.to_string();
            }
        }
        let mut exprs: Vec<&mut TExpr> = Vec::new();
        exprs.extend(self.joins.iter_mut().filter_map(|j| j.1.as_mut()));
        exprs.extend(self.wheres.iter_mut());
        if let Some((keys, _)) = &mut self.group {
            exprs.extend(keys.iter_mut());
        }
        exprs.extend(self.having.iter_mut().map(|h| &mut h.0));
        if let Some((cols, _)) = &mut self.select {
            exprs.extend(cols.iter_mut().map(|c| &mut c.expr));
        }
        if let Some((keys, _)) = &mut self.order {
            exprs.extend(keys.iter_mut().map(|k| &mut k.expr));
        }
        exprs.extend(self.limit.iter_mut().map(|l| &mut l.0));
        exprs.extend(self.offset.iter_mut().map(|o| &mut o.0));
        if let Some((cols, _)) = &mut self.returning {
            exprs.extend(cols.iter_mut().map(|c| &mut c.expr));
        }
        if let Some((Dml::Update(sets), _)) = &mut self.dml {
            exprs.extend(sets.iter_mut().map(|(_, e)| e));
        }
        for e in exprs {
            e.rename_alias(from, to);
        }
        if let Some((sel, _)) = &mut self.compound {
            sel.rename_alias(from, to);
        }
    }

    pub(super) fn table_name(&self) -> &str {
        &self.sources[0].table.name
    }

    pub(super) fn has_any_method(&self) -> bool {
        !self.joins.is_empty()
            || self.first_where.is_some()
            || self.group.is_some()
            || self.select.is_some()
            || self.all_cols.is_some()
            || self.order.is_some()
            || self.limit.is_some()
            || self.offset.is_some()
            || self.distinct.is_some()
            || self.first.is_some()
    }

    pub(super) fn earliest(cands: Vec<(&'static str, Option<Span>)>) -> Option<(&'static str, Span)> {
        cands.into_iter().filter_map(|(n, s)| s.map(|s| (n, s))).min_by_key(|(_, s)| s.start)
    }

    /// The first already-applied clause that must come after a row filter, if any.
    pub(super) fn after_filter_clause(&self) -> Option<(&'static str, Span)> {
        Self::earliest(vec![
            ("group_by", self.group.as_ref().map(|g| g.1.clone())),
            ("select", self.select.as_ref().map(|s| s.1.clone())),
            ("all_cols", self.all_cols.clone()),
            ("order_by", self.order.as_ref().map(|o| o.1.clone())),
            ("limit", self.limit.as_ref().map(|l| l.1.clone())),
            ("offset", self.offset.as_ref().map(|o| o.1.clone())),
            ("distinct", self.distinct.clone()),
            ("first", self.first.clone()),
        ])
    }

    /// Clauses that must come after a group filter (HAVING).
    pub(super) fn after_having_clause(&self) -> Option<(&'static str, Span)> {
        Self::earliest(vec![
            ("order_by", self.order.as_ref().map(|o| o.1.clone())),
            ("limit", self.limit.as_ref().map(|l| l.1.clone())),
            ("offset", self.offset.as_ref().map(|o| o.1.clone())),
            ("distinct", self.distinct.clone()),
            ("first", self.first.clone()),
        ])
    }

    pub(super) fn row_limiting_clause(&self) -> Option<(&'static str, Span)> {
        Self::earliest(vec![("limit", self.limit.as_ref().map(|l| l.1.clone())), ("offset", self.offset.as_ref().map(|o| o.1.clone())), ("first", self.first.clone())])
    }

    /// The output columns, when they are known before the query is finished: its `.select(...)`,
    /// or every column of its single, ungrouped source.
    pub(super) fn output_columns(&self) -> Option<Vec<(String, Ty)>> {
        if let Some((cols, _)) = &self.select {
            return Some(cols.iter().map(|c| (c.name.clone(), c.expr.ty.clone())).collect());
        }
        if self.compound.is_some() || self.group.is_some() || self.sources.len() != 1 {
            return None;
        }
        Some(self.sources[0].table.columns.iter().map(|c| (c.name.clone(), c.ty.clone())).collect())
    }

    pub(super) fn select_has_agg(&self) -> bool {
        self.select.as_ref().is_some_and(|(cols, _)| cols.iter().any(|c| c.expr.has_agg()))
    }
}

/// The name a selected expression gets without `as`: `.Name`, `.Track.Name` and `t.Name` are
/// all called `Name`.
fn natural_name(e: &Expr) -> Option<(String, Span)> {
    match &e.kind {
        ExprKind::Paren(inner) => natural_name(inner),
        ExprKind::Column(c) => Some((c.name.clone(), e.span.clone())),
        ExprKind::Member { recv, name } if matches!(recv.kind, ExprKind::Column(_) | ExprKind::Name(_)) => Some((name.name.clone(), e.span.clone())),
        _ => None,
    }
}

/// The first column reference in `e` that is neither a grouping key nor inside an aggregate.
fn ungrouped(e: &TExpr, keys: &[TExpr], covered: &[String]) -> Option<Span> {
    // a guard checks the value, it does not change which value it is
    if keys.iter().any(|k| k.unguarded().same(e.unguarded())) || matches!(e.kind, TKind::Agg { .. }) {
        return None;
    }
    if let TKind::Column { table, .. } = &e.kind {
        return (!covered.contains(table)).then(|| e.span.clone());
    }
    // a correlated subquery sees the grouped row too: its references to the outer tables must be
    // grouping keys (inner tables have their own aliases, so they never match the outer ones)
    e.children().into_iter().chain(subquery_outer_refs(e)).find_map(|c| ungrouped(c, keys, covered))
}

/// Sources whose whole row is fixed by the grouping keys: every column of a unique key without
/// NULLs (such as the primary key) is a key, so each group holds one row of that source. On the
/// optional side of an outer join the row may also be all NULL, which is fixed as well.
fn group_cover(q: &QState, keys: &[TExpr]) -> Vec<String> {
    let is_key = |alias: &str, col: &str| keys.iter().any(|k| matches!(&k.unguarded().kind, TKind::Column { table, name } if table == alias && name == col));
    q.sources
        .iter()
        .filter(|s| {
            s.table.unique_keys.iter().any(|u| {
                // GROUP BY compares under the column's collation: a unique index under another
                // one does not make the groups single rows
                !u.is_empty() && u.iter().all(|c| s.table.column(c).is_some_and(|c| !c.ty.nullable && c.collation.eq_ignore_ascii_case("BINARY")) && is_key(&s.alias, c))
            })
        })
        .map(|s| s.alias.clone())
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueRows {
    /// An aggregate without grouping: always one row.
    One,
    AtMostOne,
    Many,
}

/// How many rows a query used as a value can return.
pub(super) fn value_rows(sel: &Select) -> ValueRows {
    let limit = sel.limit.as_ref().map(|l| match l.kind {
        TKind::Int(n) => Some(n),
        _ => None,
    });
    if sel.compound.is_empty() && sel.group_by.is_empty() && sel.cols.iter().any(|c| c.expr.has_agg()) {
        return if sel.offset.is_none() && matches!(limit, None | Some(Some(1..))) { ValueRows::One } else { ValueRows::AtMostOne };
    }
    if sel.one || matches!(limit, Some(Some(..=1))) {
        return ValueRows::AtMostOne;
    }
    if sel.compound.is_empty() && sel.joins.is_empty() {
        let pinned = pinned_by_wheres(sel);
        if sel.from.keys.iter().any(|(cols, _)| cols.iter().all(|c| pinned.contains(&c.as_str()))) {
            return ValueRows::AtMostOne;
        }
    }
    ValueRows::Many
}

/// Columns of the FROM table that the filters fix to one value each (`c == x`, `x` not reading
/// the table). Unique keys are BINARY; a text column compared with another column on the left
/// would use that column's collation, so that form does not count.
fn pinned_by_wheres(sel: &Select) -> Vec<&str> {
    use crate::optimizer::{carries_collation, conjuncts, mentions, stored_as_text};
    let alias = sel.from.alias.as_str();
    fn col<'a>(e: &'a TExpr, alias: &str) -> Option<&'a str> {
        match &e.unguarded().kind {
            TKind::Column { table, name } if table == alias => Some(name.as_str()),
            _ => None,
        }
    }
    let mut out = Vec::new();
    for c in sel.wheres.iter().flat_map(conjuncts) {
        let TKind::Binary { op: BinOp::Eq, lhs, rhs } = &c.kind else { continue };
        // raw SQL may read the table by name
        let opaque = |e: &TExpr| mentions(e, alias) || has_raw(e);
        match (col(lhs, alias), col(rhs, alias)) {
            (Some(n), None) if !opaque(rhs) => out.push(n),
            (None, Some(n)) if !opaque(lhs) && (!stored_as_text(&lhs.ty.base) || !carries_collation(lhs)) => out.push(n),
            _ => {}
        }
    }
    out
}

/// Column references inside the subqueries of `e` that point at tables outside those subqueries.
pub(super) fn subquery_outer_refs(e: &TExpr) -> Vec<&TExpr> {
    let Some(select) = e.subquery() else { return Vec::new() };
    let mut out = Vec::new();
    // each expression with the aliases declared by the selects around it (inside `e`)
    let mut stack: Vec<(&TExpr, std::rc::Rc<Vec<String>>)> = Vec::new();
    let inner = std::rc::Rc::new(select_aliases(select));
    stack.extend(select.exprs().into_iter().map(|x| (x, inner.clone())));
    while let Some((x, scope)) = stack.pop() {
        if let TKind::Column { table, .. } = &x.kind
            && !scope.iter().any(|a| a == table)
        {
            out.push(x);
        }
        stack.extend(x.children().into_iter().map(|c| (c, scope.clone())));
        if let Some(select) = x.subquery() {
            let mut nested = (*scope).clone();
            nested.extend(select_aliases(select));
            let nested = std::rc::Rc::new(nested);
            stack.extend(select.exprs().into_iter().map(|c| (c, nested.clone())));
        }
    }
    out
}

fn has_raw(e: &TExpr) -> bool {
    matches!(e.kind, TKind::Raw { .. }) || e.children().iter().any(|c| has_raw(c)) || e.subquery_exprs().iter().any(|c| has_raw(c))
}

fn select_aliases(s: &Select) -> Vec<String> {
    let mut v: Vec<String> = std::iter::once(s.from.alias.clone()).chain(s.joins.iter().map(|j| j.source.alias.clone())).collect();
    for (_, part) in &s.compound {
        v.extend(select_aliases(part));
    }
    v
}

impl<'p> Checker<'p, '_> {
    pub(super) fn row_of(&self, q: &QState, agg: AggCtx) -> Row {
        // the rows a `.where` keeps satisfy its condition
        let mut nonnull = Vec::new();
        for w in &q.wheres {
            nonnull_facts(w, true, &mut nonnull);
        }
        Row { sources: q.sources.clone(), dialect: self.dialect(&q.db).unwrap_or(Dialect::Sqlite), lambda: Vec::new(), on_cond: false, agg, no_window: Some("window functions are only allowed in `.select(...)` and `.order_by(...)`"), outputs: Vec::new(), selected: Vec::new(), selected_only: Vec::new(), db: q.db.clone(), where_facts: nonnull.len(), nonnull }
    }

    /// Unwraps a lambda argument, binding its parameters to the query's tables in order.
    pub(super) fn lambda_body(&mut self, e: &'p Expr, row: &Row) -> Option<(&'p Expr, Row)> {
        let ExprKind::Lambda { params, body } = &e.kind else { return Some((e, row.clone())) };
        if params.len() != row.sources.len() {
            let names = row.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ");
            self.emit(
                Diagnostic::error("E0329", format!("this lambda takes {} parameter{} but the query has {} table{}", params.len(), if params.len() == 1 { "" } else { "s" }, row.sources.len(), if row.sources.len() == 1 { "" } else { "s" }))
                    .primary(e.span.clone(), format!("expected one parameter per table: {names}")),
            );
            return None;
        }
        let mut seen: Vec<&str> = Vec::new();
        for p in params {
            if seen.contains(&p.name.as_str()) {
                self.emit(Diagnostic::error("E0205", format!("lambda parameter `{}` is declared twice", p.name)).primary(p.span.clone(), "duplicate"));
                return None;
            }
            seen.push(&p.name);
            self.check_shadow(p);
        }
        let mut r = row.clone();
        r.lambda = params.iter().enumerate().map(|(i, p)| (p.name.clone(), i)).collect();
        Some((body, r))
    }

    /// The elements of a method argument: a tuple body yields several.
    pub(super) fn elements(&mut self, args: &'p [Arg], row: &Row, tuples: bool) -> Option<Vec<(&'p Expr, Option<&'p Ident>, Row)>> {
        let mut out = Vec::new();
        for a in args {
            let (body, r) = self.lambda_body(&a.expr, row)?;
            match &body.kind {
                ExprKind::Tuple(items) if tuples => {
                    if a.alias.is_some() {
                        self.emit(Diagnostic::error("E0106", "`as` belongs inside the tuple").primary(a.expr.span.clone(), "name each element instead"));
                        return None;
                    }
                    for it in items {
                        out.push((&it.expr, it.alias.as_ref(), r.clone()));
                    }
                }
                _ => out.push((body, a.alias.as_ref(), r)),
            }
        }
        Some(out)
    }

    pub(super) fn clause_order(&mut self, name: &Ident, call: &Span, earlier: (&'static str, Span), why: &str) {
        self.emit(
            Diagnostic::error("E0310", format!("`.{}()` must come before `.{}()`", name.name, earlier.0))
                .primary(call.clone(), format!("`.{}()` here", name.name))
                .secondary(earlier.1, format!("`.{}()` was applied first", earlier.0))
                .note(why.to_string())
                .help(format!("move `.{}(...)` before `.{}(...)`", name.name, earlier.0)),
        );
    }

    pub(super) fn duplicate_clause(&mut self, name: &Ident, call: &Span, prev: Span, help: &str) {
        self.emit(
            Diagnostic::error("E0311", format!("`.{}()` is applied twice", name.name))
                .primary(call.clone(), "second call")
                .secondary(prev, "first call")
                .help(help.to_string()),
        );
    }

    pub(super) fn redundant(&mut self, marker: &str, marker_span: Span, because: Span, because_msg: &str) {
        self.emit(
            Diagnostic::error("E0306", format!("redundant `.{marker}()`"))
                .primary(marker_span.clone(), format!("`.{marker}()` is not needed"))
                .secondary(because, because_msg.to_string())
                .note("safety markers are only allowed where they acknowledge something; a redundant one is an error")
                .suggest(format!("remove `.{marker}()`"), marker_span, "", Applicability::MachineApplicable),
        );
    }

    pub(super) fn query_method(&mut self, mut q: QState, name: &Ident, args: &'p [Arg], call: &Span) -> Val {
        let m = name.name.as_str();
        if !QUERY_METHODS.contains(&m) {
            let mut d = Diagnostic::error("E0206", format!("queries have no method `{m}`")).primary(name.span.clone(), "unknown method");
            if let Some(s) = did_you_mean(m, QUERY_METHODS.iter().copied()) {
                d = d.suggest(format!("did you mean `.{s}()`?"), name.span.clone(), s, Applicability::MaybeIncorrect);
            }
            else if SCALAR_METHODS.contains(&m) {
                d = d.help(format!("`.{m}()` works on values; use it on a column, e.g. `.where(.Name.{m}(...))`"));
            }
            self.emit(d);
            return Val::Error;
        }
        if !matches!(m, "select" | "returning") && !self.no_as(name, args) {
            return Val::Error;
        }
        if q.compound.is_some() && !matches!(m, "union" | "union_all" | "intersect" | "except" | "order_by" | "limit" | "offset" | "first" | "exists") {
            self.emit(
                Diagnostic::error("E0332", format!("`.{m}()` cannot follow a set operation"))
                    .primary(call.clone(), "not allowed here")
                    .note("after `.union(...)` & co. only ordering, limits and further set operations may follow")
                    .help("to filter or reshape the combined rows, name them with `let` and query that"),
            );
            return Val::Error;
        }
        if let Some((dml, dspan)) = &q.dml {
            let allowed = match m {
                "returning" => true,
                "on_conflict" => matches!(dml, Dml::Insert { .. }),
                "update" | "ignore" => q.conflict.is_some() && q.conflict_action.is_none(),
                _ => false,
            };
            let allowed = allowed && !matches!(dml, Dml::Ddl(_));
            if !allowed {
                let verb = dml.verb();
                let note = match dml {
                    Dml::Insert { .. } => "after `.insert(...)` only `.on_conflict(...)`, `.update(...)` / `.ignore()` and `.returning(...)` may follow",
                    Dml::Ddl(_) => "nothing may follow a schema change",
                    _ => "after an update or delete only `.returning(...)` may follow",
                };
                self.emit(
                    Diagnostic::error("E0332", format!("`.{m}()` cannot follow `.{verb}()`"))
                        .primary(call.clone(), "not allowed here")
                        .secondary(dspan.clone(), format!("the `.{verb}()`"))
                        .note(note),
                );
                return Val::Error;
            }
        }
        if let Some(first) = q.first.clone()
            && !matches!(m, "select" | "all_cols")
        {
            self.emit(
                Diagnostic::error("E0310", format!("`.{m}()` cannot follow `.first()`"))
                    .primary(call.clone(), "applied after `.first()`")
                    .secondary(first, "`.first()` must be the last row operation")
                    .help("only `.select(...)` / `.all_cols()` may come after `.first()`"),
            );
            return Val::Error;
        }
        if m == "exists" {
            return self.m_exists(q, name, args, call);
        }
        let hits = self.outer_hits;
        let ok = match m {
            "union" | "union_all" | "intersect" | "except" => self.m_set_op(&mut q, name, args, call),
            "all_rows" => self.m_all_rows(&mut q, name, args, call),
            "where" if q.group.is_some() => self.m_having(&mut q, name, args, call),
            "where" => self.m_where(&mut q, name, args, call),
            "select" => self.m_select(&mut q, name, args, call),
            "all_cols" => self.m_all_cols(&mut q, name, args, call),
            "order_by" => self.m_order_by(&mut q, name, args, call),
            "limit" | "offset" => self.m_limit(&mut q, name, args, call),
            "distinct" => self.m_distinct(&mut q, name, args, call),
            "first" => self.m_first(&mut q, name, args, call),
            "group_by" => self.m_group_by(&mut q, name, args, call),
            "join" | "left_join" | "right_join" | "full_join" | "cross_join" => self.m_join(&mut q, name, args, call),
            "insert" => self.m_insert(&mut q, name, args, call),
            "update" if q.conflict.is_some() => self.m_conflict_update(&mut q, name, args, call),
            "update" => self.m_update(&mut q, name, args, call),
            "delete" => self.m_delete(&mut q, name, args, call),
            "returning" => self.m_returning(&mut q, name, args, call),
            "on_conflict" => self.m_on_conflict(&mut q, name, args, call),
            "ignore" => self.m_ignore(&mut q, name, args, call),
            "drop" | "truncate" => self.m_drop_or_truncate(&mut q, name, args, call),
            "rename_column" => self.m_rename_column(&mut q, name, args, call),
            "rename" => self.m_rename_table(&mut q, name, args, call),
            "drop_column" => self.m_drop_column(&mut q, name, args, call),
            "add_index" => self.m_add_index(&mut q, name, args, call),
            "add_column" => {
                self.emit(Diagnostic::error("E0347", "expected a column definition").primary(call.clone(), "write `.add_column(name: T = default)`"));
                false
            }
            _ => unreachable!("checked against QUERY_METHODS"),
        };
        q.correlated |= self.outer_hits > hits;
        if ok { Val::Query(Box::new(q)) } else { Val::Error }
    }

    /// `q.exists()`: whether the query has at least one row. Columns do not matter.
    fn m_exists(&mut self, q: QState, name: &Ident, args: &'p [Arg], call: &Span) -> Val {
        if !self.arg_count(name, args, 0, call) {
            return Val::Error;
        }
        if q.dml.is_some() {
            self.emit(Diagnostic::error("E0332", "`.exists()` cannot follow a write").primary(call.clone(), "not allowed here"));
            return Val::Error;
        }
        let mut q = q;
        if let Some(db) = self.outer.last().map(|o| o.db.clone()).or_else(|| self.value_db.clone())
            && db != q.db
        {
            self.emit(Diagnostic::error("E0204", format!("a subquery on `{}` cannot be used in a query on `{db}`", q.db)).primary(q.source_span.clone(), format!("this runs on `{}`", q.db)).note("a query runs on one database"));
            return Val::Error;
        }
        // `.exists()` reads no column: a projection before it is work for nothing. (Not with
        // grouping, set operations, aggregates or `.distinct()`, where it decides which rows
        // there are: `.select(.x).distinct().offset(1).exists()` asks for two different x.)
        let plain = q.group.is_none() && q.compound.is_none() && q.distinct.is_none() && !q.select_has_agg();
        if let Some(sp) = q.select.as_ref().map(|s| s.1.clone()).or_else(|| q.all_cols.clone()).filter(|_| plain) {
            let what = if q.select.is_some() { "`.select(...)`" } else { "`.all_cols()`" };
            self.emit(
                Diagnostic::lint(Lint::RedundantQuery, format!("{what} before `.exists()` chooses columns nothing reads"))
                    .primary(sp.clone(), "`.exists()` only asks whether there is a row")
                    .suggest("remove it", sp, "", Applicability::MachineApplicable),
            );
        }
        if q.select.is_none() && q.all_cols.is_none() && q.compound.is_none() {
            q.select = Some((vec![OutCol { expr: texpr(TKind::Int(1), Ty::new(Base::I64), call.clone()), name: "one".to_string() }], call.clone()));
        }
        let correlated = q.correlated;
        let span = q.source_span.start..call.end;
        self.lint_ignored_order(&q, "an `.exists()` query");
        let Some(sel) = self.finish_select(q, &span, call.start, true) else { return Val::Error };
        Val::Scalar(texpr(TKind::Exists { select: Box::new(sel), correlated }, Ty::bool(), span))
    }

    /// `.union(q)`, `.union_all(q)`, `.intersect(q)`, `.except(q)`: both sides must return the same
    /// number of columns with the same types (by position); names come from the left side.
    fn m_set_op(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        let op = match name.name.as_str() {
            "union" => SetOp::Union,
            "union_all" => SetOp::UnionAll,
            "intersect" => SetOp::Intersect,
            _ => SetOp::Except,
        };
        if !self.arg_count(name, args, 1, call) {
            return false;
        }
        if q.dml.is_some() {
            self.emit(Diagnostic::error("E0332", format!("`.{}()` cannot follow a write", name.name)).primary(call.clone(), "not allowed here"));
            return false;
        }
        if let Some(c) = q.row_limiting_clause().or_else(|| q.order.as_ref().map(|o| ("order_by", o.1.clone()))) {
            self.clause_order(name, call, c, "ordering and limits apply to the combined rows, so they come after the set operation");
            return false;
        }
        let arg = &args[0].expr;
        let right = match self.expr(arg, None) {
            Val::Query(r) => *r,
            Val::Table { db, table, span } => self.new_query(db, table, span),
            Val::Error => return false,
            _ => {
                self.emit(Diagnostic::error("E0312", format!("`.{}()` takes a query", name.name)).primary(arg.span.clone(), "not a query"));
                return false;
            }
        };
        if right.db != q.db {
            self.emit(Diagnostic::error("E0204", format!("cannot combine a query on `{}` with one on `{}`", q.db, right.db)).primary(arg.span.clone(), format!("this runs on `{}`", right.db)));
            return false;
        }
        if right.compound.is_some() {
            self.emit(
                Diagnostic::error("E0343", "the right side of a set operation cannot itself be combined")
                    .primary(arg.span.clone(), "a combined query")
                    .help("combine left to right: `a.union(b).union(c)`, or name the inner combination with `let`"),
            );
            return false;
        }
        if let Some(c) = right.row_limiting_clause().or_else(|| right.order.as_ref().map(|o| ("order_by", o.1.clone()))) {
            self.emit(
                Diagnostic::error("E0310", format!("the right side of `.{}()` cannot use `.{}()`", name.name, c.0))
                    .primary(c.1, "applied inside the set operation")
                    .note("ordering and limits apply to the combined rows; put them after the set operation"),
            );
            return false;
        }
        q.correlated |= right.correlated;
        let left_sel = match q.compound.take() {
            Some((sel, _)) => Some(sel),
            None => {
                let span = q.source_span.start..call.start;
                self.finish_select(q.clone(), &span, call.start, false)
            }
        };
        let right_sel = self.finish_select(right, &arg.span, arg.span.end, false);
        let (Some(mut left), Some(right)) = (left_sel, right_sel) else { return false };
        if left.cols.len() != right.cols.len() {
            self.emit(
                Diagnostic::error("E0301", format!("both sides of `.{}()` must return the same number of columns ({} and {})", name.name, left.cols.len(), right.cols.len()))
                    .primary(arg.span.clone(), format!("{} columns", right.cols.len())),
            );
            return false;
        }
        let mut cols = Vec::new();
        for (l, r) in left.cols.iter().zip(&right.cols) {
            if !l.expr.ty.base.same_kind(&r.expr.ty.base) {
                self.emit(
                    Diagnostic::error("E0301", format!("column `{}` is `{}` on the left but `{}` on the right", l.name, l.expr.ty, r.expr.ty))
                        .primary(r.expr.span.clone(), format!("this is `{}`", r.expr.ty))
                        .note("columns are matched by position"),
                );
                return false;
            }
            let base = super::scalar::text_union(&[&l.expr, &r.expr]).unwrap_or_else(|| l.expr.ty.base.clone());
            cols.push((l.name.clone(), Ty { base, nullable: l.expr.ty.nullable || r.expr.ty.nullable }, true));
        }
        // types of the combined output: widen the first part's columns
        for (c, (_, ty, _)) in left.cols.iter_mut().zip(&cols) {
            c.expr.ty = ty.clone();
        }
        left.compound.push((op, right));
        // the combined rows become the new source: a table made of the output columns, referred to
        // without a table name (ORDER BY "col")
        let table = Rc::new(Table {
            name: String::new(),
            columns: cols
                .into_iter()
                .map(|(n, ty, format_checked)| crate::schema::Column { name: n, ty, decl: String::new(), pk: false, has_default: false, generated: false, rowid_alias: false, format_checked, length_checked: format_checked, type_checked: true, collation: "BINARY".into(), range: None })
                .collect(),
            fks: Vec::new(),
            indexes: Vec::new(),
            unique_keys: Vec::new(),
            is_view: true,
            is_cte: false,
            ..Default::default()
        });
        q.sources = vec![Source { name: String::new(), alias: String::new(), table, nullable: false }];
        q.joins.clear();
        q.compound = Some((left, call.clone()));
        true
    }

    pub(super) fn m_all_rows(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.arg_count(name, args, 0, call) {
            return false;
        }
        if let Some(prev) = q.all_rows.clone() {
            self.duplicate_clause(name, call, prev, "remove the second `.all_rows()`");
            return false;
        }
        if let Some(w) = q.first_where.clone() {
            self.redundant("all_rows", call.clone(), w, "the query is filtered here");
            return false;
        }
        if q.sources[0].table.constant && !q.has_any_method() {
            self.redundant("all_rows", call.clone(), q.source_span.clone(), "a table of constants is read whole by design");
            return false;
        }
        if q.has_any_method() {
            self.emit(
                Diagnostic::error("E0309", "`.all_rows()` must be called directly on the table")
                    .primary(call.clone(), "called after other methods")
                    .secondary(q.source_span.clone(), "the table")
                    .help(format!("write `{}.all_rows()` and chain the other methods after it", self.text(&q.source_span))),
            );
            return false;
        }
        q.all_rows = Some(call.clone());
        true
    }

    pub(super) fn m_where(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.arg_count(name, args, 1, call) {
            return false;
        }
        if let Some(c) = q.after_filter_clause() {
            let windowed = q.select.as_ref().is_some_and(|(cols, _)| cols.iter().any(|c| c.expr.has_window()));
            if windowed && c.0 == "select" && q.group.is_none() {
                // moving the filter first would not help: the window's column only exists after `.select`
                self.emit(
                    Diagnostic::error("E0310", "a query cannot be filtered after its `.select(...)`")
                        .primary(call.clone(), "`.where()` here")
                        .secondary(c.1, "selected here, with a window function")
                        .help("to filter on a window function, name the query with `let` and filter that: `let ranked = …select(…, row_number().over(…) as rn); ranked.where(.rn <= 3)`"),
                );
                return false;
            }
            self.clause_order(name, call, c, "filters run before grouping, projection, ordering and limits; YQL requires them first so the code reads in execution order");
            return false;
        }
        if let Some(ar) = q.all_rows.clone() {
            self.redundant("all_rows", ar, call.clone(), "the query is filtered here");
            return false;
        }
        let row = self.row_of(q, AggCtx::Forbidden("in a `.where(...)` before `.group_by(...)`"));
        let Some((body, row)) = self.lambda_body(&args[0].expr, &row) else { return false };
        let Some(p) = self.scalar(body, Some(&row)) else { return false };
        if !self.expect_bool(&p, "a `.where(...)` condition") || !self.row_dependent(&p, "a `.where(...)` condition") {
            return false;
        }
        let mut folded = p.clone();
        crate::optimizer::expr(&mut folded);
        let never = folded.never_by_range();
        let always = self.always_by_range(&folded, Some(&row));
        match folded.always().or(always.then_some(true)).or(never.then_some(false)) {
            Some(true) => {
                self.emit(
                    Diagnostic::error("E0321", "this condition is always true, so the query reads every row")
                        .primary(p.span.clone(), "true for every row")
                        .note("a filter that filters nothing would bypass the `.all_rows()` safety rule")
                        .help("if you mean every row, remove the `.where(...)` and call `.all_rows()` on the table"),
                );
                return false;
            }
            Some(false) => self.emit(Diagnostic::lint(Lint::Contradiction, "this condition is never true").primary(p.span.clone(), "false for every row").note("the query always returns no rows")),
            None => self.lint_where(q, &p),
        }
        q.first_where.get_or_insert(call.clone());
        q.wheres.push(p);
        true
    }

    /// `.where` after `.group_by`: filters groups (HAVING).
    pub(super) fn m_having(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.arg_count(name, args, 1, call) {
            return false;
        }
        if let Some(c) = q.after_having_clause() {
            self.clause_order(name, call, c, "group filters run before ordering, de-duplication and limits");
            return false;
        }
        let mut row = self.row_of(q, AggCtx::Grouped);
        row.outputs = q.select.as_ref().map(|s| s.0.clone()).unwrap_or_default();
        let Some((body, row)) = self.lambda_body(&args[0].expr, &row) else { return false };
        let Some(p) = self.scalar(body, Some(&row)) else { return false };
        if !self.expect_bool(&p, "a `.where(...)` condition") || !self.row_dependent(&p, "a `.where(...)` condition") {
            return false;
        }
        let keys = q.group.as_ref().map(|g| g.0.clone()).unwrap_or_default();
        if let Some(s) = ungrouped(&p, &keys, &group_cover(q, &keys)) {
            self.not_grouped(s, "after `.group_by(...)`, a `.where(...)` filters groups");
            return false;
        }
        self.lint_condition(&p);
        let earlier: Vec<&TExpr> = q.having.iter().map(|(h, _)| h).collect();
        self.repeated_conditions(&earlier, &p);
        q.having.push((p, call.clone()));
        true
    }

    pub(super) fn not_grouped(&mut self, span: Span, why: &str) {
        self.emit(
            Diagnostic::error("E0307", format!("`{}` is not grouped", self.text(&span)))
                .primary(span, "neither a `.group_by(...)` key nor inside an aggregate")
                .note(why.to_string())
                .help("add it to `.group_by(...)`, or aggregate it, e.g. `max(...)`"),
        );
    }

    pub(super) fn m_group_by(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if args.is_empty() {
            self.emit(Diagnostic::error("E0308", "`.group_by()` needs at least one key").primary(call.clone(), "nothing to group by"));
            return false;
        }
        if let Some((_, prev)) = q.group.clone() {
            self.duplicate_clause(name, call, prev, "pass every key to one call: `.group_by(.A, .B)`");
            return false;
        }
        if let Some(c) = q.after_filter_clause() {
            self.clause_order(name, call, c, "grouping runs before projection, ordering and limits");
            return false;
        }
        let row = self.row_of(q, AggCtx::Forbidden("in `.group_by(...)`"));
        let Some(elems) = self.elements(args, &row, true) else { return false };
        let mut keys = Vec::new();
        let mut ok = true;
        for (e, _, r) in elems {
            match self.scalar(e, Some(&r)) {
                Some(k) if !k.ty.is_error() && self.row_dependent(&k, "a grouping key") => {
                    if k.ty.base == Base::Json {
                        self.emit(Diagnostic::error("E0316", "`Json` values cannot be grouped").primary(k.span.clone(), "Json"));
                        ok = false;
                    }
                    keys.push(k);
                }
                _ => ok = false,
            }
        }
        if !ok {
            return false;
        }
        q.group = Some((keys, call.clone()));
        true
    }

    pub(super) fn m_select(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if args.is_empty() {
            self.emit(Diagnostic::error("E0308", "`.select()` needs at least one column").primary(call.clone(), "nothing selected"));
            return false;
        }
        if let Some(ac) = q.all_cols.clone() {
            self.redundant("all_cols", ac, call.clone(), "columns are selected here");
            return false;
        }
        if let Some((_, prev)) = q.select.clone() {
            self.duplicate_clause(name, call, prev, "list all columns in a single `.select(...)`");
            return false;
        }
        let agg = if q.group.is_some() { AggCtx::Grouped } else { AggCtx::Whole };
        let mut row = self.row_of(q, agg);
        row.no_window = None;
        let Some(elems) = self.elements(args, &row, true) else { return false };
        let mut cols: Vec<OutCol> = Vec::new();
        let mut ok = true;
        for (e, alias, r) in elems {
            if matches!(e.kind, ExprKind::Null) {
                self.emit(
                    Diagnostic::error("E0302", "`null` has no type as an output column")
                        .primary(e.span.clone(), "the type of this column is unknown")
                        .help("to insert NULL into a nullable column, leave the column out: `.insert(...)` gives every column it does not name its default (NULL when there is none)"),
                );
                ok = false;
                continue;
            }
            let Some(t) = self.scalar(e, Some(&r)) else {
                ok = false;
                continue;
            };
            let out_name = match alias {
                Some(al) => Some((al.name.clone(), al.span.clone())),
                None => natural_name(e),
            };
            let Some((n, nspan)) = out_name else {
                let at = e.span.end;
                self.emit(
                    Diagnostic::error("E0315", "computed columns need a name")
                        .primary(e.span.clone(), "this column has no name")
                        .suggest("name it with `as`", at..at, " as <name>", Applicability::HasPlaceholders),
                );
                ok = false;
                continue;
            };
            if let Some(prev) = cols.iter().find(|c| c.name.eq_ignore_ascii_case(&n)) {
                let prev_span = prev.expr.span.clone();
                self.emit(
                    Diagnostic::error("E0315", format!("the column name `{n}` is used twice"))
                        .primary(nspan, "second column with this name")
                        .secondary(prev_span, "first one")
                        .help("rename one of them with `as`"),
                );
                ok = false;
                continue;
            }
            // `f64(x) as price` (a cast of a column named like money is also reported at the cast)
            if matches!(&t.kind, TKind::Cast { to: Base::F64, expr } if !matches!(&expr.unguarded().kind, TKind::Column { name, .. } if super::lints::money_name(name))) {
                self.lint_float_money(&n, nspan.clone(), "it is computed as", None);
            }
            cols.push(OutCol { expr: t, name: n });
        }
        if !ok {
            return false;
        }
        if cols.iter().any(|c| c.expr.has_agg())
            && let Some(c) = QState::earliest(vec![
                ("limit", q.limit.as_ref().map(|l| l.1.clone())),
                ("offset", q.offset.as_ref().map(|o| o.1.clone())),
                ("first", q.first.clone()),
                ("distinct", q.distinct.clone()),
            ])
        {
            self.clause_order(name, call, c, "an aggregating `.select(...)` combines all rows; in SQL that happens before limits and de-duplication, so it must be written first");
            return false;
        }
        q.select = Some((cols, call.clone()));
        true
    }

    pub(super) fn m_all_cols(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.arg_count(name, args, 0, call) {
            return false;
        }
        if let Some(prev) = q.all_cols.clone() {
            self.duplicate_clause(name, call, prev, "remove the second `.all_cols()`");
            return false;
        }
        if let Some((_, s)) = q.select.clone() {
            self.redundant("all_cols", call.clone(), s, "columns are already selected here");
            return false;
        }
        if let Some((_, g)) = q.group.clone() {
            self.emit(
                Diagnostic::error("E0307", "`.all_cols()` cannot be used on a grouped query")
                    .primary(call.clone(), "not every column is grouped")
                    .secondary(g, "grouped here")
                    .help("select the grouping keys and aggregates with `.select(...)`"),
            );
            return false;
        }
        q.all_cols = Some(call.clone());
        true
    }

    pub(super) fn m_order_by(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if args.is_empty() {
            self.emit(Diagnostic::error("E0308", "`.order_by()` needs at least one key").primary(call.clone(), "nothing to order by"));
            return false;
        }
        if let Some((_, prev)) = q.order.clone() {
            self.duplicate_clause(name, call, prev, "pass every key to one call: `.order_by(.A, .B.desc())`");
            return false;
        }
        if let Some(c) = q.row_limiting_clause() {
            self.clause_order(name, call, c, "ordering after limiting would sort an arbitrary subset of rows");
            return false;
        }
        let agg = if q.group.is_some() { AggCtx::Grouped } else { AggCtx::Forbidden("in `.order_by(...)` without `.group_by(...)`") };
        let mut row = self.row_of(q, agg);
        row.no_window = None;
        // after `.select(...)`, a key may name an output column
        if q.compound.is_none() {
            row.selected = q.select.as_ref().map(|s| s.0.clone()).unwrap_or_default();
            // after `.group_by`, a table column that is not a key cannot be a sort key at all
            if let Some((keys, _)) = &q.group {
                let is_key = |n: &str| keys.iter().any(|k| matches!(&k.unguarded().kind, TKind::Column { name, .. } if name == n));
                row.selected_only = row.selected.iter().map(|o| o.name.clone()).filter(|n| !is_key(n)).collect();
            }
        }
        let Some(elems) = self.elements(args, &row, true) else { return false };
        let mut keys = Vec::new();
        let mut ok = true;
        let combined = q.compound.is_some();
        for (e, _, r) in elems {
            match self.order_key(e, &r) {
                Some(k) if combined && !matches!(k.expr.kind, TKind::Column { .. }) => {
                    self.emit(
                        Diagnostic::error("E0332", "after a set operation, order by output columns only")
                            .primary(k.expr.span.clone(), "an expression")
                            .note("SQL can only order combined rows by their output columns")
                            .help("compute the value as a column in each part, or name the combination with `let` and order that"),
                    );
                    ok = false;
                }
                Some(k) => keys.push(k),
                None => ok = false,
            }
        }
        if !ok {
            return false;
        }
        if let Some((gkeys, _)) = &q.group {
            let covered = group_cover(q, gkeys);
            for k in &keys {
                if let Some(s) = ungrouped(&k.expr, gkeys, &covered) {
                    self.not_grouped(s, "after `.group_by(...)`, ordering keys must be grouped or aggregated");
                    return false;
                }
            }
        }
        q.order = Some((keys, call.clone()));
        true
    }

    pub(super) fn order_key(&mut self, e: &'p Expr, row: &Row) -> Option<OrderKey> {
        let (inner, desc) = match &e.kind {
            ExprKind::Method { recv, name, args, .. } if (name.name == "desc" || name.name == "asc") && args.is_empty() => (&**recv, name.name == "desc"),
            _ => (e, false),
        };
        let t = self.scalar(inner, Some(row))?;
        if t.ty.is_error() || !self.row_dependent(&t, "an ordering key") {
            return None;
        }
        if !t.ty.base.is_orderable() {
            self.emit(
                Diagnostic::error("E0316", format!("cannot order by a value of type `{}`", t.ty))
                    .primary(t.span.clone(), "not orderable")
                    .note("orderable types are numbers, strings, dates and times"),
            );
            return None;
        }
        Some(OrderKey { expr: t, desc })
    }

    pub(super) fn m_limit(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        let m = name.name.as_str();
        if !self.arg_count(name, args, 1, call) {
            return false;
        }
        let prev = if m == "limit" { q.limit.as_ref().map(|l| l.1.clone()) } else { q.offset.as_ref().map(|o| o.1.clone()) };
        if let Some(prev) = prev {
            self.duplicate_clause(name, call, prev, &format!("keep a single `.{m}(...)`"));
            return false;
        }
        let row = self.row_of(q, AggCtx::Forbidden("in a row count"));
        let Some(n) = self.count_arg(&args[0].expr, Some(&row), "row count") else { return false };
        if m == "limit" {
            q.limit = Some((n, call.clone()));
        }
        else {
            self.lint_offset(&n, call);
            q.offset = Some((n, call.clone()));
        }
        true
    }

    /// A row count (or another count, named by `what`): a non-negative `i64` literal or an `i64`
    /// parameter.
    pub(super) fn count_arg(&mut self, e: &'p Expr, row: Option<&Row>, what: &str) -> Option<TExpr> {
        let t = self.scalar(e, row)?;
        if t.ty.is_error() {
            return None;
        }
        if t.ty.base != Base::I64 {
            self.emit(Diagnostic::error("E0301", format!("expected `i64`, found `{}`", t.ty)).primary(t.span, format!("{what}s are `i64`")));
            return None;
        }
        match t.unguarded().kind {
            TKind::Int(n) if n < 0 => {
                self.emit(Diagnostic::error("E0313", format!("{what}s cannot be negative")).primary(t.span, "negative"));
                None
            }
            TKind::Int(_) => Some(t),
            TKind::Param { .. } if !t.ty.nullable => Some(t),
            TKind::Param { .. } => {
                self.not_null(&t, &format!("as a {what}"));
                None
            }
            // computed once for the statement (SQLite evaluates it before reading rows)
            _ if t.has_column() || t.has_agg() || t.has_window() => {
                self.emit(Diagnostic::error("E0320", format!("a {what} cannot depend on the row")).primary(t.span, "reads the current row").help("use a literal, a parameter, or a value computed from them"));
                None
            }
            _ if t.ty.nullable => {
                self.not_null(&t, &format!("as a {what}"));
                None
            }
            _ => Some(t),
        }
    }

    /// A length: a non-negative `i64` literal.
    pub(super) fn count_lit(&mut self, e: &'p Expr, row: Option<&Row>) -> Option<i64> {
        let t = self.count_arg(e, row, "length")?;
        match t.kind {
            TKind::Int(n) => Some(n),
            _ => {
                self.emit(Diagnostic::error("E0313", "the length must be an integer literal").primary(t.span, "expected an integer literal").note("the result type `String<N>` needs N at compile time"));
                None
            }
        }
    }

    pub(super) fn m_distinct(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.arg_count(name, args, 0, call) {
            return false;
        }
        if let Some(prev) = q.distinct.clone() {
            self.duplicate_clause(name, call, prev, "remove the second `.distinct()`");
            return false;
        }
        if let Some(c) = q.row_limiting_clause() {
            self.clause_order(name, call, c, "removing duplicates after limiting would return fewer rows than the limit");
            return false;
        }
        self.lint_distinct(q, call);
        q.distinct = Some(call.clone());
        true
    }

    pub(super) fn m_first(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.arg_count(name, args, 0, call) {
            return false;
        }
        if let Some((_, l)) = q.limit.clone() {
            self.emit(
                Diagnostic::error("E0311", "`.first()` cannot be combined with `.limit(...)`")
                    .primary(call.clone(), "`.first()` already limits to one row")
                    .secondary(l.clone(), "limit set here")
                    .suggest("remove the `.limit(...)`", l, "", Applicability::MachineApplicable),
            );
            return false;
        }
        q.first = Some(call.clone());
        true
    }

    // ----- writes -----------------------------------------------------------------------------

    /// Views can be read but not written.
    /// Views can be read but not written, unless an `instead of` trigger says what the write does.
    pub(super) fn writable(&mut self, q: &QState, call: &Span, verb: &str) -> bool {
        let t = &q.sources[0].table;
        if t.is_view {
            let event = match verb {
                "update" => TriggerEvent::Update,
                "delete from" => TriggerEvent::Delete,
                _ => TriggerEvent::Insert,
            };
            if !t.is_cte && t.triggers.iter().any(|g| g.timing == TriggerTiming::InsteadOf && g.event == event) {
                return true;
            }
            let what = if t.is_cte { "a `let`" } else { "a view" };
            let d = Diagnostic::error("E0336", format!("cannot {verb} `{}`: it is {what}", q.table_name())).primary(call.clone(), format!("`{}` is {what}", q.table_name()));
            self.emit(if t.is_cte {
                d.help("write to the underlying table instead")
            }
            else {
                d.help(format!("write to the underlying table, or say what the write does with `let trigger name = {}.instead_of_{}().run(…)!;`", t.name, event.text()))
            });
            return false;
        }
        true
    }

    /// Updates and deletes work on rows of one table, chosen by `.where(...)` / `.all_rows()` only.
    fn write_shape(&mut self, q: &QState, name: &Ident, call: &Span) -> bool {
        if let Some((c, span)) = q.read_only_clause() {
            self.emit(
                Diagnostic::error("E0332", format!("cannot `.{}()` a query that uses `.{c}()`", name.name))
                    .primary(call.clone(), format!("`.{}()` here", name.name))
                    .secondary(span, format!("`.{c}()` applied here"))
                    .note("updates and deletes change rows of one table, chosen with `.where(...)` or `.all_rows()`"),
            );
            return false;
        }
        true
    }

    /// Checks one value written into a column.
    fn write_value(&mut self, table: &Table, col: &crate::schema::Column, value: &'p Expr, row: Option<&Row>) -> Option<TExpr> {
        if matches!(value.kind, ExprKind::Null) {
            if col.ty.nullable {
                return Some(texpr(TKind::Null, col.ty.clone(), value.span.clone()));
            }
            self.emit(
                Diagnostic::error("E0302", format!("`{}.{}` cannot be NULL", table.name, col.name))
                    .primary(value.span.clone(), format!("the column is `{}` (NOT NULL)", col.ty)),
            );
            return None;
        }
        let t = self.scalar(value, row)?;
        if t.ty.is_error() {
            return None;
        }
        if !t.ty.base.same_kind(&col.ty.base) {
            let mut d = Diagnostic::error("E0301", format!("`{}.{}` is `{}`, found `{}`", table.name, col.name, col.ty, t.ty))
                .primary(t.span.clone(), format!("this is `{}`", t.ty))
                .note("YQL never converts types implicitly");
            if is_lit(&t)
                && let Some(f) = self.literal_fix(&t, &col.ty.base)
            {
                d = d.suggest(format!("write the literal as `{f}`"), t.span.clone(), f, Applicability::MachineApplicable);
            }
            self.emit(d);
            return None;
        }
        if t.ty.nullable && !col.ty.nullable && !self.not_null(&t, &format!("for the NOT NULL column `{}`", col.name)) {
            return None;
        }
        if !self.enum_value(&t, &Ty { nullable: true, ..col.ty.clone() }, &format!("`{}.{}`", table.name, col.name)) {
            return None;
        }
        if let Base::Str(Some(max)) = col.ty.base {
            let (too_long, what) = match t.ty.base.as_str() {
                Base::Str(Some(n)) if n > max => (true, format!("this is up to {n} characters")),
                Base::Str(None) => (true, "this string has no length limit".to_string()),
                _ => (false, String::new()),
            };
            if too_long {
                let txt = self.text(&value.span).to_string();
                let txt = if is_atomic_syntax(value) { txt } else { format!("({txt})") };
                self.emit(
                    Diagnostic::error("E0303", format!("value may be too long for `{}.{}` (`{}`)", table.name, col.name, col.ty))
                        .primary(t.span.clone(), what)
                        .note("a database may silently store or reject a too-long value; YQL checks lengths at compile time")
                        .suggest(format!("cut it to {max} characters"), value.span.clone(), format!("{txt}.truncate({max})"), Applicability::MaybeIncorrect),
                );
                return None;
            }
        }
        self.check_secret(table, col, &t);
        Some(t)
    }

    /// `plaintext_secret`: a literal or parameter flowing (also through string operations such
    /// as `.truncate`, `++`, `??` or casts) into a column named like a credential.
    fn check_secret(&mut self, table: &Table, col: &crate::schema::Column, t: &TExpr) {
        fn plain(e: &TExpr) -> bool {
            match &e.kind {
                TKind::Str(_) | TKind::Param { .. } => true,
                TKind::Truncate { .. } | TKind::Func { .. } | TKind::Cast { .. } | TKind::Guard { .. } | TKind::Binary { op: BinOp::Concat | BinOp::Coalesce, .. } => e.children().into_iter().any(plain),
                _ => false,
            }
        }
        let lower = col.name.to_ascii_lowercase();
        if SECRET_WORDS.iter().any(|w| lower.contains(w)) && plain(t) {
            self.emit(
                Diagnostic::lint(Lint::PlaintextSecret, format!("`{}.{}` looks like a secret, but a plain value is written to it", table.name, col.name))
                    .primary(t.span.clone(), "stored as given")
                    .note("passwords and tokens should be hashed (or encrypted) by the application before they reach the database")
                    .help("if the value is already hashed, say so with `#allow(plaintext_secret, \"<why>\")`"),
            );
        }
    }

    /// `{ Col: value, … }` for an insert or update: known, writable, distinct columns with fitting values.
    fn record(&mut self, table: &Table, fields: &'p [(Ident, Expr)], row: Option<&Row>, is_update: bool) -> Option<Vec<(String, TExpr)>> {
        let mut out: Vec<(String, TExpr)> = Vec::new();
        let mut ok = true;
        for (i, (name, value)) in fields.iter().enumerate() {
            if let Some((prev, _)) = fields[..i].iter().find(|(p, _)| p.name == name.name) {
                self.emit(Diagnostic::error("E0205", format!("`{}` is set twice", name.name)).primary(name.span.clone(), "second value").secondary(prev.span.clone(), "first value"));
                ok = false;
                continue;
            }
            let Some(col) = table.column(&name.name) else {
                let mut d = Diagnostic::error("E0202", format!("unknown column `{}` on `{}`", name.name, table.name)).primary(name.span.clone(), "no such column");
                if let Some(s) = did_you_mean(&name.name, table.columns.iter().map(|c| c.name.as_str())) {
                    d = d.suggest(format!("did you mean `{s}`?"), name.span.clone(), s, certainty(&name.name, s));
                }
                self.emit(d);
                ok = false;
                continue;
            };
            if col.generated {
                self.emit(Diagnostic::error("E0337", format!("`{}.{}` is a generated column", table.name, col.name)).primary(name.span.clone(), "computed by the database; it cannot be written"));
                ok = false;
                continue;
            }
            if let Base::Unmappable(decl) = &col.ty.base {
                self.emit(Diagnostic::error("E0502", format!("column `{}.{}` has a type yqlc cannot map", table.name, col.name)).primary(name.span.clone(), format!("declared as `{decl}`")));
                ok = false;
                continue;
            }
            if is_update && col.pk {
                self.emit(
                    Diagnostic::lint(Lint::UpdatePk, format!("this changes the primary key `{}.{}`", table.name, col.name))
                        .primary(name.span.clone(), "primary key")
                        .note("rows elsewhere may refer to this key; changing it can break those references"),
                );
            }
            match self.write_value(table, col, value, row) {
                Some(v) => {
                    // `{ Name: .Name }` sets the column to what it is
                    let alias = row.and_then(|r| r.sources.first()).map(|s| s.alias.as_str());
                    if is_update && matches!(&v.unguarded().kind, TKind::Column { table: t, name: n } if Some(t.as_str()) == alias && *n == col.name) {
                        self.lint_self_assignment(fields, i, &col.name);
                    }
                    out.push((col.name.clone(), v));
                }
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    /// Every NOT NULL column without a default must get a value.
    fn required_columns(&mut self, table: &Table, given: &[String], span: &Span) -> bool {
        let missing: Vec<&str> = table
            .columns
            .iter()
            .filter(|c| !c.ty.nullable && !c.has_default && !c.rowid_alias && !c.generated && !given.contains(&c.name))
            .map(|c| c.name.as_str())
            .collect();
        if missing.is_empty() {
            return true;
        }
        self.emit(
            Diagnostic::error("E0333", format!("missing value{} for {}", if missing.len() == 1 { "" } else { "s" }, missing.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(", ")))
                .primary(span.clone(), format!("`{}` requires {}", table.name, if missing.len() == 1 { "this column" } else { "these columns" }))
                .note("these columns are NOT NULL and have no default"),
        );
        false
    }

    fn m_insert(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        let saved = self.value_db.replace(q.db.clone());
        let ok = self.m_insert_inner(q, name, args, call);
        self.value_db = saved;
        ok
    }

    fn m_insert_inner(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if q.has_any_method() || q.all_rows.is_some() || q.via_alias.is_some() {
            self.emit(
                Diagnostic::error("E0332", "`.insert(...)` must be called directly on a table")
                    .primary(call.clone(), "the query before it already applies methods")
                    .help("write `DB.Table.insert(...)`; to insert the result of a query, pass the query as the argument"),
            );
            return false;
        }
        if !self.writable(q, call, "insert into") || !self.arg_count(name, args, 1, call) {
            return false;
        }
        let table = q.sources[0].table.clone();
        let arg = &args[0].expr;
        let records: Vec<&'p [(Ident, Expr)]> = match &arg.kind {
            ExprKind::Record(fields) => vec![fields.as_slice()],
            ExprKind::List(items) => {
                if items.is_empty() {
                    self.emit(Diagnostic::error("E0318", "`.insert([])` inserts nothing").primary(arg.span.clone(), "empty list"));
                    return false;
                }
                let mut v = Vec::new();
                for it in items {
                    match &it.kind {
                        ExprKind::Record(fields) => v.push(fields.as_slice()),
                        _ => {
                            self.emit(Diagnostic::error("E0312", "expected a record `{ Col: value, … }`").primary(it.span.clone(), "not a record"));
                            return false;
                        }
                    }
                }
                v
            }
            _ => return self.insert_query(q, &table, arg, call),
        };
        let mut cols: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<TExpr>> = Vec::new();
        let mut ok = true;
        let mut first = true;
        for (i, fields) in records.iter().enumerate() {
            let Some(values) = self.record(&table, fields, None, false) else {
                ok = false;
                continue;
            };
            // records are compared with the first one that checked successfully
            if first {
                cols = values.iter().map(|(c, _)| c.clone()).collect();
                first = false;
            }
            let names: Vec<&String> = values.iter().map(|(c, _)| c).collect();
            if names.len() != cols.len() || cols.iter().any(|c| !names.contains(&c)) {
                let span = records[i].first().map(|(n, _)| n.span.clone()).unwrap_or(arg.span.clone());
                self.emit(
                    Diagnostic::error("E0334", "every inserted record must set the same columns")
                        .primary(span, "this record sets different columns")
                        .note(format!("the first record sets {}", cols.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", "))),
                );
                ok = false;
                continue;
            }
            // values in the column order of the first record
            rows.push(cols.iter().map(|c| values.iter().find(|(n, _)| n == c).map(|(_, v)| v.clone()).expect("checked above")).collect());
        }
        if !ok || !self.required_columns(&table, &cols, &arg.span) {
            return false;
        }
        if cols.is_empty() {
            self.emit(Diagnostic::error("E0333", "an insert needs at least one column").primary(arg.span.clone(), "`{}` sets nothing"));
            return false;
        }
        q.dml = Some((Dml::Insert { cols, source: InsertSource::Values(rows) }, call.clone()));
        true
    }

    /// `DB.T.insert(query)`: the query's output columns are matched to the table's columns by name.
    fn insert_query(&mut self, q: &mut QState, table: &Table, arg: &'p Expr, call: &Span) -> bool {
        let inner = match self.expr(arg, None) {
            Val::Query(iq) => *iq,
            Val::Table { db, table, span } => self.new_query(db, table, span),
            Val::Error => return false,
            _ => {
                self.emit(Diagnostic::error("E0312", "`.insert(...)` takes a record, a list of records, or a query").primary(arg.span.clone(), "none of these").help("e.g. `.insert({ Name: \"x\" })`"));
                return false;
            }
        };
        if inner.db != q.db {
            self.emit(Diagnostic::error("E0204", format!("cannot insert rows from `{}` into `{}`", inner.db, q.db)).primary(arg.span.clone(), format!("this query runs on `{}`", inner.db)));
            return false;
        }
        if inner.dml.is_some() {
            self.emit(Diagnostic::error("E0312", "expected a query that reads rows").primary(arg.span.clone(), "this query writes rows"));
            return false;
        }
        let Some(sel) = self.finish_select(inner, &arg.span, arg.span.end, false) else { return false };
        let mut ok = true;
        for c in &sel.cols {
            let Some(col) = table.column(&c.name) else {
                let mut d = Diagnostic::error("E0202", format!("`{}` has no column `{}`", table.name, c.name)).primary(c.expr.span.clone(), "inserted columns are matched by name");
                if let Some(s) = did_you_mean(&c.name, table.columns.iter().map(|c| c.name.as_str())) {
                    d = d.help(format!("name it `{s}` with `as {s}`"));
                }
                self.emit(d);
                ok = false;
                continue;
            };
            if col.generated {
                self.emit(Diagnostic::error("E0337", format!("`{}.{}` is a generated column", table.name, col.name)).primary(c.expr.span.clone(), "it cannot be written"));
                ok = false;
            }
            else if super::constraints::accepts(&c.expr, &col.ty) {
                self.check_secret(table, col, &c.expr);
            }
            else {
                self.emit(
                    Diagnostic::error("E0301", format!("`{}.{}` is `{}`, but the query gives `{}`", table.name, col.name, col.ty, c.expr.ty))
                        .primary(c.expr.span.clone(), format!("this is `{}`", c.expr.ty))
                        .note("NULL-able values need `??`, longer strings `.truncate(n)`; YQL never converts types implicitly"),
                );
                ok = false;
            }
        }
        let cols: Vec<String> = sel.cols.iter().map(|c| c.name.clone()).collect();
        if !ok || !self.required_columns(table, &cols, &arg.span) {
            return false;
        }
        q.dml = Some((Dml::Insert { cols, source: InsertSource::Query(Box::new(sel)) }, call.clone()));
        true
    }

    fn m_update(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.write_shape(q, name, call) || !self.writable(q, call, "update") || !self.arg_count(name, args, 1, call) {
            return false;
        }
        let table = q.sources[0].table.clone();
        let row = self.row_of(q, AggCtx::Forbidden("in an update"));
        // `.update(p => { … })` names the row, so a subquery in a value can refer to it
        let Some((body, row)) = self.lambda_body(&args[0].expr, &row) else { return false };
        let ExprKind::Record(fields) = &body.kind else {
            self.emit(Diagnostic::error("E0312", "`.update(...)` takes a record").primary(body.span.clone(), "expected `{ Col: value, … }` or `row => { Col: value, … }`"));
            return false;
        };
        if fields.is_empty() {
            self.emit(Diagnostic::error("E0332", "`.update({})` changes nothing").primary(body.span.clone(), "no columns"));
            return false;
        }
        let Some(sets) = self.record(&table, fields, Some(&row), true) else { return false };
        // SQLite updates the rows one by one, and a subquery of a later row sees the rows already
        // updated: the result would depend on the order SQLite visits them in
        for (c, v) in &sets {
            let mut read = Vec::new();
            v.subquery_tables(&mut read);
            // through `let`s too: SQLite may compute a CTE as it goes
            let mut i = 0;
            while i < read.len() {
                if let Some(c) = self.ctes.get(&read[i]) {
                    for t in c.select.tables() {
                        if !read.contains(&t) {
                            read.push(t);
                        }
                    }
                }
                i += 1;
            }
            if read.iter().any(|t| t.eq_ignore_ascii_case(&table.name)) {
                self.emit(
                    Diagnostic::error("E0356", format!("the new value of `{c}` reads `{}`, the table this statement updates", table.name))
                        .primary(v.span.clone(), format!("reads `{}`", table.name))
                        .note("SQLite updates one row at a time, and a subquery for a later row sees the rows already changed, so the result depends on their order")
                        .help("compute the values first into a table of their own (`create table` + insert), then update from it"),
                );
                return false;
            }
        }
        if table.is_view {
            // SQLite runs an `instead of update of (cols)` trigger when one of its columns is
            // set, and ignores the other columns. Every column set must be one a trigger names.
            let covered = |c: &str| table.triggers.iter().any(|g| g.timing == TriggerTiming::InsteadOf && g.event == TriggerEvent::Update && (g.of.is_empty() || g.of.iter().any(|o| o.eq_ignore_ascii_case(c))));
            let missing: Vec<&str> = sets.iter().map(|(c, _)| c.as_str()).filter(|c| !covered(c)).collect();
            if !missing.is_empty() {
                self.emit(
                    Diagnostic::error("E0336", format!("no `instead of update` trigger on `{}` handles {}", table.name, missing.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", ")))
                        .primary(call.clone(), "these columns would not be updated")
                        .note(format!("the triggers of `{}` are for `update of` other columns", table.name))
                        .help("add a trigger for these columns, or one without `of (…)` for every update"),
                );
                return false;
            }
        }
        q.dml = Some((Dml::Update(sets), call.clone()));
        true
    }

    fn m_delete(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.write_shape(q, name, call) || !self.writable(q, call, "delete from") || !self.arg_count(name, args, 0, call) {
            return false;
        }
        q.dml = Some((Dml::Delete, call.clone()));
        true
    }

    fn m_returning(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if q.dml.is_none() {
            self.emit(Diagnostic::error("E0332", "`.returning(...)` needs an insert, update or delete before it").primary(call.clone(), "nothing is written here").help("to read columns, use `.select(...)`"));
            return false;
        }
        if let Some((_, prev)) = q.returning.clone() {
            self.duplicate_clause(name, call, prev, "list every column in one `.returning(...)`");
            return false;
        }
        if args.is_empty() {
            self.emit(Diagnostic::error("E0308", "`.returning()` needs at least one column").primary(call.clone(), "nothing returned"));
            return false;
        }
        if q.sources[0].table.is_view {
            // SQLite would return the values given to the view, not what its trigger stored
            self.emit(
                Diagnostic::error("E0336", format!("a write through the view `{}` cannot have `.returning(...)`", q.table_name()))
                    .primary(call.clone(), "these would not be the rows the trigger wrote")
                    .note("the view's `instead of` trigger does the write; the database returns the values given to the view, whatever the trigger did with them")
                    .help("read the rows with a query after the write"),
            );
            return false;
        }
        let mut row = self.row_of(q, AggCtx::Forbidden("in `.returning(...)`"));
        // an update returns the row after the write, which its filter said nothing about
        if matches!(q.dml, Some((Dml::Update(_), _))) {
            row.nonnull.clear();
            row.where_facts = 0;
        }
        let Some(elems) = self.elements(args, &row, true) else { return false };
        let mut cols: Vec<OutCol> = Vec::new();
        let mut ok = true;
        for (e, alias, r) in elems {
            let Some(t) = self.scalar(e, Some(&r)) else {
                ok = false;
                continue;
            };
            let Some((n, nspan)) = alias.map(|a| (a.name.clone(), a.span.clone())).or_else(|| natural_name(e)) else {
                let at = e.span.end;
                self.emit(Diagnostic::error("E0315", "computed columns need a name").primary(e.span.clone(), "this column has no name").suggest("name it with `as`", at..at, " as <name>", Applicability::HasPlaceholders));
                ok = false;
                continue;
            };
            if cols.iter().any(|c| c.name.eq_ignore_ascii_case(&n)) {
                self.emit(Diagnostic::error("E0315", format!("the column name `{n}` is used twice")).primary(nspan, "rename one of them with `as`"));
                ok = false;
                continue;
            }
            cols.push(OutCol { expr: t, name: n });
        }
        if !ok {
            return false;
        }
        q.returning = Some((cols, call.clone()));
        true
    }

    fn m_on_conflict(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !matches!(q.dml, Some((Dml::Insert { .. }, _))) {
            self.emit(Diagnostic::error("E0332", "`.on_conflict(...)` needs `.insert(...)` before it").primary(call.clone(), "nothing is inserted here"));
            return false;
        }
        if let Some((_, prev)) = q.conflict.clone() {
            self.duplicate_clause(name, call, prev, "a statement has one conflict target");
            return false;
        }
        if q.sources[0].table.is_view {
            self.emit(
                Diagnostic::error("E0336", format!("an insert into the view `{}` cannot have `.on_conflict(...)`", q.table_name()))
                    .primary(call.clone(), "a view has no keys to conflict with")
                    .note("the view's `instead of insert` trigger decides what the insert does")
                    .help("handle the conflict in the trigger's statements"),
            );
            return false;
        }
        if q.returning.is_some() {
            self.emit(Diagnostic::error("E0332", "`.on_conflict(...)` must come before `.returning(...)`").primary(call.clone(), "move it before `.returning(...)`"));
            return false;
        }
        if args.is_empty() {
            self.emit(Diagnostic::error("E0308", "`.on_conflict()` needs the columns of a unique key").primary(call.clone(), "e.g. `.on_conflict(.Email)`"));
            return false;
        }
        let table = q.sources[0].table.clone();
        let row = self.row_of(q, AggCtx::Forbidden("in `.on_conflict(...)`"));
        let mut target: Vec<String> = Vec::new();
        for a in args {
            match self.scalar(&a.expr, Some(&row)).map(|t| t.unguarded().clone()) {
                Some(TExpr { kind: TKind::Column { name, .. }, .. }) => target.push(name),
                Some(t) if !t.ty.is_error() => {
                    self.emit(Diagnostic::error("E0312", "expected a column").primary(a.expr.span.clone(), "the conflict target is a list of columns"));
                    return false;
                }
                _ => return false,
            }
        }
        let mut sorted = target.clone();
        sorted.sort();
        let unique = table.unique_keys.iter().any(|k| {
            let mut k = k.clone();
            k.sort();
            k == sorted
        });
        if !unique {
            let keys = table.unique_keys.iter().map(|k| format!("({})", k.join(", "))).collect::<Vec<_>>().join(", ");
            self.emit(
                Diagnostic::error("E0335", format!("({}) is not a unique key of `{}`", target.join(", "), table.name))
                    .primary(call.clone(), "a conflict can only happen on a primary key or unique constraint")
                    .note(if keys.is_empty() { format!("`{}` has no unique keys", table.name) } else { format!("unique keys of `{}`: {keys}", table.name) }),
            );
            return false;
        }
        q.conflict = Some((target, call.clone()));
        true
    }

    fn m_conflict_update(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if !self.arg_count(name, args, 1, call) {
            return false;
        }
        let table = q.sources[0].table.clone();
        // `.Col` and a one-parameter lambda's row are the existing row; with two parameters,
        // `(old, new) => …`, the second is the row that was to be inserted (SQLite's `excluded`)
        let mut row = self.row_of(q, AggCtx::Forbidden("in an update"));
        if let ExprKind::Lambda { params, .. } = &args[0].expr.kind
            && params.len() == 2
        {
            row.sources.push(Source { name: "excluded".to_string(), alias: "excluded".to_string(), table: table.clone(), nullable: false });
        }
        let Some((body, row)) = self.lambda_body(&args[0].expr, &row) else { return false };
        let ExprKind::Record(fields) = &body.kind else {
            self.emit(Diagnostic::error("E0312", "`.update(...)` takes a record").primary(body.span.clone(), "expected `{ Col: value, … }`, `old => { … }` or `(old, new) => { … }`"));
            return false;
        };
        if fields.is_empty() {
            self.emit(Diagnostic::error("E0332", "`.update({})` changes nothing").primary(body.span.clone(), "use `.ignore()` to keep the existing row"));
            return false;
        }
        let Some(sets) = self.record(&table, fields, Some(&row), true) else { return false };
        q.conflict_action = Some((ConflictAction::Update(sets), call.clone()));
        true
    }

    fn m_ignore(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        if q.conflict.is_none() {
            self.emit(Diagnostic::error("E0332", "`.ignore()` needs `.on_conflict(...)` before it").primary(call.clone(), "nothing to ignore"));
            return false;
        }
        if !self.arg_count(name, args, 0, call) {
            return false;
        }
        q.conflict_action = Some((ConflictAction::Nothing, call.clone()));
        true
    }

    // ----- joins ------------------------------------------------------------------------------

    pub(super) fn m_join(&mut self, q: &mut QState, name: &Ident, args: &'p [Arg], call: &Span) -> bool {
        let kind = match name.name.as_str() {
            "join" => JoinKind::Inner,
            "left_join" => JoinKind::Left,
            "right_join" => JoinKind::Right,
            "full_join" => JoinKind::Full,
            _ => JoinKind::Cross,
        };
        // a filter of the rows so far may come first: an inner, left or cross join keeps (or
        // drops) each of those rows as a whole, so filtering before or after it is the same.
        // A right or full join adds rows the filter has not seen.
        let filter_first = matches!(kind, JoinKind::Inner | JoinKind::Left | JoinKind::Cross);
        let later = QState::earliest(vec![
            ("where", q.first_where.clone().filter(|_| !filter_first)),
            ("group_by", q.group.as_ref().map(|g| g.1.clone())),
            ("select", q.select.as_ref().map(|s| s.1.clone())),
            ("all_cols", q.all_cols.clone()),
            ("order_by", q.order.as_ref().map(|o| o.1.clone())),
            ("limit", q.limit.as_ref().map(|l| l.1.clone())),
            ("offset", q.offset.as_ref().map(|o| o.1.clone())),
            ("distinct", q.distinct.clone()),
        ]);
        if let Some(c) = later {
            let why = if c.0 == "where" {
                "a right or full join adds rows of the joined table that a filter before it has not seen; put the `.where(...)` after the join"
            } else {
                "joins build the rows that every other clause works on, so they come first (only a `.where(...)` may come before an inner, left or cross join)"
            };
            self.clause_order(name, call, c, why);
            return false;
        }
        let max_args = if kind == JoinKind::Cross { 1 } else { 2 };
        if args.is_empty() || args.len() > max_args {
            let what = if kind == JoinKind::Cross { "a table" } else { "a table and optionally a join condition" };
            self.emit(Diagnostic::error("E0308", format!("`.{}()` takes {what}", name.name)).primary(call.clone(), format!("{} arguments given", args.len())));
            return false;
        }
        let (db, table, tspan) = match self.expr(&args[0].expr, None) {
            Val::Table { db, table, span } => (db, table, span),
            Val::Error => return false,
            Val::Query(_) if args.len() == 1 && kind != JoinKind::Cross => {
                self.emit(
                    Diagnostic::error("E0503", "joining a query needs a join condition")
                        .primary(args[0].expr.span.clone(), "a query, not a table")
                        .note("foreign keys belong to tables; the query's columns may not be the table's")
                        .help("give the condition, e.g. `.join(q, (t, x) => t.AlbumId == x.AlbumId)`"),
                );
                return false;
            }
            Val::Query(sub) => match self.join_query(*sub, &args[0].expr.span) {
                Some((db, table)) => (db, table, args[0].expr.span.clone()),
                None => return false,
            },
            _ => {
                self.emit(Diagnostic::error("E0312", "expected a table to join").primary(args[0].expr.span.clone(), "not a table").help("e.g. `.join(Music.Album)`"));
                return false;
            }
        };
        if db != q.db {
            self.emit(
                Diagnostic::error("E0204", format!("cannot join `{db}.{}` into a query on `{}`", table.name, q.db))
                    .primary(tspan, format!("this table is in `{db}`"))
                    .secondary(q.source_span.clone(), format!("this query runs on `{}`", q.db))
                    .note("a query runs on one database; tables from different databases cannot be combined"),
            );
            return false;
        }
        let mut alias = table.name.clone();
        let mut n = 2;
        while q.sources.iter().any(|s| s.alias.eq_ignore_ascii_case(&alias)) || self.alias_taken(&alias) {
            alias = format!("{}_{n}", table.name);
            n += 1;
        }
        let new = Source { name: table.name.clone(), alias, table: table.clone(), nullable: false };
        let mut row = self.row_of(q, AggCtx::Forbidden("in a join condition"));
        row.sources.push(new.clone());
        let on = if kind == JoinKind::Cross {
            self.emit(
                Diagnostic::lint(Lint::CrossJoin, format!("cross join pairs every row of `{}` with every row of `{}`", q.table_name(), table.name))
                    .primary(call.clone(), "this can produce a huge result")
                    .help("join on a condition with `.join(T, (a, b) => …)`, or silence this with `#allow(cross_join, \"<why>\")`"),
            );
            None
        }
        else if args.len() == 2 {
            let Some((body, r)) = self.lambda_body(&args[1].expr, &row) else { return false };
            let Some(c) = self.join_cond(body, &r) else { return false };
            if !self.row_dependent(&c, "a join condition") {
                return false;
            }
            Some(c)
        }
        else {
            match self.infer_join(q, &new, &tspan) {
                Some(c) => Some(c),
                None => return false,
            }
        };
        // outer joins make the side without a match nullable
        if matches!(kind, JoinKind::Right | JoinKind::Full) {
            for s in &mut q.sources {
                s.nullable = true;
            }
        }
        if let Some(c) = &on {
            self.lint_condition(c);
            self.lint_join_keys(&q.db, &q.sources, &new, c, call);
            self.lint_outer_join(q, kind, &new, c, call);
        }
        let mut new = new;
        new.nullable = matches!(kind, JoinKind::Left | JoinKind::Full);
        q.sources.push(new);
        q.joins.push((kind, on, call.clone()));
        true
    }

    /// A join condition. Only the `==` comparisons joined by `&&` at its top level may compare
    /// nullable columns (SQL never matches NULL keys, which is what a join wants). Anywhere else,
    /// e.g. under `!` or `||`, NULL would change the meaning, so the strict rules apply.
    fn join_cond(&mut self, e: &'p Expr, row: &Row) -> Option<TExpr> {
        match &e.kind {
            ExprKind::Paren(inner) => self.join_cond(inner, row),
            ExprKind::Binary { op: BinOp::And, lhs, rhs } => {
                let l = self.join_cond(lhs, row);
                let r = self.join_cond(rhs, row);
                let (l, r) = (l?, r?);
                Some(texpr(TKind::Binary { op: BinOp::And, lhs: Box::new(l), rhs: Box::new(r) }, Ty::bool(), e.span.clone()))
            }
            _ => {
                let mut r = row.clone();
                r.on_cond = matches!(e.kind, ExprKind::Binary { op: BinOp::Eq, .. });
                let c = self.scalar(e, Some(&r))?;
                self.expect_bool(&c, "a join condition").then_some(c)
            }
        }
    }

    /// Builds the ON condition from the single foreign key between the new table and the query.
    pub(super) fn infer_join(&mut self, q: &QState, new: &Source, tspan: &Span) -> Option<TExpr> {
        // (existing source, columns on it, columns on the new table)
        let mut cands: Vec<(usize, Vec<String>, Vec<String>)> = Vec::new();
        // SQLite matches table and column names case-insensitively, also inside REFERENCES
        let col = |t: &Table, name: &str| t.columns.iter().find(|c| c.name.eq_ignore_ascii_case(name)).map(|c| c.name.clone());
        let resolve = |target: &Table, to: &[String]| -> Option<Vec<String>> {
            if to.iter().all(|c| !c.is_empty()) {
                return to.iter().map(|c| col(target, c)).collect();
            }
            // a foreign key without target columns references the primary key
            let pk: Vec<String> = target.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
            (pk.len() == to.len()).then_some(pk)
        };
        let own = |t: &Table, from: &[String]| -> Option<Vec<String>> { from.iter().map(|c| col(t, c)).collect() };
        for (i, s) in q.sources.iter().enumerate() {
            for fk in &s.table.fks {
                if fk.table.eq_ignore_ascii_case(&new.table.name)
                    && let (Some(from), Some(to)) = (own(&s.table, &fk.from), resolve(&new.table, &fk.to))
                {
                    cands.push((i, from, to));
                }
            }
            for fk in &new.table.fks {
                if fk.table.eq_ignore_ascii_case(&s.table.name)
                    && let (Some(from), Some(to)) = (own(&new.table, &fk.from), resolve(&s.table, &fk.to))
                {
                    cands.push((i, to, from));
                }
            }
        }
        cands.sort();
        cands.dedup();
        if cands.len() != 1 {
            let (what, note) = if cands.is_empty() {
                (format!("no foreign key connects `{}` with the tables in this query", new.table.name), None)
            }
            else {
                let list = cands
                    .iter()
                    .map(|(i, a, b)| format!("`{}.{}` = `{}.{}`", q.sources[*i].name, a.join(","), new.name, b.join(",")))
                    .collect::<Vec<_>>()
                    .join(", ");
                (format!("several foreign keys connect `{}` with this query", new.table.name), Some(format!("candidates: {list}")))
            };
            // one distinct lambda parameter per table, e.g. (t, a, x) or (e, e2, x)
            let mut params: Vec<String> = Vec::new();
            for s in q.sources.iter().chain(std::iter::once(new)) {
                let base = s.name.to_lowercase().chars().find(|c| c.is_alphabetic()).unwrap_or('t').to_string();
                let mut p = base.clone();
                let mut n = 2;
                while params.contains(&p) {
                    p = format!("{base}{n}");
                    n += 1;
                }
                params.push(p);
            }
            let last = params.pop().unwrap_or_else(|| "x".to_string());
            let mut d = Diagnostic::error("E0503", what)
                .primary(tspan.clone(), "cannot infer the join condition")
                .help(format!("give the condition explicitly, e.g. `.join({}, ({}, {last}) => … == {last}.…)`", self.text(tspan), params.join(", ")));
            if let Some(n) = note {
                d = d.note(n);
            }
            self.emit(d);
            return None;
        }
        let (i, left, right) = cands.pop().expect("one candidate");
        let src = &q.sources[i];
        let mut cond: Option<TExpr> = None;
        for (a, b) in left.iter().zip(&right) {
            // both names were resolved against the tables above
            let (Some(ca), Some(cb)) = (src.table.column(a), new.table.column(b)) else {
                self.emit(Diagnostic::error("E0503", "the foreign key refers to a column that does not exist").primary(tspan.clone(), "cannot build the join condition"));
                return None;
            };
            // read like any other column: checked when the database does not enforce its type
            let (src, new, ca, cb) = (src.clone(), new.clone(), ca.clone(), cb.clone());
            // a table on the optional side of an earlier outer join may be all NULL
            let l = self.column_value(&src, &ca, ca.ty.with_nullable(ca.ty.nullable || src.nullable), tspan.clone());
            let r = self.column_value(&new, &cb, cb.ty.with_nullable(cb.ty.nullable || new.nullable), tspan.clone());
            let eq = texpr(TKind::Binary { op: BinOp::Eq, lhs: Box::new(l), rhs: Box::new(r) }, Ty::bool(), tspan.clone());
            cond = Some(match cond {
                None => eq,
                Some(prev) => texpr(TKind::Binary { op: BinOp::And, lhs: Box::new(prev), rhs: Box::new(eq) }, Ty::bool(), tspan.clone()),
            });
        }
        cond
    }

    // ----- firing -----------------------------------------------------------------------------

    /// Checks a fired statement. Returns its database, its IR and whether it yields at most one row.
    pub(super) fn fire(&mut self, expr: &'p Expr, bang: &Span) -> Option<(String, StmtKind, bool)> {
        match &expr.kind {
            ExprKind::CreateTable(ct) => return self.create_table(ct),
            ExprKind::CreateTrigger(ct) => return self.create_trigger(ct),
            _ => {}
        }
        if let Some(name) = self.trigger_drop(expr) {
            return self.drop_trigger(name, &expr.span);
        }
        let v = self.expr(expr, None);
        let q = match v {
            Val::Query(q) => *q,
            Val::Table { db, table, span } => self.new_query(db, table, span),
            Val::Error => return None,
            Val::Scalar(_) | Val::Db(_) | Val::RowRef(_) | Val::OuterRef(..) => {
                self.emit(Diagnostic::error("E0312", "only queries can be fired").primary(expr.span.clone(), "this is not a query").secondary(bang.clone(), "fired here"));
                return None;
            }
        };
        let db = q.db.clone();
        self.size_lints(&q);
        match q.dml.clone() {
            None => {
                let sel = self.finish_select(q, &expr.span, bang.start, false)?;
                let one = sel.one;
                Some((db, StmtKind::Select(Box::new(sel)), one))
            }
            Some((dml, dspan)) => self.finish_write(q, dml, dspan).map(|(k, one)| (db, k, one)),
        }
    }

    fn finish_write(&mut self, q: QState, dml: Dml, dspan: Span) -> Option<(StmtKind, bool)> {
        let table = q.table_name().to_string();
        let returning = q.returning.clone().map(|r| r.0).unwrap_or_default();
        let is_update = matches!(dml, Dml::Update(_));
        match dml {
            Dml::Ddl(d) => self.finish_ddl(q, *d, dspan),
            Dml::Insert { cols, source } => {
                if let (Some((_, cs)), None) = (&q.conflict, &q.conflict_action) {
                    self.emit(
                        Diagnostic::error("E0332", "`.on_conflict(...)` needs `.update({...})` or `.ignore()`")
                            .primary(cs.clone(), "what should happen on a conflict?")
                            .help("follow it with `.update({ Col: value })` or `.ignore()`"),
                    );
                    return None;
                }
                // the table has rows again: a truncate before this no longer clears the way
                self.emptied.retain(|(d, t)| !(*d == q.db && *t == table));
                if let InsertSource::Values(rows) = &source {
                    let target = q.sources[0].table.clone();
                    for r in rows {
                        let values: Vec<(&str, &TExpr)> = cols.iter().map(String::as_str).zip(r.iter()).collect();
                        let at = r.first().map_or(dspan.clone(), |f| f.span.start..r.last().expect("not empty").span.end);
                        self.check_row(&target, &values, true, at);
                    }
                    if q.conflict.is_none() {
                        self.duplicate_keys(&target, &cols, rows);
                    }
                }
                let one = matches!(&source, InsertSource::Values(rows) if rows.len() == 1) && !returning.is_empty();
                let conflict = q.conflict.zip(q.conflict_action).map(|((target, _), (action, _))| Conflict { target, action });
                Some((StmtKind::Insert(Insert { table, cols, source, conflict, returning }), one))
            }
            Dml::Update(_) | Dml::Delete if q.first_where.is_none() && q.all_rows.is_none() => {
                let (verb, every) = if is_update { ("an update", "this updates every row of") } else { ("a delete", "this deletes every row of") };
                self.missing_all_rows(&q, verb, every, true);
                None
            }
            Dml::Update(sets) => {
                let values: Vec<(&str, &TExpr)> = sets.iter().map(|(c, v)| (c.as_str(), v)).collect();
                let at = sets.first().map_or(dspan.clone(), |f| f.1.span.start..sets.last().expect("not empty").1.span.end);
                self.check_row(&q.sources[0].table.clone(), &values, false, at);
                Some((StmtKind::Update(Update { table, sets, wheres: q.wheres, returning }), false))
            }
            Dml::Delete => Some((StmtKind::Delete(Delete { table, wheres: q.wheres, returning }), false)),
        }
    }

    /// `filterable`: suggest `.where(...)` as the alternative (not for drop / truncate).
    pub(super) fn missing_all_rows(&mut self, q: &QState, what: &str, every: &str, filterable: bool) {
        let at = q.source_span.end;
        let mut d = Diagnostic::error("E0304", format!("{what} without a filter needs `.all_rows()`"))
            .primary(q.source_span.clone(), format!("{every} `{}`", q.table_name()))
            .note("reading, updating or deleting a whole table must be explicit");
        d = match &q.via_alias {
            None => d.suggest("if you really mean every row, say so", at..at, ".all_rows()", Applicability::MachineApplicable),
            Some(a) => d.help(format!("`{a}` already applies methods, so `.all_rows()` must go directly after the table inside it")),
        };
        if filterable {
            let msg = if q.via_alias.is_some() { "or add a filter here" } else { "or add a filter" };
            d = d.suggest(msg, at..at, ".where(<condition>)", Applicability::HasPlaceholders);
        }
        self.emit(d);
    }

    /// The checks a SELECT needs before it can run: safety markers, grouping, ordering rules.
    /// `cols_at` is where a missing `.all_cols()` would be inserted.
    pub(super) fn finish_select(&mut self, q: QState, expr_span: &Span, cols_at: usize, implicit_cols: bool) -> Option<Select> {
        // a query used for its rows (a subquery, a `let`, an insert's source) must only read
        if let Some((dml, dspan)) = &q.dml {
            self.emit(
                Diagnostic::error("E0312", "expected a query that reads rows")
                    .primary(expr_span.clone(), "this query writes")
                    .secondary(dspan.clone(), format!("the `.{}()`", dml.verb())),
            );
            return None;
        }
        if let Some((mut sel, _)) = q.compound {
            // each part was checked when it was combined; ordering and limits apply to the whole
            sel.order = q.order.map(|o| o.0).unwrap_or_default();
            let limit_at = q.first.clone().or_else(|| q.limit.as_ref().map(|l| l.1.clone()));
            sel.limit = q.limit.map(|l| l.0).or_else(|| q.first.as_ref().map(|s| texpr(TKind::Int(1), Ty::new(Base::I64), s.clone())));
            sel.offset = q.offset.map(|o| o.0);
            sel.one = q.first.is_some();
            self.lint_implicit_order(limit_at, q.first.is_some(), &sel);
            return Some(sel);
        }
        let mut ok = true;
        // a table of constants written in the query is read whole by design
        if q.first_where.is_none() && q.all_rows.is_none() && !q.sources[0].table.constant {
            ok = false;
            self.missing_all_rows(&q, "a query", "this reads every row of", true);
        }
        if q.select.is_none() && q.all_cols.is_none() && !implicit_cols {
            ok = false;
            let at = cols_at;
            let mut d = Diagnostic::error("E0305", "a query without `.select(...)` needs `.all_cols()`")
                .primary(expr_span.clone(), format!("this returns every column of `{}`", q.table_name()))
                .note("selecting all columns must be explicit");
            if q.group.is_none() {
                d = d.suggest("if you really want every column, say so", at..at, ".all_cols()", Applicability::MachineApplicable);
            }
            let some: Vec<String> = q.sources[0].table.columns.iter().take(2).map(|c| format!(".{}", c.name)).collect();
            if !some.is_empty() && q.sources.len() == 1 {
                d = d.suggest("or pick the columns you need", at..at, format!(".select({})", some.join(", ")), Applicability::HasPlaceholders);
            }
            self.emit(d);
        }
        if !ok {
            return None;
        }
        let cols = match q.select.clone() {
            Some((cols, _)) => cols,
            None => self.all_columns(&q)?,
        };
        // grouped (or whole-table aggregate) queries: every column must be grouped or aggregated
        if q.group.is_some() || q.select_has_agg() {
            let keys = q.group.as_ref().map(|g| g.0.clone()).unwrap_or_default();
            let why = if q.group.is_some() { "after `.group_by(...)` each output row is a group" } else { "a query that aggregates without `.group_by(...)` returns a single row" };
            let covered = group_cover(&q, &keys);
            for c in &cols {
                if let Some(s) = ungrouped(&c.expr, &keys, &covered) {
                    self.not_grouped(s, why);
                    return None;
                }
            }
            if q.group.is_none()
                && let Some((ks, _)) = &q.order
                    && let Some(k) = ks.iter().find(|k| !k.expr.has_agg())
                {
                    self.not_grouped(k.expr.span.clone(), why);
                    return None;
                }
        }
        if q.distinct.is_some()
            && let Some((keys, _)) = &q.order
            && let Some(k) = keys.iter().find(|k| !cols.iter().any(|c| c.expr.same(&k.expr)))
        {
            self.emit(
                Diagnostic::error("E0331", "with `.distinct()`, every ordering key must be selected")
                    .primary(k.expr.span.clone(), "not in `.select(...)`")
                    .note("after removing duplicates, several rows with different values of this key may have become one, so the order is not defined")
                    .help("select the key too, or drop `.distinct()`"),
            );
            return None;
        }
        let limit_at = q.first.clone().or_else(|| q.limit.as_ref().map(|l| l.1.clone()));
        let first = q.first.is_some();
        let join_spans: Vec<(Span, String)> = q.joins.iter().zip(&q.sources[1..]).map(|(j, s)| (j.2.clone(), s.name.clone())).collect();
        let limit = q.limit.map(|l| l.0).or_else(|| q.first.as_ref().map(|s| texpr(TKind::Int(1), Ty::new(Base::I64), s.clone())));
        let from = ir_from(&q.sources[0]);
        let joins = q.joins.into_iter().zip(&q.sources[1..]).map(|((kind, on, _), s)| Join { kind, source: ir_from(s), on }).collect();
        let sel = Select {
            compound: Vec::new(),
            from,
            joins,
            distinct: q.distinct.is_some(),
            cols,
            wheres: q.wheres,
            group_by: q.group.map(|g| g.0).unwrap_or_default(),
            having: q.having.into_iter().map(|h| h.0).collect(),
            order: q.order.map(|o| o.0).unwrap_or_default(),
            limit,
            offset: q.offset.map(|o| o.0),
            one: first,
        };
        self.lint_implicit_order(limit_at, first, &sel);
        self.lint_unused_joins(&sel, &join_spans);
        Some(sel)
    }

    /// `.all_cols()`: every column of every table, which must have distinct names and mappable types.
    pub(super) fn all_columns(&mut self, q: &QState) -> Option<Vec<OutCol>> {
        let span = q.all_cols.clone().unwrap_or(q.source_span.clone());
        let bad: Vec<String> = q
            .sources
            .iter()
            .flat_map(|s| s.table.columns.iter().filter(|c| matches!(c.ty.base, Base::Unmappable(_))).map(move |c| format!("`{}.{}` ({})", s.name, c.name, if c.decl.is_empty() { "no declared type" } else { &c.decl })))
            .collect();
        if !bad.is_empty() {
            self.emit(
                Diagnostic::error("E0502", format!("`{}` has columns whose type yqlc cannot map", q.table_name()))
                    .primary(span, format!("includes {}", bad.join(", ")))
                    .help("list the columns you need with `.select(...)` instead"),
            );
            return None;
        }
        let mut cols: Vec<OutCol> = Vec::new();
        let mut dups: Vec<String> = Vec::new();
        for s in &q.sources {
            for c in &s.table.columns {
                if cols.iter().any(|o| o.name.eq_ignore_ascii_case(&c.name)) {
                    dups.push(c.name.clone());
                    continue;
                }
                let ty = c.ty.with_nullable(c.ty.nullable || s.nullable);
                let e = self.column_value(s, c, ty, span.clone());
                cols.push(OutCol { expr: e, name: c.name.clone() });
            }
        }
        if !dups.is_empty() {
            dups.dedup();
            self.emit(
                Diagnostic::error("E0315", "`.all_cols()` would return several columns with the same name")
                    .primary(span, format!("duplicate names: {}", dups.join(", ")))
                    .help("pick the columns you need with `.select(...)`, renaming with `as` where needed"),
            );
            return None;
        }
        Some(cols)
    }
}

/// A query source in the IR, with the table's unique keys for the optimizer.
fn ir_from(s: &Source) -> From {
    let t = &s.table;
    // a key is only used when its columns compare with BINARY, like the key's index: a NOCASE
    // column compares (and de-duplicates) differently from what the key guarantees
    let binary = |c: &str| t.column(c).is_some_and(|c| c.collation == "BINARY");
    let keys = t
        .unique_keys
        .iter()
        .filter(|k| k.iter().all(|c| binary(c)))
        .map(|k| (k.clone(), k.iter().all(|c| t.column(c).is_some_and(|c| !c.ty.nullable))))
        .collect();
    let collations = t.columns.iter().filter(|c| c.collation != "BINARY").map(|c| (c.name.clone(), c.collation.clone())).collect();
    From { table: t.sql_name.clone().unwrap_or_else(|| t.name.clone()), alias: s.alias.clone(), keys, collations, args: t.fn_args.clone() }
}
