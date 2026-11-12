//! `Db.create trigger …` and `Db.drop trigger …` (docs/SPEC.md §28).
use super::{AggCtx, Checker, Row, Source, Val};
use crate::ast::{CreateTrigger, Expr, ExprKind, Ident, TriggerEvent, TriggerTiming};
use crate::diag::{Diagnostic, Span, did_you_mean};
use crate::ir::{Ddl, StmtKind, TriggerSpec, TriggerStmt};
use crate::schema::Table;
use std::rc::Rc;

/// The SQL names of the row before and after the write that fires a trigger.
const OLD: &str = "OLD";
const NEW: &str = "NEW";

impl<'p> Checker<'p, '_> {
    fn trigger_db(&mut self, db: &'p Expr, what: &str) -> Option<String> {
        match self.expr(db, None) {
            Val::Db(db) => Some(db),
            Val::Error => None,
            _ => {
                self.emit(Diagnostic::error("E0312", format!("`{what}` needs a database")).primary(db.span.clone(), "not a database").help(format!("write `Music.{what} …`")));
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

    /// `Db.create trigger name <timing> <event> on Target [when cond] { stmt!; … }`, fired.
    pub(super) fn create_trigger(&mut self, ct: &'p CreateTrigger) -> Option<(String, StmtKind, bool)> {
        let db = self.trigger_db(&ct.db, "create trigger")?;
        if !self.ddl_allowed(&ct.head_span) {
            return None;
        }
        let mut ok = true;
        let name = &ct.name.name;
        // tables, views, indexes and triggers share one namespace
        let model = self.dbs.get(&db).and_then(|e| e.tables.as_ref());
        let taken = model.and_then(|tables| {
            tables.values().find_map(|t| {
                if t.name.eq_ignore_ascii_case(name) {
                    Some(if t.is_view { "a view" } else { "a table" })
                }
                else if t.index_names.iter().any(|i| i.eq_ignore_ascii_case(name)) {
                    Some("an index")
                }
                else if t.triggers.iter().any(|g| g.name.eq_ignore_ascii_case(name)) {
                    Some("a trigger")
                }
                else {
                    None
                }
            })
        });
        if let Some(what) = taken {
            self.emit(
                Diagnostic::error("E0346", format!("`{db}` already has {what} named `{name}`"))
                    .primary(ct.name.span.clone(), "this name is taken")
                    .note("tables, views, indexes and triggers share their names, ignoring letter case"),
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
                    .help(format!("write `instead of {}`, or put the trigger on the table", ct.event.text()))
            }
            else {
                Diagnostic::error("E0358", format!("`{}` is a table: `instead of` triggers are for views", target.name))
                    .primary(ct.target.span.clone(), "a table")
                    .help(format!("write `before {0}` or `after {0}`; to stop the write, use `before {0}` with `fail(\"…\")`", ct.event.text()))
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
        // the body and the condition see the row before (`old`) and after (`new`) the write
        let mut row = Row { sources: Vec::new(), sqlite: self.is_sqlite(&db), lambda: Vec::new(), on_cond: false, agg: AggCtx::Forbidden("in a trigger"), no_window: Some("window functions are not allowed in a trigger"), outputs: Vec::new(), selected: Vec::new(), selected_only: Vec::new(), db: db.clone() };
        let visible: &[(&str, &str)] = match ct.event {
            TriggerEvent::Insert => &[("new", NEW)],
            TriggerEvent::Delete => &[("old", OLD)],
            TriggerEvent::Update => &[("old", OLD), ("new", NEW)],
        };
        for (name, alias) in visible {
            row.lambda.push((name.to_string(), row.sources.len()));
            row.sources.push(Source { name: name.to_string(), alias: alias.to_string(), table: target.clone(), nullable: false });
        }
        let saved_visible = std::mem::replace(&mut self.outer_visible, self.outer.len());
        self.outer.push(row);
        let saved_event = self.trigger_event.replace(ct.event);
        let when = match &ct.when {
            Some(w) => match self.scalar(w, None) {
                Some(t) if self.expect_bool(&t, "a trigger's `when` condition") => Some(t),
                _ => {
                    ok = false;
                    None
                }
            },
            None => None,
        };
        let mut body = Vec::new();
        for (stmt, bang) in &ct.body {
            match self.trigger_stmt(&db, stmt, bang) {
                Some(s) => body.push(s),
                None => ok = false,
            }
        }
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
        let mut d = Diagnostic::error("E0201", format!("`{db}` has no table or view `{}`", target.name)).primary(target.span.clone(), "not found");
        if let Some(s) = did_you_mean(&target.name, model.keys().map(|k| k.as_str())) {
            let s = s.to_string();
            d = d.suggest(format!("did you mean `{s}`?"), target.span.clone(), s, crate::diag::Applicability::MaybeIncorrect);
        }
        self.emit(d);
        None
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
                    Some(TriggerStmt::Fail(msg.clone()))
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
        if matches!(stmt.kind, ExprKind::CreateTable(_) | ExprKind::CreateTrigger(_) | ExprKind::DropTrigger { .. }) {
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
        if let Some(c) = ctes.first() {
            self.emit(
                Diagnostic::error("E0358", format!("`let {}` cannot be used in a trigger", c.name))
                    .primary(stmt.span.clone(), "this statement needs a `WITH` clause")
                    .note("SQLite has no common table expressions inside triggers")
                    .help("write the query where it is used, or name it with `alias`, which is substituted"),
            );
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
        Some(TriggerStmt::Write(Box::new(kind)))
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

    /// `Db.drop trigger name`, fired.
    pub(super) fn drop_trigger(&mut self, db: &'p Expr, name: &Ident, span: &Span) -> Option<(String, StmtKind, bool)> {
        let db = self.trigger_db(db, "drop trigger")?;
        if !self.ddl_allowed(span) {
            return None;
        }
        let all = self.model_triggers(&db);
        let Some((table, trigger)) = all.iter().find(|(_, g)| g.eq_ignore_ascii_case(&name.name)).cloned() else {
            let mut d = Diagnostic::error("E0201", format!("`{db}` has no trigger `{}`", name.name)).primary(name.span.clone(), "not found");
            match did_you_mean(&name.name, all.iter().map(|(_, g)| g.as_str())) {
                Some(s) => {
                    let s = s.to_string();
                    d = d.suggest(format!("did you mean `{s}`?"), name.span.clone(), s, crate::diag::Applicability::MaybeIncorrect);
                }
                None if all.is_empty() => d = d.note(format!("`{db}` has no triggers")),
                None => d = d.note(format!("its triggers: {}", all.iter().map(|(_, g)| format!("`{g}`")).collect::<Vec<_>>().join(", "))),
            }
            self.emit(d);
            return None;
        };
        let ddl = Ddl::DropTrigger { name: trigger, table };
        self.apply_ddl(&db, &ddl);
        Some((db, StmtKind::Ddl(ddl), false))
    }
}
