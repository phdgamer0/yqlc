//! Lints judged on checked queries and on the syntax of items (SPEC §13.3): index use, ordering,
//! constant conditions, money in floats, and the pedantic style lints.
use super::query::{QState, ValueRows, value_rows};
use super::{Checker, Source};
use crate::ast::{BinOp, Expr, ExprKind, Item, ItemKind};
use crate::diag::{Applicability, Diagnostic, Lint, Span};
use crate::ir::{JoinKind, Select, Stmt, StrMatch, TExpr, TKind};
use crate::schema::Table;
use crate::types::Base;

/// Tables with more rows than this are large (`unindexed_filter`, `select_without_limit`).
pub const LARGE_TABLE: i64 = 10_000;

/// Offsets above this are large (`large_offset`).
const LARGE_OFFSET: i64 = 1000;

/// Method chains longer than this are long (`long_chain`).
const LONG_CHAIN: usize = 8;

/// Words in a name that suggest an amount of money (`float_money`).
const MONEY_WORDS: &[&str] = &["price", "amount", "total", "cost", "balance"];

/// Whether the last word of `name` (split at `_` and at lower-to-upper case changes) is a money
/// word: `UnitPrice`, `total`, `shipping_cost`, but not `total_ms` or `costume`.
pub(super) fn money_name(name: &str) -> bool {
    let mut last = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if c == '_' || (c.is_uppercase() && prev_lower) {
            last.clear();
        }
        if c != '_' {
            last.push(c.to_ascii_lowercase());
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
    }
    MONEY_WORDS.contains(&last.as_str())
}

/// A column of a table in a query: (alias, column name).
type ColRef<'e> = (&'e str, &'e str);

/// A `let` definition for `unused_let_column`: where its columns are written, its name, its item,
/// and per column: name, span, whether any statement reads it.
type LetColumns = (Span, String, usize, Vec<(String, Span, bool)>);

/// A lint that applies only when its table is large: judged after checking, when the table's
/// row count is known (`lib.rs`).
pub struct SizeLint {
    pub db: String,
    pub table: String,
    pub diag: Diagnostic,
}

/// Whether SQLite can search an index on `t` for a test on `col`: an index starts with it.
/// (`let`s and views have no indexes.)
fn leads_index(t: &Table, col: &str) -> bool {
    !t.is_view && !t.is_cte && t.indexes.iter().any(|ix| ix.first().is_some_and(|c| c.eq_ignore_ascii_case(col)))
}

fn source_of<'s>(sources: &'s [Source], alias: &str) -> Option<&'s Source> {
    sources.iter().find(|s| s.alias == alias)
}

/// The column `x` is, if SQLite can search an index for `x op other` on it: the column itself
/// (also through a guard), or a `??` that the transpiler states a bare-column test for.
fn searched_column<'e>(x: &'e TExpr, op: Option<BinOp>, other: Option<&TExpr>) -> Option<(&'e str, &'e str)> {
    let col = |e: &'e TExpr| match &e.unguarded().kind {
        TKind::Column { table, name } => Some((table.as_str(), name.as_str())),
        _ => None,
    };
    if let Some(c) = col(x) {
        return Some(c);
    }
    if let (Some(op), Some(other), TKind::Binary { op: BinOp::Coalesce, lhs, .. }) = (op, other, &x.kind)
        && (crate::transpiler::Gen { d: crate::types::Dialect::Sqlite }).index_prefilter(op, x, other).is_some()
    {
        return col(lhs);
    }
    None
}

/// Whether the filter `c` lets SQLite search an index instead of reading every row.
fn uses_index(sources: &[Source], c: &TExpr) -> bool {
    let indexed = |x: &TExpr, op: Option<BinOp>, other: Option<&TExpr>| {
        searched_column(x, op, other).is_some_and(|(alias, col)| source_of(sources, alias).is_some_and(|s| leads_index(&s.table, col) && other.is_none_or(|o| !crate::optimizer::mentions(o, alias))))
    };
    let binary_coll = |x: &TExpr| match &x.unguarded().kind {
        TKind::Column { table, name } => source_of(sources, table).and_then(|s| s.table.column(name)).is_some_and(|c| c.collation == "BINARY"),
        _ => false,
    };
    match &c.kind {
        TKind::Binary { op: BinOp::Or, lhs, rhs } => uses_index(sources, lhs) && uses_index(sources, rhs),
        TKind::Binary { op: BinOp::And, lhs, rhs } => uses_index(sources, lhs) || uses_index(sources, rhs),
        TKind::Binary { op, lhs, rhs } if op.is_comparison() && *op != BinOp::Neq => indexed(lhs, Some(*op), Some(rhs)) || indexed(rhs, Some(op.flipped()), Some(lhs)),
        TKind::IsNull { expr, negated: false } | TKind::InList { expr, .. } | TKind::Between { expr, .. } | TKind::InSubquery { expr, .. } => indexed(expr, None, None),
        TKind::Like { expr, pattern } => !pattern.is_empty() && !pattern.starts_with(['%', '_']) && indexed(expr, None, None) && binary_coll(expr),
        TKind::StrMatch { kind: StrMatch::StartsWith, expr, pat } => matches!(&pat.kind, TKind::Str(p) if !p.is_empty()) && indexed(expr, None, None) && binary_coll(expr),
        _ => false,
    }
}

/// Foreign keys from `from` to `to`: (columns of `from`, the columns of `to` they reference). A
/// key without target columns references the primary key. Names are matched like SQLite does,
/// ignoring case, and returned as the tables spell them.
fn foreign_keys(from: &Table, to: &Table) -> Vec<(Vec<String>, Vec<String>)> {
    let col = |t: &Table, n: &str| t.columns.iter().find(|c| c.name.eq_ignore_ascii_case(n)).map(|c| c.name.clone());
    let mut out = Vec::new();
    for fk in from.fks.iter().filter(|fk| fk.table.eq_ignore_ascii_case(&to.name)) {
        let Some(own) = fk.from.iter().map(|c| col(from, c)).collect::<Option<Vec<_>>>() else { continue };
        let target: Option<Vec<String>> = if fk.to.iter().all(|c| !c.is_empty()) {
            fk.to.iter().map(|c| col(to, c)).collect()
        }
        else {
            let pk: Vec<String> = to.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
            (pk.len() == fk.from.len()).then_some(pk)
        };
        if let Some(t) = target {
            out.push((own, t));
        }
    }
    out
}

/// A column of `alias` that `c` requires to be non-NULL: `x.is_some()`, or `(x ?? d) op r`
/// where `d op r` is false. Such a filter drops every row an outer join added for `alias`.
fn null_rejected(c: &TExpr) -> Option<(&str, &str)> {
    fn col(e: &TExpr) -> Option<(&str, &str)> {
        match &e.unguarded().kind {
            TKind::Column { table, name } => Some((table.as_str(), name.as_str())),
            _ => None,
        }
    }
    match &c.kind {
        TKind::IsNull { expr, negated: true } => col(expr),
        TKind::Binary { op, lhs, rhs } if op.is_comparison() => {
            fn side<'e>(x: &'e TExpr, op: BinOp, other: &TExpr) -> Option<(&'e str, &'e str)> {
                match &x.kind {
                    TKind::Binary { op: BinOp::Coalesce, lhs, rhs: d } if crate::transpiler::default_never_matches(op, d, other) => col(lhs),
                    _ => None,
                }
            }
            side(lhs, *op, rhs).or_else(|| side(rhs, op.flipped(), lhs))
        }
        _ => None,
    }
}

/// The parts of a condition (through `&&`, `||`, `!`) that are the same for every row. `top`:
/// whether `e` itself is reported.
fn constant_parts<'e>(e: &'e TExpr, top: bool, out: &mut Vec<(&'e TExpr, bool)>) {
    // `.is_null()` / `.is_some()` on a non-null value is `useless_null_check`
    if top
        && !matches!(e.kind, TKind::IsNull { .. })
        && let Some(b) = e.always()
    {
        out.push((e, b));
        return;
    }
    match &e.kind {
        TKind::Binary { op: BinOp::And | BinOp::Or, lhs, rhs } => {
            constant_parts(lhs, true, out);
            constant_parts(rhs, true, out);
        }
        TKind::Unary { op: crate::ast::UnOp::Not, expr } => constant_parts(expr, true, out),
        _ => {}
    }
}

impl<'p> Checker<'p, '_> {
    /// Lints on a `.where(...)` condition `p` of query `q`.
    pub(super) fn lint_where(&mut self, q: &QState, p: &TExpr) {
        // when another part of the filter already searches an index, nothing is lost
        let searched = uses_index(&q.sources, p);
        let mut hidden = Vec::new();
        if !searched {
            Self::hidden_indexes(&q.sources, p, &mut hidden);
        }
        for (x, table, col) in hidden {
            self.emit(
                Diagnostic::lint(Lint::NonSargable, format!("this expression hides the index on `{table}.{col}`"))
                    .primary(x.span.clone(), "SQLite cannot search an index for this")
                    .note("an index helps only a comparison on the column itself")
                    .help("compare the bare column, moving the computation to the other side (e.g. `.Id == x - 1` instead of `.Id + 1 == x`)"),
            );
        }
        if !searched {
            self.leading_wildcards(&q.sources, p);
        }
        let mut parts = Vec::new();
        constant_parts(p, false, &mut parts);
        self.report_constant_parts(parts);
        self.null_rejecting_filters(q, p);
        let earlier: Vec<&TExpr> = q.wheres.iter().collect();
        self.repeated_conditions(&earlier, p);
    }

    /// `self_assignment`: field `i` of an update record sets its column to itself.
    pub(super) fn lint_self_assignment(&mut self, fields: &[(crate::ast::Ident, Expr)], i: usize, col: &str) {
        let (name, value) = &fields[i];
        let at = name.span.start..value.span.end;
        let mut d = Diagnostic::lint(Lint::SelfAssignment, format!("`{col}` is set to itself")).primary(at, "changes nothing");
        // remove the field with its comma
        let remove = if i + 1 < fields.len() {
            Some(name.span.start..fields[i + 1].0.span.start)
        }
        else if i > 0 {
            Some(fields[i - 1].1.span.end..value.span.end)
        }
        else {
            None
        };
        d = match remove {
            // an `update of (col)` trigger still sees the column as set: the fix may change that
            Some(sp) => d.suggest("remove it", sp, "", Applicability::MaybeIncorrect),
            None => d.note("it is the only column the update sets, so the update changes nothing"),
        };
        self.emit(d);
    }

    /// `redundant_query`: a part of a filter (joined with `&&`, or in another `.where`) that is
    /// the same as an earlier part.
    pub(super) fn repeated_conditions(&mut self, earlier: &[&TExpr], p: &TExpr) {
        fn conjuncts<'e>(e: &'e TExpr, out: &mut Vec<&'e TExpr>) {
            match &e.kind {
                TKind::Binary { op: BinOp::And, lhs, rhs } => {
                    conjuncts(lhs, out);
                    conjuncts(rhs, out);
                }
                _ => out.push(e),
            }
        }
        let mut seen: Vec<&TExpr> = Vec::new();
        for e in earlier {
            conjuncts(e, &mut seen);
        }
        let mut mine = Vec::new();
        conjuncts(p, &mut mine);
        for c in mine {
            if let Some(first) = seen.iter().find(|s| s.same(c)) {
                let mut d = Diagnostic::lint(Lint::RedundantQuery, "this condition is already part of the filter").primary(c.span.clone(), "the same condition again");
                if first.span != c.span {
                    d = d.secondary(first.span.clone(), "first here");
                }
                self.emit(d.note("rows that pass the first test pass this one too"));
            }
            else {
                seen.push(c);
            }
        }
    }

    /// The name of the method in a call span `.name(…)`, if it is written right after the dot.
    fn method_name(&self, call: &Span, name: &str) -> Option<Span> {
        let sp = call.start + 1..call.start + 1 + name.len();
        (self.text(&sp) == name).then_some(sp)
    }

    /// A filter that drops the rows an outer join added: the join is an inner join.
    fn null_rejecting_filters(&mut self, q: &QState, p: &TExpr) {
        for c in crate::optimizer::conjuncts(p) {
            let Some((alias, col)) = null_rejected(c) else { continue };
            let Some(i) = q.sources.iter().position(|s| s.nullable && s.alias == alias) else { continue };
            // the join that made `alias` optional: its own left/full join, or a later right/full one
            let made = q.joins.iter().enumerate().find(|(j, (kind, _, _))| match kind {
                JoinKind::Left => j + 1 == i,
                JoinKind::Right => j + 1 > i,
                JoinKind::Full => j + 1 >= i,
                _ => false,
            });
            let Some((_, (kind, _, span))) = made else { continue };
            let name = &q.sources[i].name;
            let inner = if *kind == JoinKind::Full { "a one-sided outer join" } else { "an inner join" };
            let mut d = Diagnostic::lint(Lint::UselessOuterJoin, format!("this filter drops every row where `{name}` has no match"))
                .primary(c.span.clone(), format!("`{name}.{col}` must not be NULL"))
                .secondary(span.clone(), "these rows are added by this outer join")
                .note(format!("so the outer join is {inner}"));
            let verb = match kind {
                JoinKind::Left => Some("left_join"),
                JoinKind::Right => Some("right_join"),
                _ => None,
            };
            // the columns become non-nullable, so code that handles their NULLs must follow
            d = match verb.and_then(|v| self.method_name(span, v)) {
                Some(at) => d.suggest("use `.join(...)`, which says so and makes the columns non-nullable", at, "join", Applicability::MaybeIncorrect),
                None => d.help("use `.join(...)`, which says so and makes the columns non-nullable"),
            };
            self.emit(d.help("or, to keep the rows without a match, test for NULL with `.is_null()`"));
        }
    }

    /// An outer join whose condition is a NOT NULL foreign key: every row has a match, so it adds
    /// no row (as long as the foreign key holds).
    pub(super) fn lint_outer_join(&mut self, q: &QState, kind: JoinKind, new: &Source, on: &TExpr, call: &Span) {
        let conj = crate::optimizer::conjuncts(on);
        let pairs: Vec<(ColRef, ColRef)> = conj
            .iter()
            .filter_map(|c| match &c.kind {
                TKind::Binary { op: BinOp::Eq, lhs, rhs } => match (&lhs.unguarded().kind, &rhs.unguarded().kind) {
                    (TKind::Column { table: a, name: x }, TKind::Column { table: b, name: y }) => Some(((a.as_str(), x.as_str()), (b.as_str(), y.as_str()))),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        if pairs.len() != conj.len() {
            return;
        }
        // every row of `s` has a match in `t`
        let matched = |s: &Source, t: &Source| -> Option<String> {
            if s.nullable {
                return None;
            }
            foreign_keys(&s.table, &t.table).into_iter().find_map(|(own, target)| {
                let joined = own.len() == pairs.len()
                    && own.iter().zip(&target).all(|(a, b)| pairs.iter().any(|(x, y)| (*x == (s.alias.as_str(), a.as_str()) && *y == (t.alias.as_str(), b.as_str())) || (*y == (s.alias.as_str(), a.as_str()) && *x == (t.alias.as_str(), b.as_str()))));
                let not_null = own.iter().all(|a| s.table.column(a).is_some_and(|c| !c.ty.nullable));
                (joined && not_null).then(|| format!("`{}.{}` is NOT NULL and references `{}.{}`", s.table.name, own.join(", "), t.table.name, target.join(", ")))
            })
        };
        let found = match kind {
            JoinKind::Left => q.sources.iter().find_map(|s| matched(s, new).map(|why| (why, &s.name, &new.name))),
            JoinKind::Right if q.sources.len() == 1 => matched(new, &q.sources[0]).map(|why| (why, &new.name, &q.sources[0].name)),
            _ => None,
        };
        if let Some((why, from, to)) = found {
            let verb = if kind == JoinKind::Left { "left_join" } else { "right_join" };
            let d = Diagnostic::lint(Lint::UselessOuterJoin, format!("every `{from}` row has a matching `{to}`, so this `.{verb}(...)` adds no row"))
                .primary(call.clone(), "same rows as `.join(...)`")
                .note(why)
                .note("this holds while the foreign key holds; SQLite enforces foreign keys only with `PRAGMA foreign_keys = ON`");
            let msg = format!("use `.join(...)`: the columns of `{to}` are then not nullable");
            self.emit(match self.method_name(call, verb) {
                Some(at) => d.suggest(msg, at, "join", Applicability::MaybeIncorrect),
                None => d.help(msg),
            });
        }
    }

    /// Joined tables that nothing reads outside their own join condition.
    /// `spans`: each join's call and the joined table's name as written.
    pub(super) fn lint_unused_joins(&mut self, sel: &Select, spans: &[(Span, String)]) {
        // a grouped or aggregating query may join to count the matches (`count()` reads no column)
        if !sel.compound.is_empty() || !sel.group_by.is_empty() || sel.cols.iter().any(|c| c.expr.has_agg() || c.expr.has_window()) || sel.having.iter().any(TExpr::has_agg) {
            return;
        }
        for (j, join) in sel.joins.iter().enumerate() {
            // the join with the `let rec` itself is the recursion, whatever reads it
            if join.kind == JoinKind::Cross || self.rec_step.as_deref() == Some(join.source.table.as_str()) {
                continue;
            }
            let alias = join.source.alias.as_str();
            let mentions = |e: &TExpr| crate::optimizer::mentions(e, alias);
            let used = sel.cols.iter().any(|c| mentions(&c.expr))
                || sel.wheres.iter().any(mentions)
                || sel.group_by.iter().any(mentions)
                || sel.having.iter().any(mentions)
                || sel.order.iter().any(|k| mentions(&k.expr))
                || sel.joins.iter().enumerate().any(|(k, o)| k != j && o.on.as_ref().is_some_and(mentions));
            if used {
                continue;
            }
            let Some((span, name)) = spans.get(j) else { continue };
            let what = match join.kind {
                JoinKind::Left => "a left join keeps every row; it only repeats the rows with several matches",
                JoinKind::Inner => "it only drops the rows without a match, and repeats the rows with several",
                _ => "it only adds the rows without a match, with every column NULL",
            };
            self.emit(
                Diagnostic::lint(Lint::UnusedJoin, format!("nothing reads `{name}`"))
                    .primary(span.clone(), "joined here, but no column of it is used")
                    .note(what)
                    .suggest("remove the join (and its parameter in the lambdas after it)", span.clone(), "", Applicability::MaybeIncorrect)
                    .help("to keep only the rows that have a match, use `.where(x => T.where(...).exists())`"),
            );
        }
    }

    /// Columns of `let`s that no statement reads (`unused_let_column`). Judged after every
    /// statement is checked, since a `let` can be used by several.
    pub(super) fn lint_let_columns(&mut self, stmts: &[Stmt], items: &[Item]) {
        // one entry per `let` definition (keyed by where its columns are written)
        let mut lets: Vec<LetColumns> = Vec::new();
        for s in stmts {
            // a view's `let`s are inside its definition
            let (ctes, main) = match &s.kind {
                crate::ir::StmtKind::Ddl(crate::ir::Ddl::CreateView { ctes, select, .. }) => (ctes, Some(&**select)),
                _ => (&s.ctes, None),
            };
            for (i, c) in ctes.iter().enumerate() {
                // a record argument's columns are its type's
                if c.name.contains('(') || c.select.cols.is_empty() {
                    continue;
                }
                let unused = match main {
                    Some(sel) => crate::optimizer::unused_columns_of(ctes, sel, i),
                    None => crate::optimizer::unused_cte_columns(s, i),
                };
                let key = c.select.cols[0].expr.span.clone();
                let base = c.name.split('#').next().unwrap_or(&c.name).to_string();
                let pos = match lets.iter().position(|l| l.0 == key) {
                    Some(p) => p,
                    None => {
                        // a `let` inside a fn follows the fn's attributes
                        let item = self.ctes.get(&base).map(|e| e.index).filter(|i| *i < items.len()).unwrap_or(s.item);
                        lets.push((key, base, item, c.select.cols.iter().map(|o| (o.name.clone(), o.expr.span.clone(), false)).collect()));
                        lets.len() - 1
                    }
                };
                for (k, col) in lets[pos].3.iter_mut().enumerate() {
                    col.2 |= unused.as_ref().is_none_or(|u| !u.contains(&k));
                }
            }
        }
        for (_, name, item, cols) in lets {
            // a `use`d file is a library: the importing file cannot change it
            if items.get(item).is_some_and(|it| it.imported) {
                continue;
            }
            // only its rows are used (a count, `.exists()`): one column must stay
            let unused: Vec<&(String, Span, bool)> = cols.iter().filter(|c| !c.2).collect();
            let unused = if unused.len() == cols.len() { &unused[1..] } else { &unused[..] };
            if unused.is_empty() {
                continue;
            }
            let names = unused.iter().map(|c| format!("`{}`", c.0)).collect::<Vec<_>>().join(", ");
            let what = match name.strip_suffix(":join") {
                Some(_) => "the joined query".to_string(),
                None => format!("`let {name}`"),
            };
            let mut d = Diagnostic::lint(Lint::UnusedLetColumn, format!("{what} computes columns that nothing reads: {names}"));
            let mut spans: Vec<&Span> = unused.iter().map(|c| &c.1).collect();
            spans.dedup();
            for (k, sp) in spans.into_iter().enumerate() {
                d = if k == 0 { d.primary(sp.clone(), "never read") } else { d.secondary(sp.clone(), "never read") };
            }
            d = d.help("select only the columns that are used (with `-O2` the unused ones are dropped from the SQL)");
            d.item = Some(item);
            self.emit(d);
        }
    }

    /// `.where(...)` after grouping, and join conditions: the whole condition counts too.
    pub(super) fn lint_condition(&mut self, p: &TExpr) {
        let mut parts = Vec::new();
        constant_parts(p, true, &mut parts);
        self.report_constant_parts(parts);
    }

    fn report_constant_parts(&mut self, parts: Vec<(&TExpr, bool)>) {
        for (e, b) in parts {
            // a constant that came from a name (a template parameter, an alias) is right for other
            // arguments: `fn f(all: bool) = q.where(all || …)` called with `false`
            if self.built_from_name(e) {
                continue;
            }
            let d = if b {
                Diagnostic::lint(Lint::Tautology, "this condition is always true").primary(e.span.clone(), "true for every row").help("remove it")
            }
            else {
                Diagnostic::lint(Lint::Contradiction, "this condition is never true").primary(e.span.clone(), "false for every row").help("remove it, or fix the condition")
            };
            self.emit(d);
        }
    }

    /// Whether a value is (built from) a name written in the code: its leaves' source text is an
    /// identifier other than `true` / `false`.
    fn built_from_name(&self, e: &TExpr) -> bool {
        let kids = e.children();
        if kids.is_empty() {
            let t = self.text(&e.span);
            return t.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && t.chars().all(|c| c.is_alphanumeric() || c == '_') && t != "true" && t != "false";
        }
        kids.iter().any(|k| self.built_from_name(k))
    }

    /// Comparisons (in the positions where a filter can use an index) whose column is wrapped in
    /// a computation, on a column an index starts with.
    fn hidden_indexes<'e>(sources: &[Source], e: &'e TExpr, out: &mut Vec<(&'e TExpr, String, String)>) {
        let mut check = |x: &'e TExpr, op: Option<BinOp>, other: Option<&TExpr>| {
            if searched_column(x, op, other).is_some() {
                return;
            }
            // a computation on one column, which could be moved to the other side; with several
            // columns (or a subquery) there is no comparison on a bare column to write instead
            if x.has_subquery() || matches!(x.kind, TKind::Raw { .. }) {
                return;
            }
            let mut cols: Vec<(&str, &str)> = Vec::new();
            let mut stack = vec![x];
            while let Some(y) = stack.pop() {
                if let TKind::Column { table, name } = &y.kind
                    && !cols.contains(&(table.as_str(), name.as_str()))
                {
                    cols.push((table, name));
                }
                stack.extend(y.children());
            }
            if let [(table, name)] = cols[..]
                && let Some(s) = source_of(sources, table)
                && leads_index(&s.table, name)
                && other.is_none_or(|o| !crate::optimizer::mentions(o, table))
            {
                out.push((x, s.table.name.clone(), name.to_string()));
            }
        };
        match &e.kind {
            TKind::Binary { op: BinOp::And | BinOp::Or, lhs, rhs } => {
                Self::hidden_indexes(sources, lhs, out);
                Self::hidden_indexes(sources, rhs, out);
            }
            TKind::Binary { op, lhs, rhs } if op.is_comparison() && *op != BinOp::Neq => {
                check(lhs, Some(*op), Some(rhs));
                check(rhs, Some(op.flipped()), Some(lhs));
            }
            TKind::IsNull { expr, negated: false } | TKind::InList { expr, .. } | TKind::Between { expr, .. } => check(expr, None, None),
            _ => {}
        }
    }

    /// Matching that cannot use the index on its column. (On a column without an index nothing
    /// is lost; reading a large table in full is `unindexed_filter`.)
    fn leading_wildcards(&mut self, sources: &[Source], e: &TExpr) {
        let indexed = |x: &TExpr| match &x.unguarded().kind {
            TKind::Column { table, name } => source_of(sources, table).is_some_and(|s| leads_index(&s.table, name)),
            _ => false,
        };
        let mut stack = vec![e];
        while let Some(x) = stack.pop() {
            let found = match &x.kind {
                TKind::StrMatch { kind: kind @ (StrMatch::Contains | StrMatch::EndsWith), expr, .. } if indexed(expr) => {
                    Some(if *kind == StrMatch::Contains { "`.contains(...)` matches anywhere in the text" } else { "`.ends_with(...)` matches at the end of the text" })
                }
                TKind::Like { expr, pattern } if pattern.starts_with(['%', '_']) && indexed(expr) => Some("the pattern starts with a wildcard"),
                _ => None,
            };
            if let Some(what) = found {
                self.emit(
                    Diagnostic::lint(Lint::LeadingWildcard, format!("{what}, so no index can be used"))
                        .primary(x.span.clone(), "every row is read and tested")
                        .help("on a large table, search words with an FTS5 table; on a small one, `#allow(leading_wildcard, \"<why>\")`"),
                );
            }
            stack.extend(x.children());
        }
    }

    /// `.order_by(...)` without a limit in a query whose order is not kept (`what`: e.g. "a `let`").
    pub(super) fn lint_ignored_order(&mut self, q: &QState, what: &str) {
        if let Some((_, span)) = &q.order
            && q.limit.is_none()
            && q.first.is_none()
        {
            self.emit(
                Diagnostic::lint(Lint::OrderByInSubquery, format!("the order of {what} is not kept"))
                    .primary(span.clone(), "this ordering has no effect")
                    .note("SQL does not keep the order of rows read from a subquery or a CTE; order the query that returns the rows")
                    .suggest("remove it", span.clone(), "", Applicability::MachineApplicable),
            );
        }
    }

    /// `.limit(...)` / `.first()` without `.order_by(...)`, on a query that can have several rows.
    pub(super) fn lint_implicit_order(&mut self, at: Option<Span>, first: bool, sel: &Select) {
        let Some(at) = at else { return };
        if !sel.order.is_empty() {
            return;
        }
        let mut unlimited = sel.clone();
        unlimited.limit = None;
        unlimited.offset = None;
        unlimited.one = false;
        if !matches!(value_rows(&unlimited), ValueRows::Many) {
            return;
        }
        let m = if first { "`.first()`" } else { "`.limit(...)`" };
        self.emit(
            Diagnostic::lint(Lint::ImplicitOrder, format!("{m} without `.order_by(...)` picks arbitrary rows"))
                .primary(at, "which rows is not defined")
                .help("order the query first, e.g. `.order_by(.Id)`"),
        );
    }

    pub(super) fn lint_distinct(&mut self, q: &QState, call: &Span) {
        if q.sources.len() > 1 {
            self.emit(
                Diagnostic::lint(Lint::DistinctAfterJoin, "`.distinct()` on a joined query")
                    .primary(call.clone(), "removes the duplicates the join produced")
                    .note("duplicates after a join often mean the join matches more rows than intended")
                    .help("check the join condition; to test whether a match exists, use `.exists()`"),
            );
        }
    }

    pub(super) fn lint_offset(&mut self, n: &TExpr, call: &Span) {
        if let TKind::Int(v) = n.kind
            && v > LARGE_OFFSET
        {
            self.emit(
                Diagnostic::lint(Lint::LargeOffset, format!("`.offset({v})` reads and discards {v} rows"))
                    .primary(call.clone(), "every skipped row is still read")
                    .help("page by key instead: `.where(.Id > last_id).order_by(.Id).limit(n)`"),
            );
        }
    }

    /// A join on columns that no index starts with, on either side.
    pub(super) fn lint_join_keys(&mut self, db: &str, sources: &[Source], new: &Source, on: &TExpr, call: &Span) {
        for c in crate::optimizer::conjuncts(on) {
            let TKind::Binary { op: BinOp::Eq, lhs, rhs } = &c.kind else { continue };
            let col = |e: &TExpr| match &e.unguarded().kind {
                TKind::Column { table, name } => Some((table.clone(), name.clone())),
                _ => None,
            };
            let (Some((ta, ca)), Some((tb, cb))) = (col(lhs), col(rhs)) else { continue };
            let find = |alias: &str| if alias == new.alias { Some(new) } else { source_of(sources, alias) };
            let (Some(sa), Some(sb)) = (find(&ta), find(&tb)) else { continue };
            // SQLite builds a temporary index for a `let` or a view
            let real = |s: &Source| !s.table.is_view && !s.table.is_cte;
            if sa.alias == sb.alias || !real(sa) || !real(sb) || leads_index(&sa.table, &ca) || leads_index(&sb.table, &cb) {
                continue;
            }
            // judged on large tables only, like `unindexed_filter`
            let diag = Diagnostic::lint(Lint::UnindexedJoin, format!("no index on `{}.{ca}` or `{}.{cb}`", sa.table.name, sb.table.name))
                .primary(call.clone(), "each row is matched by reading the other table")
                .help(format!("add an index on the join key, e.g. `{}.add_index(.{cb})!;`", sb.name));
            self.pending_size.push(SizeLint { db: db.to_string(), table: new.table.name.clone(), diag });
        }
    }

    /// The lints that need the table's size: a filter no index helps, and reading a whole large
    /// table without a limit. Only real tables are judged.
    pub(super) fn size_lints(&mut self, q: &QState) {
        let main = &q.sources[0];
        if main.table.is_view || main.table.is_cte {
            return;
        }
        let reads = q.dml.is_none() || matches!(q.dml, Some((super::query::Dml::Update(_) | super::query::Dml::Delete, _)));
        // a condition that compares columns of two tables (`x.n > e.capacity`) is checked on
        // each joined row whatever the indexes: the lint is about filters an index could serve
        let one_table = q.wheres.iter().flat_map(|w| crate::optimizer::conjuncts(w)).any(|c| {
            let mut aliases = Vec::new();
            column_aliases(c, &mut aliases);
            aliases.len() == 1
        });
        if reads
            && let Some(at) = q.first_where.clone()
            && !q.wheres.is_empty()
            && one_table
            && !q.wheres.iter().any(|w| uses_index(&q.sources, w))
        {
            let diag = Diagnostic::lint(Lint::UnindexedFilter, format!("no index helps this filter, so every row of `{}` is read", main.table.name))
                .primary(at, "SQLite cannot search an index for this filter")
                .help("add an index on a filtered column (`.add_index(.Col)`), or filter on an indexed one");
            self.pending_size.push(SizeLint { db: q.db.clone(), table: main.table.name.clone(), diag });
        }
        if q.dml.is_none()
            && let Some(at) = q.all_rows.clone()
            && q.limit.is_none()
            && q.first.is_none()
            && q.group.is_none()
            && !q.select_has_agg()
        {
            let diag = Diagnostic::lint(Lint::SelectWithoutLimit, format!("this reads every row of `{}`, with no limit", main.table.name))
                .primary(at, "every row")
                .help("add `.limit(n)`, or page through the rows by key");
            self.pending_size.push(SizeLint { db: q.db.clone(), table: main.table.name.clone(), diag });
        }
    }

    /// `f64` for something named like money.
    /// `ty`: where the type `f64` is written, when it can simply be changed.
    pub(super) fn lint_float_money(&mut self, name: &str, span: Span, what: &str, ty: Option<Span>) {
        if money_name(name) {
            let d = Diagnostic::lint(Lint::FloatMoney, format!("`{name}` looks like money, but {what} `f64`")).primary(span, "binary floating point cannot represent most cents exactly");
            self.emit(match ty {
                Some(t) => d.suggest("use `Decimal`", t, "Decimal", Applicability::MaybeIncorrect),
                None => d.help("use `Decimal`"),
            });
        }
    }

    /// `f64(.Col)` of a column named like money.
    pub(super) fn lint_money_cast(&mut self, cast: &TExpr) {
        if let TKind::Cast { expr, to: Base::F64 } = &cast.kind
            && let TKind::Column { name, .. } = &expr.unguarded().kind
        {
            self.lint_float_money(name, cast.span.clone(), "it is converted to", None);
        }
    }

    // ----- named arguments --------------------------------------------------------------------

    /// `name: value` arguments are for calls of fns (`fns`: the file's fn names) and `.over(...)`.
    /// Anywhere else they are an error (E0308), reported on the code as written.
    pub(super) fn named_args(&mut self, item: &'p Item, fns: &std::collections::HashSet<&str>) {
        let mut stack: Vec<&'p Expr> = Vec::new();
        match &item.kind {
            ItemKind::Fire { expr, .. } | ItemKind::Bare { expr } | ItemKind::Let { value: expr, .. } | ItemKind::Alias { value: expr, .. } => stack.push(expr),
            ItemKind::Fn(def) => {
                stack.extend(def.locals.iter().map(|l| &l.value));
                stack.push(&def.body);
            }
            ItemKind::Tx { stmts, .. } => stack.extend(stmts.iter().map(|(e, _)| e)),
            _ => {}
        }
        while let Some(e) = stack.pop() {
            let (what, args): (Option<String>, &[crate::ast::Arg]) = match &e.kind {
                ExprKind::Method { name, args, .. } if name.name != "over" && name.name != "add_index" => (Some(format!("`.{}(...)`", name.name)), args),
                ExprKind::Call { name, args } if !fns.contains(name.name.as_str()) => (Some(format!("`{}(...)`", name.name)), args),
                ExprKind::Raw { args, .. } => (Some("`raw<T>(...)`".to_string()), args),
                _ => (None, &[]),
            };
            if let Some(what) = what {
                for n in args.iter().filter_map(|a| a.name.as_ref()) {
                    self.emit(
                        Diagnostic::error("E0308", format!("{what} takes no named arguments"))
                            .primary(n.span.clone(), format!("`{}:` here", n.name))
                            .note("named arguments are for calls of your own fns and for `.over(partition_by: …, order_by: …)`")
                            .help("pass the value by position"),
                    );
                }
            }
            stack.extend(expr_children(e));
        }
    }

    // ----- syntax lints (pedantic) ------------------------------------------------------------

    /// `long_chain`, `mixed_logic`, `magic_number` and `unused_parens`, judged on the code as written.
    pub(super) fn syntax_lints(&mut self, item: &'p Item) {
        // parentheses: every expression of the item, aliases too
        let mut all: Vec<&'p Expr> = Vec::new();
        match &item.kind {
            ItemKind::Fire { expr, .. } | ItemKind::Bare { expr } | ItemKind::Let { value: expr, .. } | ItemKind::Alias { value: expr, .. } => all.push(expr),
            ItemKind::Fn(def) => {
                all.extend(def.locals.iter().map(|l| &l.value));
                all.push(&def.body);
            }
            ItemKind::Tx { stmts, .. } => all.extend(stmts.iter().map(|(e, _)| e)),
            _ => {}
        }
        for r in all {
            self.parens(r, Place::Whole);
        }
        let mut roots: Vec<&'p Expr> = Vec::new();
        match &item.kind {
            ItemKind::Fire { expr, .. } | ItemKind::Bare { expr } | ItemKind::Let { value: expr, .. } => roots.push(expr),
            ItemKind::Fn(def) => {
                roots.extend(def.locals.iter().filter(|l| l.is_let).map(|l| &l.value));
                roots.push(&def.body);
            }
            ItemKind::Tx { stmts, .. } => roots.extend(stmts.iter().map(|(e, _)| e)),
            // an alias is where a magic number should go
            _ => {}
        }
        for r in roots {
            self.walk_syntax(r, false, true);
        }
    }

    /// `unused_parens`: parentheses that group nothing where they are.
    fn parens(&mut self, e: &'p Expr, place: Place) {
        if let ExprKind::Paren(inner) = &e.kind {
            // the expression inside every pair of parentheses
            let mut core: &Expr = inner;
            while let ExprKind::Paren(x) = &core.kind {
                core = x;
            }
            let doubled = !std::ptr::eq(core, &**inner);
            let needed = !doubled && !atomic(core) && place != Place::Whole;
            if !needed {
                let what = if doubled { "doubled parentheses" } else if place == Place::Whole { "parentheses around a whole expression" } else { "parentheses around a single value" };
                self.emit(
                    Diagnostic::lint(Lint::UnusedParens, format!("unnecessary {what}"))
                        .primary(e.span.clone(), "these parentheses group nothing")
                        .suggest("remove them", e.span.clone(), self.text(&core.span).to_string(), Applicability::MachineApplicable),
                );
            }
            // what is inside is judged where the parentheses stood
            return self.parens(core, if needed { Place::Whole } else { place });
        }
        match &e.kind {
            ExprKind::Method { recv, args, .. } => {
                self.parens(recv, Place::Receiver);
                for a in args {
                    // `(x ?? "") as name`: the parentheses show what the name is for
                    self.parens(&a.expr, if a.alias.is_some() { Place::Operand } else { Place::Whole });
                }
            }
            ExprKind::Call { args, .. } | ExprKind::Tuple(args) => {
                for a in args {
                    self.parens(&a.expr, if a.alias.is_some() { Place::Operand } else { Place::Whole });
                }
            }
            ExprKind::Member { recv, .. } => self.parens(recv, Place::Receiver),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.parens(lhs, Place::Operand);
                self.parens(rhs, Place::Operand);
            }
            ExprKind::Unary { expr, .. } => self.parens(expr, Place::Operand),
            ExprKind::AddColumn { recv, col, .. } => {
                self.parens(recv, Place::Receiver);
                for x in col.default.iter().chain(col.attrs.iter().flat_map(|a| a.args.iter())) {
                    self.parens(x, Place::Whole);
                }
            }
            _ => {
                for c in expr_children(e) {
                    self.parens(c, Place::Whole);
                }
            }
        }
    }

    fn walk_syntax(&mut self, e: &'p Expr, in_where: bool, chain_top: bool) {
        match &e.kind {
            ExprKind::Method { recv, name, args, .. } => {
                if chain_top {
                    let mut n = 0;
                    let mut x = e;
                    loop {
                        match &x.kind {
                            ExprKind::Method { recv, .. } => {
                                n += 1;
                                x = recv;
                            }
                            ExprKind::Member { recv, .. } => x = recv,
                            _ => break,
                        }
                    }
                    if n > LONG_CHAIN {
                        self.emit(
                            Diagnostic::lint(Lint::LongChain, format!("a chain of {n} method calls"))
                                .primary(e.span.clone(), format!("more than {LONG_CHAIN} calls"))
                                .help("name a part of it with `let` or `alias`"),
                        );
                    }
                }
                self.walk_syntax(recv, in_where, false);
                let filter = name.name == "where";
                for a in args {
                    self.walk_syntax(&a.expr, in_where || filter, true);
                }
            }
            ExprKind::Binary { op: op @ (BinOp::And | BinOp::Or), lhs, rhs } => {
                let other = if *op == BinOp::And { BinOp::Or } else { BinOp::And };
                let mixed = |x: &Expr| matches!(&x.kind, ExprKind::Binary { op, .. } if *op == other);
                if mixed(lhs) || mixed(rhs) {
                    let mut d = Diagnostic::lint(Lint::MixedLogic, "`&&` and `||` mixed without parentheses").primary(e.span.clone(), "`&&` binds tighter than `||` here");
                    // parentheses around what already binds tighter keep the meaning
                    for x in [lhs, rhs].into_iter().filter(|x| mixed(x)) {
                        d = d.suggest("add parentheses to show the grouping", x.span.clone(), format!("({})", self.text(&x.span)), Applicability::MachineApplicable);
                    }
                    self.emit(d);
                }
                self.walk_syntax(lhs, in_where, true);
                self.walk_syntax(rhs, in_where, true);
            }
            ExprKind::Number(text) if in_where => {
                let digits: String = text.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '_').filter(|c| *c != '_').collect();
                if !digits.parse::<f64>().is_ok_and(|v| v == 0.0 || v == 1.0) {
                    self.emit(
                        Diagnostic::lint(Lint::MagicNumber, format!("magic number `{text}` in a filter"))
                            .primary(e.span.clone(), "what does this number mean?")
                            .help("name it: `alias long_track = .Milliseconds > 300000;`"),
                    );
                }
            }
            _ => {
                for c in expr_children(e) {
                    self.walk_syntax(c, in_where, true);
                }
            }
        }
    }
}

/// The aliases of the tables whose columns `e` reads (not inside subqueries), each once.
fn column_aliases(e: &TExpr, out: &mut Vec<String>) {
    if let TKind::Column { table, .. } = &e.kind {
        if !out.contains(table) {
            out.push(table.clone());
        }
        return;
    }
    for c in e.children() {
        column_aliases(c, out);
    }
}

/// The direct subexpressions of `e` (method receivers and arguments included).
pub(super) fn expr_children(e: &Expr) -> Vec<&Expr> {
    match &e.kind {
        ExprKind::Member { recv, .. } => vec![recv],
        ExprKind::Method { recv, args, .. } => std::iter::once(&**recv).chain(args.iter().map(|a| &a.expr)).collect(),
        ExprKind::Call { args, .. } | ExprKind::Raw { args, .. } => args.iter().map(|a| &a.expr).collect(),
        ExprKind::Tuple(args) => args.iter().map(|a| &a.expr).collect(),
        ExprKind::Unary { expr, .. } | ExprKind::Paren(expr) => vec![expr],
        ExprKind::Binary { lhs, rhs, .. } => vec![lhs, rhs],
        ExprKind::List(items) => items.iter().collect(),
        ExprKind::Lambda { body, .. } => vec![body],
        ExprKind::Record(fields) => fields.iter().map(|(_, v)| v).collect(),
        ExprKind::If { branches, otherwise } => branches.iter().flat_map(|(c, v)| [c, v]).chain(std::iter::once(&**otherwise)).collect(),
        ExprKind::Match { scrutinee, arms } => std::iter::once(&**scrutinee).chain(arms.iter().map(|(_, v)| v)).collect(),
        ExprKind::AddColumn { recv, col, .. } => std::iter::once(&**recv).chain(col.default.iter()).chain(col.attrs.iter().flat_map(|a| a.args.iter())).collect(),
        ExprKind::CreateTrigger(t) => t.when.iter().map(|(_, w)| w).chain(t.body.iter().map(|(e, _)| e)).collect(),
        ExprKind::TriggerIf { cond, then, otherwise } => std::iter::once(&**cond).chain(then.iter().chain(otherwise).map(|(e, _)| e)).collect(),
        ExprKind::CreateTable(t) => t.columns.iter().flat_map(|c| c.default.iter().chain(c.attrs.iter().flat_map(|a| a.args.iter()))).chain(t.attrs.iter().flat_map(|a| a.args.iter())).collect(),
        _ => Vec::new(),
    }
}

/// Where an expression stands, for `unused_parens`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A whole argument, value, condition, branch or lambda body: parentheses never group here.
    Whole,
    /// An operand of an operator: parentheses may set the grouping.
    Operand,
    /// What a method is called on: `(a + b).abs()`.
    Receiver,
}

/// An expression that parentheses never change: a name, column, literal, call or chain.
fn atomic(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Number(_)
            | ExprKind::Str(_)
            | ExprKind::Date(_)
            | ExprKind::Time(_)
            | ExprKind::DateTime(_)
            | ExprKind::Uuid(_)
            | ExprKind::Bytes(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Column(_)
            | ExprKind::Name(_)
            | ExprKind::Member { .. }
            | ExprKind::Method { .. }
            | ExprKind::Call { .. }
            | ExprKind::List(_)
            | ExprKind::Record(_)
            | ExprKind::Raw { .. }
    )
}
