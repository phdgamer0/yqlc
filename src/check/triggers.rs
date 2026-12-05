//! `let trigger name = Db.T.after_insert().when(…).run(…)!;` and `name.drop()!;` (docs/SPEC.md §28).
use super::{AggCtx, Checker, Row, Source, Val, nonnull_facts, texpr};
use crate::ast::{BinOp, CreateTrigger, Expr, ExprKind, Ident, TriggerEvent, TriggerTiming, UnOp};
use crate::diag::{Diagnostic, Span, did_you_mean};
use crate::ir::{Ddl, InsertSource, StmtKind, TExpr, TKind, TriggerSpec, TriggerStmt};
use crate::schema::Table;
use std::rc::Rc;
use crate::types::{Dialect, Ty};

/// The SQL names of the row before and after the write that fires a trigger.
const OLD: &str = "OLD";
const NEW: &str = "NEW";

impl<'p> Checker<'p, '_> {
    /// The database of a trigger: `Music` in `Music.Track.after_insert()`, or the database whose
    /// view a bare name is (`live_tracks.instead_of_delete()`).
    fn trigger_db(&mut self, db: Option<&'p Expr>, target: &Ident) -> Option<String> {
        if let Some(db) = db {
            return match self.expr(db, None) {
                Val::Db(db) => Some(db),
                Val::Error => None,
                _ => {
                    self.emit(Diagnostic::error("E0312", "a trigger is on a table of a database").primary(db.span.clone(), "not a database").help(format!("write `Music.{}.after_insert()`", target.name)));
                    None
                }
            };
        }
        let dbs: Vec<String> = self.db_order.iter().filter(|d| self.dbs[*d].index < self.visible && self.dbs[*d].tables.as_ref().is_some_and(|m| m.get(&target.name).is_some_and(|t| t.is_view))).cloned().collect();
        match dbs.as_slice() {
            [d] => {
                self.dbs[d].used.set(true);
                Some(d.clone())
            }
            [] if self.poisoned.contains(&target.name) => {
                // a `let view` of this name failed, which was reported there
                self.poisoned_use = true;
                None
            }
            [] => {
                self.emit(
                    Diagnostic::error("E0201", format!("there is no view `{}`", target.name))
                        .primary(target.span.clone(), "not a view")
                        .help(format!("a trigger on a table names its database: `Music.{}.after_insert()`", target.name)),
                );
                None
            }
            _ => {
                self.emit(Diagnostic::error("E0203", format!("`{}` is a view of several databases", target.name)).primary(target.span.clone(), "ambiguous").help(format!("write `{}.{}`", dbs[0], target.name)));
                None
            }
        }
    }

    /// Every trigger of the database's model: (table, trigger name).
    fn model_triggers(&self, db: &str) -> Vec<(String, String)> {
        let Some(tables) = self.dbs.get(db).and_then(|e| e.tables.as_ref()) else { return Vec::new() };
        let mut out: Vec<(String, String)> = tables.values().flat_map(|t| t.triggers.iter().map(|g| (t.name.clone(), g.name.clone()))).collect();
        out.sort();
        out
    }

    /// `let trigger name = Target.<timing>_<event>(cols).when(rows => cond).run(rows => { … })!;`
    pub(super) fn create_trigger(&mut self, ct: &'p CreateTrigger) -> Option<(String, StmtKind, bool)> {
        let db = self.trigger_db(ct.db.as_ref(), &ct.target)?;
        if !self.ddl_allowed(&ct.head_span) {
            return None;
        }
        let mut ok = true;
        let name = &ct.name.name;
        // trigger names are unique among the triggers of the database, ignoring letter case
        if let Some((on, existing)) = self.model_triggers(&db).into_iter().find(|(_, g)| g.eq_ignore_ascii_case(name)) {
            self.emit(
                Diagnostic::error("E0346", format!("`{db}` already has a trigger named `{existing}`"))
                    .primary(ct.name.span.clone(), "this name is taken")
                    .note(format!("it is on `{on}`; trigger names ignore letter case"))
                    .help(format!("choose another name, or remove the other one first: `{existing}.drop()!;`")),
            );
            ok = false;
        }
        if name.to_ascii_lowercase().starts_with("sqlite_") {
            self.emit(Diagnostic::error("E0347", "names starting with `sqlite_` are reserved").primary(ct.name.span.clone(), "reserved by SQLite"));
            ok = false;
        }
        let target = self.trigger_target(&db, &ct.target)?;
        let instead = ct.timing == TriggerTiming::InsteadOf;
        if target.temp_view {
            self.emit(
                Diagnostic::error("E0358", format!("`{}` is a `let temp` view", target.name))
                    .primary(ct.target.span.clone(), "exists only on the script's connection")
                    .note("a trigger on it would be temporary too, and no exported fn could rely on it")
                    .help("use `let view` for a view that has triggers"),
            );
            return None;
        }
        if instead != target.is_view {
            let d = if target.is_view {
                Diagnostic::error("E0358", format!("`{}` is a view: only `instead of` triggers can be on a view", target.name))
                    .primary(ct.target.span.clone(), "a view")
                    .note("a view holds no rows, so nothing happens before or after a write to it; an `instead of` trigger says what the write does")
                    .help(format!("write `.instead_of_{}(…)`, or put the trigger on the table", ct.event.text()))
            }
            else {
                Diagnostic::error("E0358", format!("`{}` is a table: `instead of` triggers are for views", target.name))
                    .primary(ct.target.span.clone(), "a table")
                    .help(format!("write `.before_{0}(…)` or `.after_{0}(…)`; to stop the write, use `.before_{0}(…)` with `fail(\"…\")`", ct.event.text()))
            };
            self.emit(d);
            return None;
        }
        let mut of: Vec<String> = Vec::new();
        for c in &ct.of {
            match target.columns.iter().find(|x| x.name.eq_ignore_ascii_case(&c.name)) {
                Some(col) if of.contains(&col.name) => {
                    self.emit(Diagnostic::error("E0358", format!("`{}` is listed twice", col.name)).primary(c.span.clone(), "second time"));
                    ok = false;
                }
                Some(col) => of.push(col.name.clone()),
                None => {
                    let mut d = Diagnostic::error("E0202", format!("unknown column `{}` on `{}`", c.name, target.name)).primary(c.span.clone(), "no such column");
                    if let Some(s) = did_you_mean(&c.name, target.columns.iter().map(|x| x.name.as_str())) {
                        d = d.help(format!("did you mean `{s}`?"));
                    }
                    self.emit(d);
                    ok = false;
                }
            }
        }
        // the lambdas name the rows: the one being inserted, the one being deleted, or the one
        // before and the one after an update
        let want = if ct.event == TriggerEvent::Update { 2 } else { 1 };
        let rows_help = match ct.event {
            TriggerEvent::Insert => "`new => …`: the row being inserted",
            TriggerEvent::Delete => "`old => …`: the row being deleted",
            TriggerEvent::Update => "`(old, new) => …`: the row before and after the update",
        };
        for params in ct.when.iter().map(|(p, _)| p).chain(std::iter::once(&ct.params)) {
            if params.len() != want {
                let at = params.first().map_or(ct.head_span.clone(), |f| f.span.start..params[params.len() - 1].span.end);
                self.emit(Diagnostic::error("E0329", format!("an `{}` trigger gives {} row{}, not {}", ct.event.text(), want, if want == 1 { "" } else { "s" }, params.len())).primary(at, "the rows").help(format!("write {rows_help}")));
                return None;
            }
            if want == 2 && params[0].name == params[1].name {
                self.emit(Diagnostic::error("E0205", format!("`{}` names both rows", params[0].name)).primary(params[1].span.clone(), "again").help("name them apart, e.g. `(old, new) =>`"));
                return None;
            }
        }
        // the body and the condition see the row before (`old`) and after (`new`) the write
        let mut row = Row { sources: Vec::new(), dialect: self.dialect(&db).unwrap_or(Dialect::Sqlite), lambda: Vec::new(), on_cond: false, agg: AggCtx::Forbidden("in a trigger"), no_window: Some("window functions are not allowed in a trigger"), outputs: Vec::new(), selected: Vec::new(), selected_only: Vec::new(), db: db.clone(), nonnull: Vec::new(), where_facts: 0 };
        let visible: &[(&str, &str)] = match ct.event {
            TriggerEvent::Insert => &[("new", NEW)],
            TriggerEvent::Delete => &[("old", OLD)],
            TriggerEvent::Update => &[("old", OLD), ("new", NEW)],
        };
        // before the row is stored (and in place of storing it), SQLite has checked none of the
        // table's constraints on `new`: its values are checked at run time, and no CHECK range applies
        let unchecked_new = ct.timing != TriggerTiming::After;
        for (name, alias) in visible {
            let table = if *name == "new" && unchecked_new {
                let mut t = (*target).clone();
                for c in &mut t.columns {
                    c.type_checked = false;
                    c.format_checked = false;
                    c.length_checked = false;
                    c.range = None;
                }
                Rc::new(t)
            }
            else {
                target.clone()
            };
            row.sources.push(Source { name: name.to_string(), alias: alias.to_string(), table, nullable: false });
        }
        let saved_visible = std::mem::replace(&mut self.outer_visible, self.outer.len());
        // each lambda names the rows its own way
        let names = |params: &[Ident]| params.iter().enumerate().map(|(i, p)| (p.name.clone(), i)).collect::<Vec<_>>();
        if let Some((params, _)) = &ct.when {
            row.lambda = names(params);
        }
        self.outer.push(row);
        let saved_event = self.trigger_event.replace(ct.event);
        self.used_ctes.clear();
        let when = match &ct.when {
            Some((_, w)) => match self.scalar(w, None) {
                Some(t) if self.expect_bool(&t, "a trigger's `when` condition") => {
                    let mut tables = Vec::new();
                    t.subquery_tables(&mut tables);
                    let ctes = self.take_ctes();
                    if self.trigger_reads_ok(&db, &ctes.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), &tables, &w.span) { Some(t) } else { None }
                }
                _ => None,
            },
            None => None,
        };
        ok &= when.is_some() == ct.when.is_some();
        if let Some(r) = self.outer.last_mut() {
            r.lambda = names(&ct.params);
        }
        // the body runs only when the `when` condition holds
        if let (Some(w), Some(r)) = (&when, self.outer.last_mut()) {
            nonnull_facts(w, true, &mut r.nonnull);
        }
        let mut body = Vec::new();
        ok &= self.trigger_items(&db, ct.timing, &ct.body, None, &mut body);
        self.trigger_event = saved_event;
        self.outer.pop();
        self.outer_visible = saved_visible;
        if ct.body.is_empty() {
            self.emit(
                Diagnostic::error("E0358", "a trigger needs at least one statement")
                    .primary(ct.head_span.clone(), "empty body")
                    .help("e.g. `{ fail(\"not allowed\")!; }`, or a write such as `{ Db.Log.insert({ … })!; }`"),
            );
            ok = false;
        }
        // SQLite gives `NEW.<rowid column>` the value -1 before an insert that does not state it
        if ct.timing == TriggerTiming::Before && ct.event == TriggerEvent::Insert {
            let rowid: Vec<&str> = target.columns.iter().filter(|c| c.rowid_alias).map(|c| c.name.as_str()).collect();
            let mut found: Vec<Span> = Vec::new();
            if let Some(w) = &when {
                new_columns(w, &rowid, &mut found);
            }
            for s in &mut body {
                if let TriggerStmt::Write(k, c) = s {
                    for e in k.exprs_mut().into_iter().chain(c.iter_mut()) {
                        new_columns(e, &rowid, &mut found);
                    }
                }
            }
            found.sort_by_key(|s| (s.start, s.end));
            found.dedup();
            for sp in found {
                self.emit(
                    Diagnostic::error("E0358", format!("`{}` is not known before the insert", self.text(&sp)))
                        .primary(sp.clone(), "the row's id")
                        .note("the database chooses the id when the row is stored; before that, SQLite reads it as -1")
                        .help("use an `after insert` trigger to read the new row's id"),
                );
                ok = false;
            }
        }
        if !ok {
            return None;
        }
        let ddl = Ddl::CreateTrigger(Box::new(TriggerSpec { name: name.clone(), table: target.name.clone(), timing: ct.timing, event: ct.event, of, when, body }));
        self.apply_ddl(&db, &ddl);
        Some((db, StmtKind::Ddl(ddl), false))
    }

    fn trigger_target(&mut self, db: &str, target: &Ident) -> Option<Rc<Table>> {
        let model = self.dbs.get(db).and_then(|e| e.tables.as_ref())?;
        if let Some(t) = model.get(&target.name) {
            return Some(t.clone());
        }
        if self.poisoned.contains(&target.name) || self.failed_tables.iter().any(|(d, t)| d == db && *t == target.name) {
            // its `create table` or `let view` failed, which was reported there
            self.poisoned_use = true;
            return None;
        }
        let mut d = Diagnostic::error("E0201", format!("`{db}` has no table or view `{}`", target.name)).primary(target.span.clone(), "not found");
        if let Some(s) = did_you_mean(&target.name, model.keys().map(|k| k.as_str())) {
            let s = s.to_string();
            d = d.suggest(format!("did you mean `{s}`?"), target.span.clone(), s, crate::diag::Applicability::MaybeIncorrect);
        }
        self.emit(d);
        None
    }

    /// The statements of a trigger body (or of one of its `if` branches), each run only when
    /// `cond` holds. Returns whether all were valid.
    fn trigger_items(&mut self, db: &str, timing: TriggerTiming, items: &'p [(Expr, Span)], cond: Option<TExpr>, out: &mut Vec<TriggerStmt>) -> bool {
        let both = |a: Option<TExpr>, b: TExpr| match a {
            Some(a) => {
                let sp = b.span.clone();
                texpr(TKind::Binary { op: BinOp::And, lhs: Box::new(a), rhs: Box::new(b) }, Ty::bool(), sp)
            }
            None => b,
        };
        let mut ok = true;
        for (stmt, bang) in items {
            if let ExprKind::TriggerIf { cond: c, then, otherwise } = &stmt.kind {
                let Some(t) = self.scalar(c, None) else {
                    ok = false;
                    continue;
                };
                if !self.expect_bool(&t, "an `if` condition") {
                    ok = false;
                    continue;
                }
                // each statement tests the condition again, so it must not change in between:
                // it may read only the trigger's rows (which no statement changes) and constants
                let mut tables = Vec::new();
                t.subquery_tables(&mut tables);
                if !tables.is_empty() {
                    self.emit(
                        Diagnostic::error("E0358", "an `if` in a trigger can only test the trigger's rows")
                            .primary(c.span.clone(), "reads a table")
                            .note("SQLite has no `if` in triggers: each statement of the branch tests the condition again, and an earlier statement could change what a query here reads")
                            .help("test the table with the trigger's `.when(...)`, or inside the statement's own `.where(...)`"),
                    );
                    ok = false;
                    continue;
                }
                let saved = self.outer.last().map(|r| r.nonnull.clone());
                let sp = t.span.clone();
                // the `else` runs when the condition is false or NULL
                let not_t = texpr(
                    TKind::Unary { op: UnOp::Not, expr: Box::new(texpr(TKind::Binary { op: BinOp::Coalesce, lhs: Box::new(t.clone()), rhs: Box::new(texpr(TKind::Bool(false), Ty::bool(), sp.clone())) }, Ty::bool(), sp.clone())) },
                    Ty::bool(),
                    sp,
                );
                for (truth, branch, guard) in [(true, then, t.clone()), (false, otherwise, not_t)] {
                    if let (Some(r), Some(s)) = (self.outer.last_mut(), &saved) {
                        r.nonnull = s.clone();
                        nonnull_facts(&t, truth, &mut r.nonnull);
                    }
                    ok &= self.trigger_items(db, timing, branch, Some(both(cond.clone(), guard)), out);
                }
                if let (Some(r), Some(s)) = (self.outer.last_mut(), saved) {
                    r.nonnull = s;
                }
                continue;
            }
            if let ExprKind::Call { name, args } = &stmt.kind
                && name.name == "skip"
                && !self.fns.contains_key("skip")
            {
                if !args.is_empty() {
                    self.emit(Diagnostic::error("E0308", "`skip()` takes no arguments").primary(stmt.span.clone(), "remove the arguments"));
                    ok = false;
                }
                else if timing == TriggerTiming::After {
                    self.emit(
                        Diagnostic::error("E0358", "`skip()` needs a `before_` or `instead_of_` trigger")
                            .primary(stmt.span.clone(), "the row is already written")
                            .note("`skip()` keeps the row from being written; an `after_` trigger runs once it has been"),
                    );
                    ok = false;
                }
                else {
                    out.push(TriggerStmt::Skip(cond.clone()));
                }
                continue;
            }
            match self.trigger_stmt(db, stmt, bang) {
                Some(TriggerStmt::Write(k, _)) => out.push(TriggerStmt::Write(k, cond.clone())),
                Some(TriggerStmt::Fail(m, _)) => out.push(TriggerStmt::Fail(m, cond.clone())),
                Some(s) => out.push(s),
                None => ok = false,
            }
        }
        ok
    }

    /// One statement of a trigger's body: a write on the trigger's database, or `fail("…")`.
    fn trigger_stmt(&mut self, db: &str, stmt: &'p Expr, bang: &Span) -> Option<TriggerStmt> {
        if let ExprKind::Call { name, args } = &stmt.kind
            && name.name == "fail"
            && !self.fns.contains_key("fail")
        {
            return match args.as_slice() {
                [a] if a.alias.is_none() && a.name.is_none() && matches!(&a.expr.kind, ExprKind::Str(s) if !s.is_empty() && !s.contains('\0')) => {
                    let ExprKind::Str(msg) = &a.expr.kind else { unreachable!("matched above") };
                    Some(TriggerStmt::Fail(msg.clone(), None))
                }
                _ => {
                    self.emit(
                        Diagnostic::error("E0358", "`fail` takes the message as one string literal")
                            .primary(stmt.span.clone(), "expected `fail(\"message\")`")
                            .note("the write that fired the trigger then fails with `yqlc: message`"),
                    );
                    None
                }
            };
        }
        if matches!(stmt.kind, ExprKind::CreateTable(_) | ExprKind::CreateTrigger(_)) || self.trigger_drop(stmt).is_some() {
            self.emit(Diagnostic::error("E0349", "a trigger cannot change the schema").primary(stmt.span.clone(), "a schema change").note("the statements of a trigger insert, update or delete rows"));
            return None;
        }
        self.used_ctes.clear();
        let (stmt_db, kind, _) = self.fire(stmt, bang)?;
        let ctes = self.take_ctes();
        if stmt_db != db {
            self.emit(Diagnostic::error("E0204", format!("a trigger on `{db}` cannot write to `{stmt_db}`")).primary(stmt.span.clone(), format!("this runs on `{stmt_db}`")).note("a trigger runs inside its own database"));
            return None;
        }
        let mut tables: Vec<String> = Vec::new();
        match &kind {
            StmtKind::Insert(i) => {
                tables.push(i.table.clone());
                if let InsertSource::Query(q) = &i.source {
                    tables.extend(q.tables());
                }
            }
            StmtKind::Update(u) => tables.push(u.table.clone()),
            StmtKind::Delete(d) => tables.push(d.table.clone()),
            StmtKind::Select(s) => tables.extend(s.tables()),
            StmtKind::Ddl(_) => {}
        }
        let mut probe = kind.clone();
        for e in probe.exprs_mut() {
            e.subquery_tables(&mut tables);
        }
        if !self.trigger_reads_ok(db, &ctes.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), &tables, &stmt.span) {
            return None;
        }
        let returning = match &kind {
            StmtKind::Select(_) => {
                self.emit(
                    Diagnostic::error("E0358", "a statement of a trigger must write")
                        .primary(stmt.span.clone(), "a query: its rows would go nowhere")
                        .help("insert, update or delete rows, or stop the write with `fail(\"…\")`"),
                );
                return None;
            }
            StmtKind::Ddl(_) => {
                self.emit(Diagnostic::error("E0349", "a trigger cannot change the schema").primary(stmt.span.clone(), "a schema change").note("the statements of a trigger insert, update or delete rows"));
                return None;
            }
            StmtKind::Insert(i) => !i.returning.is_empty(),
            StmtKind::Update(u) => !u.returning.is_empty(),
            StmtKind::Delete(d) => !d.returning.is_empty(),
        };
        if returning {
            self.emit(Diagnostic::error("E0358", "`.returning(...)` cannot be used in a trigger").primary(stmt.span.clone(), "nothing receives these rows").help("remove `.returning(...)`"));
            return None;
        }
        Some(TriggerStmt::Write(Box::new(kind), None))
    }

    /// What a trigger's statement or condition reads must exist inside a trigger of the database:
    /// no `let` (SQLite has no CTEs there), no `let temp` view (it lives on one connection), and
    /// no table named `old` / `new`, which inside a trigger are the rows.
    fn trigger_reads_ok(&mut self, db: &str, ctes: &[String], tables: &[String], span: &Span) -> bool {
        if let Some(c) = ctes.first() {
            self.emit(
                Diagnostic::error("E0358", format!("`let {c}` cannot be used in a trigger"))
                    .primary(span.clone(), "this needs a `WITH` clause")
                    .note("SQLite has no common table expressions inside triggers")
                    .help("write the query where it is used, or name it with `alias`, which is substituted"),
            );
            return false;
        }
        if let Some(t) = tables.iter().find(|t| t.eq_ignore_ascii_case(OLD) || t.eq_ignore_ascii_case(NEW)) {
            self.emit(
                Diagnostic::error("E0358", format!("the table `{t}` cannot be used in a trigger"))
                    .primary(span.clone(), format!("reads or writes `{t}`"))
                    .note("inside a trigger, SQLite's names `OLD` and `NEW` are the rows before and after the write"),
            );
            return false;
        }
        if !self.no_table_function(tables.iter(), span, "a trigger") {
            return false;
        }
        let temp = tables.iter().find(|t| self.dbs.get(db).and_then(|e| e.tables.as_ref()).and_then(|m| m.get(*t)).is_some_and(|x| x.temp_view));
        if let Some(t) = temp.cloned() {
            self.emit(
                Diagnostic::error("E0358", format!("a trigger cannot read `let temp {t}`"))
                    .primary(span.clone(), format!("reads `{t}`"))
                    .note("a `let temp` view exists only on the connection that runs the script; the trigger runs on every connection")
                    .help("use `let view` for a view that triggers read"),
            );
            return false;
        }
        true
    }

    /// `old` / `new` used where the trigger's event has no such row.
    pub(super) fn trigger_row_error(&mut self, id: &Ident) -> bool {
        let Some(event) = self.trigger_event else { return false };
        let (missing, why) = match (event, id.name.as_str()) {
            (TriggerEvent::Insert, "old") => ("old", "an insert has no row before it"),
            (TriggerEvent::Delete, "new") => ("new", "a delete has no row after it"),
            _ => return false,
        };
        let other = if missing == "old" { "new" } else { "old" };
        self.emit(
            Diagnostic::error("E0358", format!("`{missing}` does not exist in an `{}` trigger", event.text()))
                .primary(id.span.clone(), why.to_string())
                .help(format!("use `{other}`, the row being {}", if other == "new" { "inserted" } else { "deleted" })),
        );
        true
    }

    /// `name.drop()` where `name` is a trigger (of the file or of the database) and nothing else
    /// of the file: the trigger's name.
    pub(super) fn trigger_drop(&self, e: &'p Expr) -> Option<&'p Ident> {
        let ExprKind::Method { recv, name, args, .. } = &e.kind else { return None };
        let ExprKind::Name(id) = &recv.kind else { return None };
        if name.name != "drop" || !args.is_empty() || self.aliases.contains_key(&id.name) || self.ctes.contains_key(&id.name) || self.locals.contains_key(&id.name) || self.dbs.contains_key(&id.name) || self.same_dbs.contains_key(&id.name) {
            return None;
        }
        let views = self.db_order.iter().any(|d| self.dbs[d].tables.as_ref().is_some_and(|m| m.get(&id.name).is_some()));
        let trigger = self.db_order.iter().any(|d| self.model_triggers(d).iter().any(|(_, g)| g.eq_ignore_ascii_case(&id.name)));
        (trigger && !views).then_some(id)
    }

    /// `name.drop()` of a trigger, fired.
    pub(super) fn drop_trigger(&mut self, name: &Ident, span: &Span) -> Option<(String, StmtKind, bool)> {
        if !self.ddl_allowed(span) {
            return None;
        }
        let found: Vec<(String, String, String)> = self
            .db_order
            .iter()
            .filter(|d| self.dbs[*d].index < self.visible)
            .flat_map(|d| self.model_triggers(d).into_iter().filter(|(_, g)| g.eq_ignore_ascii_case(&name.name)).map(move |(t, g)| (d.clone(), t, g)))
            .collect();
        let (db, table, trigger) = match found.as_slice() {
            [one] => one.clone(),
            [] => {
                self.emit(Diagnostic::error("E0203", format!("cannot find `{}`", name.name)).primary(name.span.clone(), "not found in this scope"));
                return None;
            }
            _ => {
                let dbs: Vec<String> = found.iter().map(|(d, _, _)| format!("`{d}`")).collect();
                self.emit(Diagnostic::error("E0203", format!("several databases have a trigger `{}`", name.name)).primary(name.span.clone(), "ambiguous").note(format!("in {}", dbs.join(" and "))));
                return None;
            }
        };
        self.dbs[&db].used.set(true);
        let ddl = Ddl::DropTrigger { name: trigger, table };
        self.apply_ddl(&db, &ddl);
        Some((db, StmtKind::Ddl(ddl), false))
    }
}

/// The places in `e` (and its subqueries) that read one of `cols` of the `new` row.
fn new_columns(e: &TExpr, cols: &[&str], out: &mut Vec<Span>) {
    if let TKind::Column { table, name } = &e.kind
        && table == NEW
        && cols.contains(&name.as_str())
    {
        out.push(e.span.clone());
    }
    for c in e.children() {
        new_columns(c, cols, out);
    }
    for c in e.subquery_exprs() {
        new_columns(c, cols, out);
    }
}

