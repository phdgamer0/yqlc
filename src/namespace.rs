//! `use "file.yql" as lib;` (docs/SPEC.md, `use`): the definitions of a file imported under a
//! namespace get the names `lib.name`, and `lib.name` in the importing file refers to them.
//!
//! Both happen on the syntax tree before checking. The definitions of the imported file (and of
//! the files it imports) are renamed, together with every use of them inside those files; a
//! name bound by a lambda, a fn parameter or a fn's local `alias` / `let` hides a definition and
//! is left alone. In the importing file, a chain `lib.name` (also `lib.inner.name`, and
//! `lib.Music.Track` for a database) becomes the single name `lib.name`. A `.` cannot be part of
//! a name the parser reads, so these names never clash with the file's own.
use crate::ast::{Arg, Expr, ExprKind, FnDef, Ident, Item, ItemKind, Pattern, TypeArg, TypeExpr};
use std::collections::{HashMap, HashSet};

/// The names an item defines at the top level.
pub fn defined_name(item: &Item) -> Option<&str> {
    match &item.kind {
        ItemKind::Db { name, .. } | ItemKind::Alias { name, .. } | ItemKind::Let { name, .. } | ItemKind::TypeDef { name, .. } | ItemKind::EnumDef { name, .. } => Some(&name.name),
        ItemKind::Fn(def) => Some(&def.name.name),
        ItemKind::Unsupported { name: Some(name) } => Some(&name.name),
        _ => None,
    }
}

/// Gives the items of a file imported as `prefix` their namespaced names: every definition, and
/// every use of one of them inside these items.
pub fn prefix_items(items: &mut [Item], prefix: &str) {
    let defs: HashSet<String> = items.iter().filter_map(defined_name).map(str::to_string).collect();
    let p = |n: &str| format!("{prefix}.{n}");
    for item in items.iter_mut() {
        item.ns = Some(item.ns.take().map_or_else(|| prefix.to_string(), |inner| format!("{prefix}.{inner}")));
        let mut r = Renamer { defs: &defs, prefix, bound: Vec::new() };
        match &mut item.kind {
            ItemKind::Db { name, .. } => name.name = p(&name.name),
            ItemKind::Alias { name, value } | ItemKind::Let { name, value, .. } => {
                name.name = p(&name.name);
                r.expr(value);
            }
            ItemKind::TypeDef { name, fields } => {
                name.name = p(&name.name);
                for (_, t) in fields {
                    r.ty(t);
                }
            }
            ItemKind::EnumDef { name, .. } => name.name = p(&name.name),
            ItemKind::Fn(def) => {
                def.name.name = p(&def.name.name);
                r.func(def);
            }
            ItemKind::Unsupported { name: Some(name) } => name.name = p(&name.name),
            _ => {}
        }
    }
}

/// Rewrites `ns.name` chains in the items of a file into single names: `namespaces` maps each
/// namespace as the file writes it (`lib`, `lib.inner`) to the prefix of its definitions' names.
pub fn qualify_items(items: &mut [Item], namespaces: &HashMap<String, String>) {
    if namespaces.is_empty() {
        return;
    }
    for item in items.iter_mut() {
        let mut q = Qualifier { namespaces, bound: Vec::new() };
        if let ItemKind::Tx { db, .. } = &mut item.kind
            && db.name.contains('.')
        {
            // `lib.Db.tx { … }`: the parser joined the names
            let path: Vec<Ident> = db.name.split('.').map(|n| Ident { name: n.to_string(), span: db.span.clone() }).collect();
            if let Some(k) = q.namespace_len(&path) {
                db.name = q.joined(&path[..=k]).name;
            }
        }
        match &mut item.kind {
            ItemKind::Alias { value, .. } | ItemKind::Let { value, .. } | ItemKind::Fire { expr: value, .. } | ItemKind::Bare { expr: value } => q.expr(value),
            ItemKind::TypeDef { fields, .. } => {
                for (_, t) in fields {
                    q.ty(t);
                }
            }
            ItemKind::Fn(def) => q.func(def),
            ItemKind::Tx { stmts, .. } => {
                for (e, _) in stmts {
                    q.expr(e);
                }
            }
            _ => {}
        }
    }
}

/// A direct part of an expression: a subexpression (with the names a lambda binds for it), or a
/// type written in it.
enum Part<'a> {
    Expr(&'a mut Expr, Vec<Ident>),
    Ty(&'a mut TypeExpr),
}

/// The direct parts of `e`.
fn parts(e: &mut Expr) -> Vec<Part<'_>> {
    fn x(e: &mut Expr) -> Part<'_> {
        Part::Expr(e, Vec::new())
    }
    let mut v: Vec<Part<'_>> = Vec::new();
    match &mut e.kind {
        ExprKind::Member { recv, .. } | ExprKind::Paren(recv) | ExprKind::Unary { expr: recv, .. } => v.push(x(recv)),
        ExprKind::Method { recv, args, .. } => {
            v.push(x(recv));
            v.extend(args.iter_mut().map(|a: &mut Arg| x(&mut a.expr)));
        }
        ExprKind::Call { args, .. } | ExprKind::Tuple(args) => v.extend(args.iter_mut().map(|a| x(&mut a.expr))),
        ExprKind::Raw { ty, args } => {
            v.push(Part::Ty(ty));
            v.extend(args.iter_mut().map(|a| x(&mut a.expr)));
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            v.push(x(lhs));
            v.push(x(rhs));
        }
        ExprKind::List(items) => v.extend(items.iter_mut().map(x)),
        ExprKind::Lambda { params, body } => v.push(Part::Expr(body, params.clone())),
        ExprKind::Record(fields) => v.extend(fields.iter_mut().map(|(_, f)| x(f))),
        ExprKind::If { branches, otherwise } => {
            for (c, b) in branches {
                v.push(x(c));
                v.push(x(b));
            }
            v.push(x(otherwise));
        }
        ExprKind::Match { scrutinee, arms } => {
            v.push(x(scrutinee));
            for (p, b) in arms {
                if let Pattern::Lit(l) = p {
                    v.push(x(l));
                }
                v.push(x(b));
            }
        }
        ExprKind::TriggerIf { cond, then, otherwise } => {
            v.push(x(cond));
            v.extend(then.iter_mut().chain(otherwise.iter_mut()).map(|(s, _)| x(s)));
        }
        ExprKind::CreateTable(ct) => {
            v.push(x(&mut ct.db));
            for c in &mut ct.columns {
                v.push(Part::Ty(&mut c.ty));
                v.extend(c.attrs.iter_mut().flat_map(|a| a.args.iter_mut()).map(x));
                v.extend(c.default.iter_mut().map(x));
            }
            v.extend(ct.attrs.iter_mut().flat_map(|a| a.args.iter_mut()).map(x));
        }
        ExprKind::AddColumn { recv, col, .. } => {
            v.push(x(recv));
            v.push(Part::Ty(&mut col.ty));
            v.extend(col.attrs.iter_mut().flat_map(|a| a.args.iter_mut()).map(x));
            v.extend(col.default.iter_mut().map(x));
        }
        ExprKind::CreateTrigger(ct) => {
            v.extend(ct.db.iter_mut().map(x));
            if let Some((params, w)) = &mut ct.when {
                v.push(Part::Expr(w, params.clone()));
            }
            let params = ct.params.clone();
            v.extend(ct.body.iter_mut().map(|(s, _)| Part::Expr(s, params.clone())));
        }
        _ => {}
    }
    v
}

/// Renames uses of the definitions of an imported file.
struct Renamer<'a> {
    defs: &'a HashSet<String>,
    prefix: &'a str,
    /// Names bound here (lambda and fn parameters, a fn's locals): they hide definitions.
    bound: Vec<String>,
}

impl Renamer<'_> {
    fn renamed(&self, n: &str) -> Option<String> {
        (self.defs.contains(n) && !self.bound.iter().any(|b| b == n)).then(|| format!("{}.{n}", self.prefix))
    }

    fn func(&mut self, def: &mut FnDef) {
        for p in &mut def.params {
            self.ty(&mut p.ty);
        }
        if let Some(t) = &mut def.ret {
            self.ty(t);
        }
        let before = self.bound.len();
        self.bound.extend(def.params.iter().map(|p| p.name.name.clone()));
        for l in &mut def.locals {
            // a `let rec` sees its own name; the others see the locals before them
            if l.rec {
                self.bound.push(l.name.name.clone());
                self.expr(&mut l.value);
            }
            else {
                self.expr(&mut l.value);
                self.bound.push(l.name.name.clone());
            }
        }
        self.expr(&mut def.body);
        self.bound.truncate(before);
    }

    fn ty(&mut self, t: &mut TypeExpr) {
        if let Some(first) = t.path.first_mut()
            && let Some(n) = self.renamed(&first.name)
        {
            first.name = n;
        }
        for a in &mut t.args {
            if let TypeArg::Ty(inner) = a {
                self.ty(inner);
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Name(id) | ExprKind::Call { name: id, .. } => {
                if let Some(n) = self.renamed(&id.name) {
                    id.name = n;
                }
            }
            _ => {}
        }
        for part in parts(e) {
            match part {
                Part::Expr(c, binds) => {
                    let before = self.bound.len();
                    self.bound.extend(binds.into_iter().map(|b| b.name));
                    self.expr(c);
                    self.bound.truncate(before);
                }
                Part::Ty(t) => self.ty(t),
            }
        }
    }
}

/// Turns `ns.name` chains into the single name `ns.name`.
struct Qualifier<'a> {
    namespaces: &'a HashMap<String, String>,
    bound: Vec<String>,
}

/// The names of a chain `a.b.c` (bare names and members only), with the span of each part's end.
fn chain(e: &Expr) -> Option<Vec<Ident>> {
    match &e.kind {
        ExprKind::Name(id) => Some(vec![id.clone()]),
        ExprKind::Member { recv, name } => {
            let mut v = chain(recv)?;
            v.push(name.clone());
            Some(v)
        }
        _ => None,
    }
}

impl Qualifier<'_> {
    /// How many leading names of `path` form a namespace: the longest such prefix, if one is
    /// followed by at least one more name and its first name is not bound here.
    fn namespace_len(&self, path: &[Ident]) -> Option<usize> {
        if path.len() < 2 || self.bound.iter().any(|b| *b == path[0].name) {
            return None;
        }
        (1..path.len()).rev().find(|&k| self.namespaces.contains_key(&Self::written(&path[..k])))
    }

    fn written(path: &[Ident]) -> String {
        path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(".")
    }

    /// `ns.name` (a namespace path and one name after it) as the definition's name.
    fn joined(&self, path: &[Ident]) -> Ident {
        let (ns, name) = path.split_at(path.len() - 1);
        Ident { name: format!("{}.{}", self.namespaces[&Self::written(ns)], name[0].name), span: path[0].span.start..path[path.len() - 1].span.end }
    }

    fn func(&mut self, def: &mut FnDef) {
        for p in &mut def.params {
            self.ty(&mut p.ty);
        }
        if let Some(t) = &mut def.ret {
            self.ty(t);
        }
        let before = self.bound.len();
        self.bound.extend(def.params.iter().map(|p| p.name.name.clone()));
        for l in &mut def.locals {
            // a `let rec` sees its own name; the others see the locals before them
            if l.rec {
                self.bound.push(l.name.name.clone());
                self.expr(&mut l.value);
            }
            else {
                self.expr(&mut l.value);
                self.bound.push(l.name.name.clone());
            }
        }
        self.expr(&mut def.body);
        self.bound.truncate(before);
    }

    fn ty(&mut self, t: &mut TypeExpr) {
        if let Some(k) = self.namespace_len(&t.path) {
            let rest = t.path.split_off(k + 1);
            t.path = std::iter::once(self.joined(&t.path)).chain(rest).collect();
        }
        for a in &mut t.args {
            if let TypeArg::Ty(inner) = a {
                self.ty(inner);
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        // `ns.f(args)`: a call of the fn `ns.f`
        if let ExprKind::Method { recv, name, args, .. } = &mut e.kind
            && let Some(mut path) = chain(recv)
        {
            path.push(name.clone());
            if self.namespace_len(&path) == Some(path.len() - 1) {
                e.kind = ExprKind::Call { name: self.joined(&path), args: std::mem::take(args) };
            }
        }
        // `ns.name…`: the name `ns.name`, then the members after it
        if let Some(path) = chain(e)
            && let Some(k) = self.namespace_len(&path)
        {
            let mut out = Expr { kind: ExprKind::Name(self.joined(&path[..=k])), span: path[0].span.start..path[k].span.end };
            for m in &path[k + 1..] {
                let span = out.span.start..m.span.end;
                out = Expr { kind: ExprKind::Member { recv: Box::new(out), name: m.clone() }, span };
            }
            *e = out;
            return;
        }
        for part in parts(e) {
            match part {
                Part::Expr(c, binds) => {
                    let before = self.bound.len();
                    self.bound.extend(binds.into_iter().map(|b| b.name));
                    self.expr(c);
                    self.bound.truncate(before);
                }
                Part::Ty(t) => self.ty(t),
            }
        }
    }
}
