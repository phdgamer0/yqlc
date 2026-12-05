pub mod ast;
pub mod check;
pub mod connect;
pub mod cli;
pub mod decimal;
pub mod diag;
pub mod explain;
pub mod facts;
pub mod fmt;
pub mod namespace;
pub mod fix;
pub mod ide;
pub mod ir;
pub mod lsp;
pub mod optimizer;
pub mod parser;
pub mod pg;
pub mod schema;
pub mod tokenizer;
pub mod transpiler;
pub mod types;

use check::SchemaLoader;
use diag::{Applicability, Code, Diagnostic, Level, Severity, SourceMap};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Options {
    pub pedantic: bool,
    /// `--strict`: the strict lint levels (`Lint::strict_level`).
    pub strict: bool,
    pub opt_level: u8,
    /// Whether to count affected rows when the file has no `#impact` directive: `None` counts on
    /// SQLite only, `Some(true)` (`--impact`) on servers too, `Some(false)` nowhere (the editor).
    pub impact: Option<bool>,
    /// `--explain-opt`: report each optimizer rewrite as an `info` diagnostic.
    pub explain_opt: bool,
    /// Also count the rows each query of the script returns (`info[rows]`), where writes are
    /// counted (the editor's inlay hints).
    pub count_reads: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { pedantic: false, strict: false, opt_level: 1, impact: None, explain_opt: false, count_reads: false }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DbOutput {
    pub name: String,
    pub dialect: String,
    /// The connection string from the directive (for sqlite: the path, relative to the .yql file).
    pub conn: String,
    pub sql: String,
    /// JSON manifest of the exported fns (docs/SPEC.md §12).
    pub manifest: String,
}

/// Makes text safe to place inside a `--` SQL comment: no line breaks or control characters
/// can end the comment and smuggle in SQL.
pub fn comment_safe(s: &str) -> String {
    s.chars().map(|c| if c.is_control() || c == '\u{2028}' || c == '\u{2029}' { '?' } else { c }).collect()
}

/// A fired statement of the main file, for the editor: where it is and what it returns.
#[derive(Debug, Clone)]
pub struct StmtSummary {
    /// The fired expression (the `!` follows it).
    pub span: diag::Span,
    pub db: String,
    /// The result columns (of the query, or of `.returning(...)`).
    pub cols: Vec<(String, types::Ty)>,
    /// At most one row.
    pub one: bool,
    /// The name of an exported fn.
    pub export: Option<String>,
}

#[derive(Debug)]
pub struct Compiled {
    pub outputs: Vec<DbOutput>,
    /// The statements that checked, in order.
    pub statements: Vec<StmtSummary>,
    /// The columns of the file's `let`s and views.
    pub lets: Vec<(String, Vec<(String, types::Ty)>)>,
    /// Sorted by position, deduplicated, with lint levels applied.
    pub diags: Vec<Diagnostic>,
    /// Files imported with `use`, whose text follows the main file's in diagnostic positions.
    pub modules: Modules,
}

/// The texts of the files imported with `use`, in the order they follow the main file.
#[derive(Debug, Default)]
pub struct Modules {
    /// The main file and every imported file, each starting on a new line.
    pub source: String,
    /// (start offset in `source`, path as written relative to the main file, the `use` in the
    /// main file that brought it in).
    pub files: Vec<(usize, String, diag::Span)>,
}

impl Modules {
    /// A source map for rendering diagnostics, which may point into imported files.
    pub fn source_map<'a>(&'a self, file_name: &'a str, src: &'a str) -> SourceMap<'a> {
        if self.files.is_empty() {
            return SourceMap::new(file_name, src);
        }
        let mut sm = SourceMap::new(file_name, &self.source);
        // imported paths are relative to the main file; shown like the main file's name
        let dir = Path::new(file_name).parent().unwrap_or(Path::new(""));
        for (start, name, _) in &self.files {
            sm.add_file(*start, &dir.join(name).display().to_string());
        }
        sm
    }

    /// Diagnostics as positions in the main file only (for the editor and `yqlc fix`): a
    /// position in an imported file moves to the `use` that imported it, and fixes there are dropped.
    pub fn in_main_file(&self, diags: &[Diagnostic], main_len: usize) -> Vec<Diagnostic> {
        let at_use = |off: usize| self.files.iter().rev().find(|(s, _, _)| *s <= off).map(|f| (f.1.clone(), f.2.clone()));
        diags
            .iter()
            .map(|d| {
                let mut d = d.clone();
                if let Some((name, sp)) = d.primary_span().filter(|s| s.start > main_len).and_then(|s| at_use(s.start)) {
                    // (imported files start after a separator, so `> main_len` is outside the main file)
                    d.message = format!("in `{name}`: {}", d.message);
                    d.labels.retain(|l| l.span.start <= main_len);
                    d.labels.insert(0, diag::Label { span: sp, msg: "in the file imported here".to_string(), primary: true });
                }
                d.labels.retain(|l| l.span.start <= main_len);
                for h in &mut d.helps {
                    if h.suggestion.as_ref().is_some_and(|s| s.span.start > main_len) {
                        h.suggestion = None;
                    }
                }
                d
            })
            .collect()
    }
}

impl Compiled {
    pub fn errors(&self) -> usize {
        self.diags.iter().filter(|d| d.severity == Severity::Error).count()
    }
    pub fn warnings(&self) -> usize {
        self.diags.iter().filter(|d| d.severity == Severity::Warning).count()
    }
    /// Whether output may be written. Warnings fail the build unless `allow_warnings`.
    pub fn success(&self, allow_warnings: bool) -> bool {
        self.errors() == 0 && (allow_warnings || self.warnings() == 0)
    }
}

/// Loads sqlite schemas from paths relative to the .yql file's directory.
pub struct FsLoader {
    pub base_dir: PathBuf,
}

impl SchemaLoader for FsLoader {
    fn load(&self, dialect: &str, conn: &str) -> Result<schema::Schema, String> {
        match dialect {
            "sqlite" => schema::introspect_sqlite(&self.base_dir.join(conn)),
            "postgres" => pg::load(&self.base_dir, conn),
            other => Err(format!("the `{other}` dialect is not supported yet")),
        }
    }

    fn read_module(&self, path: &str) -> Result<(String, String), String> {
        let p = self.base_dir.join(path);
        let id = std::fs::canonicalize(&p).map_err(|e| e.to_string())?;
        let text = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
        // the lexer skips a byte order mark only at the start of the main file
        let text = text.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(text);
        Ok((id.display().to_string(), text))
    }

    fn count(&self, dialect: &str, conn: &str, sql: &str) -> Result<i64, String> {
        match dialect {
            "sqlite" => schema::count_sqlite(&self.base_dir.join(conn), sql),
            other => Err(format!("counting rows on `{other}` is not supported yet")),
        }
    }

    fn validate_ddl(&self, dialect: &str, conn: &str, stmts: &[String]) -> Result<Vec<Option<String>>, String> {
        match dialect {
            "sqlite" => schema::validate_ddl_sqlite(&self.base_dir.join(conn), stmts),
            other => Err(format!("checking schema changes on `{other}` is not supported yet")),
        }
    }
}

/// Tokenizes and parses one file whose text starts at `base` in the combined source.
fn parse_at(text: &str, base: usize) -> (ast::Program, Vec<Diagnostic>) {
    let mut lexed = tokenizer::tokenize_str(text);
    for t in &mut lexed.tokens {
        t.span = t.span.start + base..t.span.end + base;
    }
    for d in &mut lexed.docs {
        d.span = d.span.start + base..d.span.end + base;
    }
    for d in &mut lexed.diags {
        d.shift(base);
    }
    let lex_errors: Vec<usize> = lexed.diags.iter().filter_map(|d| d.primary_span().map(|s| s.start)).collect();
    let (prog, parse_diags) = parser::parse(&lexed.tokens, lex_errors, lexed.docs.clone());
    let mut diags = lexed.diags;
    diags.extend(parse_diags);
    (prog, diags)
}

/// `a/./b/../c` -> `a/c` (without touching the file system; a leading `..` stays).
pub(crate) fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out: Vec<Component> = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if matches!(out.last(), Some(Component::Normal(_))) => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out.iter().collect()
}

/// Replaces each `use "file";` by that file's definitions (docs/SPEC.md §1). A file is
/// imported once per namespace; a cycle is an error. Database paths in an imported file are
/// relative to it. `use "file" as lib;` puts the definitions under `lib` (`namespace.rs`).
struct Importer<'a> {
    loader: &'a dyn SchemaLoader,
    modules: Modules,
    /// Imports already expanded, by (the namespace they go into, the file): the prefix their
    /// definitions got in the importing file (None without `as`), and the namespaces they make
    /// visible there. A second import of the same file into the same namespace reuses them.
    done: std::collections::HashMap<(String, String), (Option<String>, Namespaces)>,
    /// The file each full namespace prefix belongs to: two different files imported as `lib`
    /// (by different files) get different prefixes (`lib`, `lib~2`).
    taken: std::collections::HashMap<String, String>,
    stack: Vec<String>,
    diags: Vec<Diagnostic>,
}

/// The namespaces a file can name: `lib` or `lib.inner` as written there, to the prefix of the
/// definitions' names in that file's items.
type Namespaces = std::collections::HashMap<String, String>;

fn join_ns(ns: &str, name: &str) -> String {
    if ns.is_empty() { name.to_string() } else { format!("{ns}.{name}") }
}

impl Importer<'_> {
    /// `ns`: the full prefix of the namespace the items end up in (`lib` for `use "x" as lib;`,
    /// nested ones joined with `.`). Returns the items and the namespaces the file can name.
    fn expand(&mut self, items: Vec<ast::Item>, dir: &Path, top_use: Option<&diag::Span>, ns: &str) -> (Vec<ast::Item>, Namespaces) {
        let mut out = Vec::new();
        let mut namespaces = Namespaces::new();
        let mut aliases: Vec<ast::Ident> = Vec::new();
        let own: std::collections::HashSet<String> = items.iter().filter_map(namespace::defined_name).map(str::to_string).collect();
        for item in items {
            let ast::ItemKind::Use { path, path_span, alias } = &item.kind else {
                out.push(item);
                continue;
            };
            if let Some(a) = alias {
                if own.contains(&a.name) || aliases.iter().any(|x| x.name == a.name) {
                    self.diags.push(Diagnostic::error("E0205", format!("`{}` is already a name of this file", a.name)).primary(a.span.clone(), "this name is taken").help("import the file under another name"));
                    continue;
                }
                aliases.push(a.clone());
            }
            let rel = normalize(&dir.join(path));
            let shown = rel.display().to_string();
            let (id, text) = match self.loader.read_module(&shown) {
                Ok(m) => m,
                Err(e) => {
                    self.diags.push(Diagnostic::error("E0209", format!("cannot read `{shown}`")).primary(path_span.clone(), e));
                    continue;
                }
            };
            if self.stack.contains(&id) {
                self.diags.push(Diagnostic::error("E0209", format!("`{shown}` imports itself")).primary(path_span.clone(), "an import cycle").note("a file cannot import a file that imports it"));
                continue;
            }
            let intended = alias.as_ref().map_or_else(|| ns.to_string(), |a| join_ns(ns, &a.name));
            let visible = |prefix: &Option<String>, inner: &Namespaces, namespaces: &mut Namespaces| match (alias, prefix) {
                (Some(a), Some(p)) => {
                    namespaces.insert(a.name.clone(), p.clone());
                    for (k, v) in inner {
                        namespaces.insert(format!("{}.{k}", a.name), format!("{p}.{v}"));
                    }
                }
                // a plain import is as if written here: its namespaces are this file's
                _ => namespaces.extend(inner.iter().map(|(k, v)| (k.clone(), v.clone()))),
            };
            if let Some((prefix, inner)) = self.done.get(&(intended.clone(), id.clone())).cloned() {
                visible(&prefix, &inner, &mut namespaces);
                continue;
            }
            // the prefix: the name written, unless another file already has that namespace
            let prefix = alias.as_ref().map(|a| {
                let mut p = a.name.clone();
                let mut n = 2;
                while self.taken.get(&join_ns(ns, &p)).is_some_and(|f| *f != id) {
                    p = format!("{}~{n}", a.name);
                    n += 1;
                }
                self.taken.insert(join_ns(ns, &p), id.clone());
                p
            });
            let inner_ns = prefix.as_ref().map_or_else(|| ns.to_string(), |p| join_ns(ns, p));
            let use_span = top_use.cloned().unwrap_or_else(|| item.span.clone());
            let src = &mut self.modules.source;
            // a separator after the previous file, so its end-of-file position stays its own
            src.push('\n');
            let base = src.len();
            src.push_str(&text);
            self.modules.files.push((base, shown.clone(), use_span.clone()));
            let (prog, diags) = parse_at(&text, base);
            self.diags.extend(diags);
            let mdir = rel.parent().map(Path::to_path_buf).unwrap_or_default();
            self.stack.push(id.clone());
            // recorded before expanding, so an import of the same file further down reuses it
            self.done.insert((intended.clone(), id.clone()), (prefix.clone(), Namespaces::new()));
            let (mut inner, inner_spaces) = self.expand(prog.items, &mdir, Some(&use_span), &inner_ns);
            self.stack.pop();
            self.done.insert((intended, id), (prefix.clone(), inner_spaces.clone()));
            if let Some(p) = &prefix {
                namespace::prefix_items(&mut inner, p);
            }
            visible(&prefix, &inner_spaces, &mut namespaces);
            for mut it in inner {
                match &mut it.kind {
                    // a path relative to this file (items of files it imports were rewritten there)
                    ast::ItemKind::Db { conn, dialect, .. } => {
                        let file = match types::Dialect::parse(&dialect.name) {
                            Some(types::Dialect::Sqlite) => conn != ":memory:",
                            Some(types::Dialect::Postgres) => pg::is_snapshot_path(conn),
                            None => false,
                        };
                        if !it.imported && file && !Path::new(conn.as_str()).is_absolute() {
                            *conn = mdir.join(&*conn).display().to_string();
                        }
                    }
                    ast::ItemKind::Alias { .. } | ast::ItemKind::Fn(_) | ast::ItemKind::TypeDef { .. } | ast::ItemKind::EnumDef { .. } | ast::ItemKind::Unsupported { .. } => {}
                    ast::ItemKind::Let { life: ast::LetLife::Cte, .. } => {}
                    _ => {
                        self.diags.push(
                            Diagnostic::error("E0210", "a file imported with `use` can only define things")
                                .primary(it.span.clone(), "not a definition")
                                .note("an imported file may declare databases and define aliases, `let`s, types and fns; statements, transactions, views and file-wide attributes belong in the main file")
                                .secondary(path_span.clone(), "imported here"),
                        );
                        continue;
                    }
                }
                it.imported = true;
                out.push(it);
            }
        }
        // a namespace named like a definition a plain import brought in
        for a in &aliases {
            if out.iter().any(|it| it.imported && namespace::defined_name(it) == Some(a.name.as_str())) {
                self.diags.push(Diagnostic::error("E0205", format!("`{}` is already a name of this file", a.name)).primary(a.span.clone(), "a file imported here defines it").help("import the file under another name"));
            }
        }
        // `lib.name` in this file's own items (imported ones were rewritten in their file)
        let mut mine: Vec<ast::Item> = Vec::new();
        let mut rest = Vec::new();
        for it in out {
            if it.imported {
                rest.push((mine.len(), it));
            }
            else {
                mine.push(it);
            }
        }
        namespace::qualify_items(&mut mine, &namespaces);
        // back in their order: imported items go where their `use` was
        let mut merged = Vec::with_capacity(mine.len() + rest.len());
        let mut mine = mine.into_iter();
        let mut done_mine = 0;
        for (before, it) in rest {
            while done_mine < before {
                merged.push(mine.next().expect("counted"));
                done_mine += 1;
            }
            merged.push(it);
        }
        merged.extend(mine);
        (merged, namespaces)
    }
}

pub fn compile(src: &str, file_name: &str, loader: &dyn SchemaLoader, opts: &Options) -> Compiled {
    let (mut prog, mut diags) = parse_at(src, 0);
    let mut modules = Modules::default();
    if prog.items.iter().any(|i| matches!(i.kind, ast::ItemKind::Use { .. })) {
        // the main file itself is on the stack: importing it back is a cycle
        let main_id = Path::new(file_name).file_name().and_then(|n| loader.read_module(&n.to_string_lossy()).ok()).map(|m| m.0);
        let mut imp = Importer { loader, modules: Modules { source: src.to_string(), files: Vec::new() }, done: Default::default(), taken: Default::default(), stack: main_id.into_iter().collect(), diags: Vec::new() };
        prog.items = imp.expand(std::mem::take(&mut prog.items), Path::new(""), None, "").0;
        diags.extend(imp.diags);
        modules = imp.modules;
    }
    let full_src = if modules.files.is_empty() { src } else { modules.source.as_str() };
    let syntax_errors: Vec<usize> = diags.iter().filter(|d| d.severity == Severity::Error).filter_map(|d| d.primary_span().map(|s| s.start)).collect();
    let mut checked = check::check(full_src, &prog, loader, &syntax_errors);
    if checked.loud_guards {
        for s in &mut checked.stmts {
            loud_guards(s);
        }
    }
    let statements: Vec<StmtSummary> = checked
        .stmts
        .iter()
        .map(|s| StmtSummary {
            span: s.span.clone(),
            db: s.db.clone(),
            cols: s.kind.result_cols().iter().map(|c| (c.name.clone(), c.expr.ty.clone())).collect(),
            one: s.one,
            export: s.export.as_ref().map(|e| e.name.clone()),
        })
        .collect();
    let lets = std::mem::take(&mut checked.lets);
    let repeated = repeated_statements(&checked.stmts, &checked.dbs);
    checked.diags.extend(repeated);
    let pending = std::mem::take(&mut checked.size_lints);
    let sized = size_lints(pending, &checked, checked.impact.or(opts.impact), loader);
    checked.diags.extend(sized);

    // lint levels: default, then file-wide attributes, then item attributes (innermost wins)
    for mut d in checked.diags {
        if let Code::Lint(lint) = d.code {
            let mut level = if opts.strict || checked.strict { lint.strict_level() } else { lint.default_level() };
            if level == Level::Pedantic {
                level = if opts.pedantic || checked.pedantic { Level::Warn } else { Level::Allow };
            }
            for (l, lv) in &checked.file_lints {
                if *l == lint {
                    level = *lv;
                }
            }
            if let Some(attrs) = d.item.and_then(|i| checked.item_lints.get(&i)) {
                for (l, lv) in attrs {
                    if *l == lint {
                        level = *lv;
                    }
                }
            }
            match level {
                Level::Allow | Level::Pedantic => continue,
                Level::Warn => d.severity = Severity::Warning,
                Level::Deny => d.severity = Severity::Error,
            }
        }
        diags.push(d);
    }
    diags.sort_by_key(|d| d.primary_span().map(|s| s.start).unwrap_or(usize::MAX));
    let mut seen = std::collections::HashSet::new();
    diags.retain(|d| seen.insert((d.code_str(), d.message.clone(), d.primary_span().map(|s| (s.start, s.end)))));

    // an exported fn of a file imported as `lib` is exported as `lib_name`, which may be the name
    // of another exported fn
    {
        let mut seen: std::collections::HashMap<(&str, &str), &diag::Span> = std::collections::HashMap::new();
        for s in &checked.stmts {
            if let Some(e) = &s.export {
                match seen.get(&(s.db.as_str(), e.name.as_str())) {
                    Some(first) => diags.push(
                        Diagnostic::error("E0205", format!("two exported fns are called `{}`", e.name))
                            .primary(s.span.clone(), "exported again here")
                            .secondary((*first).clone(), "first exported here")
                            .note("a fn of a file imported as `lib` is exported as `lib_name`")
                            .help("rename one of them"),
                    ),
                    None => {
                        seen.insert((s.db.as_str(), e.name.as_str()), &s.span);
                    }
                }
            }
        }
    }
    let mut outputs = Vec::new();
    if diags.iter().any(|d| d.severity == Severity::Error) {
        return Compiled { outputs, statements, lets, diags, modules };
    }
    let mut stmts = checked.stmts;
    let rewrites = optimizer::optimize(&mut stmts, opts.opt_level);
    if opts.explain_opt {
        diags.extend(rewrites.into_iter().map(|(span, what)| Diagnostic::named(Severity::Info, "opt", what).primary(span, "rewritten by the optimizer")));
    }
    diags.extend(validate_ddl(&stmts, &checked.dbs, loader));
    // `#allow(impact, "reason")` on an item exempts its statements from thresholds
    let allows_impact = |ls: &[(diag::Lint, Level)]| ls.iter().any(|(l, lv)| *l == diag::Lint::Impact && *lv == Level::Allow);
    let file_exempt = allows_impact(&checked.file_lints);
    let exempt = |item: usize| file_exempt || checked.item_lints.get(&item).is_some_and(|ls| allows_impact(ls));
    diags.extend(impact(&stmts, &checked.dbs, &checked.thresholds, checked.impact.or(opts.impact), loader, &exempt, opts.count_reads));
    diags.sort_by_key(|d| d.primary_span().map(|s| s.start).unwrap_or(usize::MAX));
    let has_errors = diags.iter().any(|d| d.severity == Severity::Error);
    if !has_errors {
        let sm = modules.source_map(file_name, src);
        let allows: Vec<String> = checked
            .allows
            .iter()
            .map(|(lint, reason, at)| {
                // an attribute in a file imported with `use` names its file
                let file = if *at > src.len() { format!(",\"file\":{}", json_str(sm.file_at(*at).0)) } else { String::new() };
                format!("{{\"lint\":{},\"reason\":{},\"line\":{}{file}}}", json_str(lint), json_str(reason), sm.line_col(*at).0)
            })
            .collect();
        for (name, dialect, conn) in &checked.dbs {
            let mut sql = format!("-- Generated by yqlc {} from {}. Do not edit.\n-- database: {name} ({dialect})\n", cli::VERSION, comment_safe(file_name));
            let mut queries = Vec::new();
            let mut n = 0;
            let mine: Vec<&ir::Stmt> = stmts.iter().filter(|s| &s.db == name).collect();
            for (k, s) in mine.iter().enumerate() {
                let text = generator(&checked.dbs, &s.db).statement(s);
                let starts_tx = s.tx.is_some() && (k == 0 || mine[k - 1].tx != s.tx);
                let ends_tx = s.tx.is_some() && mine.get(k + 1).is_none_or(|next| next.tx != s.tx);
                if starts_tx {
                    sql.push_str("\n-- transaction\nBEGIN;\n");
                }
                match &s.export {
                    None => {
                        n += 1;
                        if s.tx.is_some() {
                            sql.push_str(&format!("-- statement {n}\n{text}\n"));
                        }
                        else {
                            sql.push_str(&format!("\n-- statement {n}\n{text}\n"));
                        }
                    }
                    Some(e) => {
                        let kind = match &s.kind {
                            _ if !s.kind.result_cols().is_empty() => {
                                if s.one {
                                    "one"
                                }
                                else {
                                    "many"
                                }
                            }
                            ir::StmtKind::Insert(_) => "exec",
                            _ => "execrows",
                        };
                        sql.push_str(&format!("\n-- name: {} :{kind}\n", e.name));
                        if !e.params.is_empty() {
                            // an enum's values are in the manifest: the line stays split by `, ` and spaces
                            let ps: Vec<String> = e.params.iter().enumerate().map(|(i, p)| {
                                let ty = if p.ty.base.members().is_some() { format!("enum{}", if p.ty.nullable { "?" } else { "" }) } else { p.ty.to_string() };
                                format!("{}{} {} {ty}", generator(&checked.dbs, &s.db).mark(), i + 1, p.name)
                            }).collect();
                            sql.push_str(&format!("-- params: {}\n", ps.join(", ")));
                        }
                        sql.push_str(&format!("{text}\n"));
                        queries.push(manifest_query(e, kind, &text, s.kind.result_cols(), generator(&checked.dbs, &s.db).mark()));
                    }
                }
                if ends_tx {
                    sql.push_str("COMMIT;\n");
                }
            }
            let manifest = format!(
                "{{\"yqlc\":{},\"source\":{},\"database\":{},\"dialect\":{},\"strict\":{},\"queries\":[{}],\"allows\":[{}]}}\n",
                json_str(cli::VERSION),
                json_str(file_name),
                json_str(name),
                json_str(dialect),
                opts.strict || checked.strict,
                queries.join(","),
                allows.join(",")
            );
            // indented for people reading it; the text above is valid JSON by construction
            let manifest = pretty_json(&manifest) + "\n";
            outputs.push(DbOutput { name: name.clone(), dialect: dialect.clone(), conn: conn.clone(), sql, manifest });
        }
    }
    Compiled { outputs, statements, lets, diags, modules }
}

/// Renders all diagnostics plus a summary line, rustc style.
pub fn render_human(c: &Compiled, file_name: &str, src: &str, color: bool, allow_warnings: bool) -> String {
    let sm = c.modules.source_map(file_name, src);
    let mut out = String::new();
    for d in &c.diags {
        out.push_str(&diag::render(d, &sm, color));
        out.push('\n');
    }
    let (e, w) = (c.errors(), c.warnings());
    let plural = |n: usize, s: &str| format!("{n} {s}{}", if n == 1 { "" } else { "s" });
    if e > 0 || (w > 0 && !allow_warnings) {
        let mut parts = Vec::new();
        if e > 0 {
            parts.push(plural(e, "error"));
        }
        if w > 0 {
            parts.push(plural(w, "warning"));
        }
        out.push_str(&format!("error: could not compile `{file_name}` ({})\n", parts.join(", ")));
        if e == 0 {
            out.push_str("note: warnings are errors by default; pass --allow-warnings to build anyway, or silence a lint with #allow(lint, \"reason\")\n");
        }
    }
    else if w > 0 {
        out.push_str(&format!("warning: `{file_name}` compiled with {}\n", plural(w, "warning")));
    }
    out
}

fn ty_json(ty: &types::Ty) -> String {
    let base = ty.base.to_string();
    let max_len = match ty.base {
        types::Base::Str(Some(n)) => n.to_string(),
        _ => "null".to_string(),
    };
    // an enum's values, which the application may bind
    let values = match ty.base.members() {
        Some(m) => format!(",\"values\":[{}]", m.iter().map(|v| json_str(v)).collect::<Vec<_>>().join(",")),
        None => String::new(),
    };
    let base = if ty.base.members().is_some() { "enum".to_string() } else { base };
    format!("\"type\":{},\"nullable\":{},\"max_len\":{max_len}{values}", json_str(&base), ty.nullable)
}

fn manifest_query(e: &ir::Export, kind: &str, sql: &str, result: &[ir::OutCol], mark: char) -> String {
    let params: Vec<String> = e
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let range = p.range.map(|(lo, hi)| format!(",\"min\":{lo},\"max\":{hi}")).unwrap_or_default();
            format!("{{\"name\":{},\"placeholder\":\"{mark}{}\",{}{range}}}", json_str(&p.name), i + 1, ty_json(&p.ty))
        })
        .collect();
    let cols: Vec<String> = result.iter().map(|c| format!("{{\"name\":{},{}}}", json_str(&c.name), ty_json(&c.expr.ty))).collect();
    let doc = e.doc.as_deref().map(json_str).unwrap_or_else(|| "null".to_string());
    let rtype = e.result_type.as_deref().map(|t| format!(",\"type\":{}", json_str(t))).unwrap_or_default();
    format!(
        "{{\"name\":{},\"doc\":{doc},\"kind\":\"{kind}\",\"sql\":{},\"params\":[{}],\"columns\":[{}]{rtype}}}",
        json_str(&e.name),
        json_str(sql),
        params.join(","),
        cols.join(",")
    )
}

/// Indents compact JSON the way `serde_json::to_string_pretty` does (two spaces, `"key": value`,
/// empty arrays and objects as `[]` / `{}`), in one pass: parsing it into a `Value` first cost more
/// than the rest of the compile on large files. Whitespace outside strings is dropped.
fn pretty_json(compact: &str) -> String {
    let b = compact.as_bytes();
    let mut out = String::with_capacity(compact.len() + compact.len() / 2);
    let mut depth = 0usize;
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    };
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            b'"' => {
                // copy the string with its escapes
                let start = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                out.push_str(&compact[start..=i.min(b.len() - 1)]);
            }
            b'{' | b'[' => {
                let close = if c == b'{' { b'}' } else { b']' };
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if b.get(j) == Some(&close) {
                    out.push(c as char);
                    out.push(close as char);
                    i = j;
                }
                else {
                    out.push(c as char);
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(c as char);
            }
            b',' => {
                out.push(',');
                newline(&mut out, depth);
            }
            b':' => out.push_str(": "),
            c if c.is_ascii_whitespace() => {}
            _ => {
                // a number or literal: copy up to the next structural character
                let start = i;
                while i + 1 < b.len() && !matches!(b[i + 1], b',' | b'}' | b']' | b':') && !b[i + 1].is_ascii_whitespace() {
                    i += 1;
                }
                out.push_str(&compact[start..=i]);
            }
        }
        i += 1;
    }
    out
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    // most text needs no escape: copy it whole
    if !s.bytes().any(|b| b < 0x20 || b == b'"' || b == b'\\') {
        o.push_str(s);
        o.push('"');
        return o;
    }
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            // the short forms serde_json writes too
            '\u{8}' => o.push_str("\\b"),
            '\u{c}' => o.push_str("\\f"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// One JSON object per line (JSON Lines), for editors and CI.
pub fn render_json(c: &Compiled, file_name: &str, src: &str) -> String {
    let sm = c.modules.source_map(file_name, src);
    let span_json = |s: &diag::Span| {
        let (l1, c1) = sm.line_col(s.start);
        let (l2, c2) = sm.line_col(s.end);
        format!(
            "\"file\":{},\"byte_start\":{},\"byte_end\":{},\"line_start\":{l1},\"column_start\":{c1},\"line_end\":{l2},\"column_end\":{c2}",
            json_str(sm.file_at(s.start).0),
            s.start,
            s.end
        )
    };
    let mut out = String::new();
    for d in &c.diags {
        let labels: Vec<String> = d.labels.iter().map(|l| format!("{{{},\"label\":{},\"primary\":{}}}", span_json(&l.span), json_str(&l.msg), l.primary)).collect();
        let notes: Vec<String> = d.notes.iter().map(|n| json_str(n)).collect();
        let helps: Vec<String> = d
            .helps
            .iter()
            .map(|h| match &h.suggestion {
                Some(s) => {
                    let app = match s.applicability {
                        Applicability::MachineApplicable => "machine-applicable",
                        Applicability::MaybeIncorrect => "maybe-incorrect",
                        Applicability::HasPlaceholders => "has-placeholders",
                    };
                    format!("{{\"message\":{},\"replacement\":{},{},\"applicability\":\"{app}\"}}", json_str(&h.msg), json_str(&s.replacement), span_json(&s.span))
                }
                None => format!("{{\"message\":{}}}", json_str(&h.msg)),
            })
            .collect();
        let sev = match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        out.push_str(&format!(
            "{{\"severity\":\"{sev}\",\"code\":{},\"message\":{},\"spans\":[{}],\"notes\":[{}],\"helps\":[{}]}}\n",
            json_str(&d.code_str()),
            json_str(&d.message),
            labels.join(","),
            notes.join(","),
            helps.join(",")
        ));
    }
    out
}

/// Where each database's SQL goes for a given `-o` value.
pub fn output_paths(out: Option<&Path>, outputs: &[DbOutput]) -> Result<Vec<(PathBuf, usize)>, String> {
    let Some(out) = out else { return Ok(Vec::new()) };
    let as_dir = out.is_dir() || out.as_os_str().to_string_lossy().ends_with(['/', '\\']);
    if as_dir {
        // file names must not collide on case-insensitive file systems
        for (i, a) in outputs.iter().enumerate() {
            if let Some(b) = outputs[..i].iter().find(|b| b.name.eq_ignore_ascii_case(&a.name)) {
                return Err(format!("databases `{}` and `{}` would both be written to `{}.sql` on case-insensitive file systems; rename one of them", b.name, a.name, a.name.to_lowercase()));
            }
        }
        return Ok(outputs.iter().enumerate().map(|(i, o)| (out.join(format!("{}.sql", o.name)), i)).collect());
    }
    match outputs.len() {
        0 => Ok(Vec::new()),
        1 => Ok(vec![(out.to_path_buf(), 0)]),
        n => Err(format!("this file uses {n} databases, so `-o` must be a directory (end it with `/`) to get one .sql file per database")),
    }
}

/// Refuses output paths that would overwrite the source file or a database read at compile time.
pub fn check_output_targets(targets: &[PathBuf], input: &Path, base_dir: &Path, outputs: &[DbOutput]) -> Result<(), String> {
    let canon = |p: &Path| std::fs::canonicalize(p).ok();
    let mut protected: Vec<(PathBuf, String)> = Vec::new();
    if let Some(c) = canon(input) {
        protected.push((c, "the input file".to_string()));
    }
    for o in outputs {
        if types::Dialect::parse(&o.dialect) == Some(types::Dialect::Sqlite)
            && let Some(c) = canon(&base_dir.join(&o.conn)) {
                protected.push((c, format!("the database file of `{}`", o.name)));
            }
    }
    for t in targets {
        if let Some(c) = canon(t)
            && let Some((_, what)) = protected.iter().find(|(p, _)| *p == c) {
                return Err(format!("refusing to write `{}`: it is {what}", t.display()));
            }
    }
    Ok(())
}

/// The manifest written next to an output SQL file: `out/Music.sql` -> `out/Music.json`.
pub fn manifest_path(sql_path: &Path) -> PathBuf {
    sql_path.with_extension("json")
}

/// The SQL generator of the database `db` (a name of `dbs`: name, dialect, connection).
fn generator(dbs: &[(String, String, String)], db: &str) -> transpiler::Gen {
    let d = dbs.iter().find(|(n, _, _)| n == db).and_then(|(_, d, _)| types::Dialect::parse(d)).unwrap_or(types::Dialect::Sqlite);
    transpiler::Gen::new(d)
}

/// Runs each database's schema changes on an empty copy of its schema (docs/SPEC.md §10), and
/// reports the ones SQLite rejects.
fn validate_ddl(stmts: &[ir::Stmt], dbs: &[(String, String, String)], loader: &dyn SchemaLoader) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (name, dialect, conn) in dbs {
        let ddl: Vec<&ir::Stmt> = stmts.iter().filter(|s| s.db == *name && matches!(s.kind, ir::StmtKind::Ddl(_))).collect();
        if ddl.is_empty() || types::Dialect::parse(dialect) != Some(types::Dialect::Sqlite) {
            continue;
        }
        let sql: Vec<String> = ddl.iter().map(|s| transpiler::Gen::new(types::Dialect::Sqlite).stmt(&s.kind)).collect();
        match loader.validate_ddl(dialect, conn, &sql) {
            Ok(results) => {
                for (s, r) in ddl.iter().zip(results) {
                    if let Some(e) = r {
                        let label = if e.starts_with("SQLite rejects") { "rejected by SQLite" } else { "leaves something broken" };
                        let mut d = Diagnostic::error("E0504", e).primary(s.span.clone(), label).note("yqlc ran the schema changes of this file on an empty copy of the database's schema");
                        d.item = Some(s.item);
                        out.push(d);
                    }
                }
            }
            Err(e) => {
                let mut d = Diagnostic::named(Severity::Info, "ddl", "could not check the schema changes against SQLite").primary(ddl[0].span.clone(), e);
                d.item = Some(ddl[0].item);
                out.push(d);
            }
        }
    }
    out
}

/// `redundant_query`: a statement of the script that is the same as an earlier one, with nothing
/// written to the tables it reads in between, so it reads the same rows (a query), finds nothing
/// left to delete (a delete), or sets what is already set (an update of constants).
fn repeated_statements(stmts: &[ir::Stmt], dbs: &[(String, String, String)]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let script: Vec<&ir::Stmt> = stmts.iter().filter(|s| s.export.is_none()).collect();
    let texts: Vec<String> = script.iter().map(|s| generator(dbs, &s.db).statement(s)).collect();
    let repeatable = |s: &ir::Stmt, text: &str| {
        // the clock and raw SQL may give another result each time
        !text.contains("'now'")
            && !text.contains("now()")
            && !text.contains("random")
            && match &s.kind {
                ir::StmtKind::Select(_) | ir::StmtKind::Delete(_) => true,
                ir::StmtKind::Update(u) => u.sets.iter().all(|(_, e)| !e.has_column()),
                _ => false,
            }
    };
    let writes = |s: &ir::Stmt| -> Option<String> {
        match &s.kind {
            ir::StmtKind::Insert(i) => Some(i.table.clone()),
            ir::StmtKind::Update(u) => Some(u.table.clone()),
            ir::StmtKind::Delete(d) => Some(d.table.clone()),
            // a schema change may change what any statement does
            ir::StmtKind::Ddl(_) => Some(String::new()),
            ir::StmtKind::Select(_) => None,
        }
    };
    for k in 0..script.len() {
        let s = script[k];
        if !repeatable(s, &texts[k]) {
            continue;
        }
        let Some(j) = (0..k).rev().find(|&j| script[j].db == s.db && texts[j] == texts[k]) else { continue };
        let tables = s.tables();
        // writes in between (a statement's own write counts: a delete repeated finds nothing)
        let changed = script[j + 1..k].iter().filter(|x| x.db == s.db).filter_map(|x| writes(x)).any(|t| t.is_empty() || tables.contains(&t));
        if changed {
            continue;
        }
        let what = match &s.kind {
            ir::StmtKind::Select(_) => "it reads the same rows again",
            ir::StmtKind::Delete(_) => "the rows it deletes are gone already",
            _ => "it sets the same values again",
        };
        let mut d = Diagnostic::lint(diag::Lint::RedundantQuery, "this statement repeats an earlier one").primary(s.span.clone(), what).secondary(script[j].span.clone(), "the same statement");
        d = d.note("nothing is written to its tables in between");
        d.item = Some(s.item);
        out.push(d);
    }
    out
}

/// `#guards loud;`: marks every run-time guard in the statement, so no filter tests the bare value
/// first (`transpiler::prefilter`).
fn loud_guards(s: &mut ir::Stmt) {
    fn mark(e: &mut ir::TExpr) {
        if let ir::TKind::Guard { how, .. } = &mut e.kind {
            how.loud = true;
        }
        if let Some(sel) = e.subquery_mut() {
            sel.exprs_mut().into_iter().for_each(mark);
        }
        e.children_mut().into_iter().for_each(mark);
    }
    s.kind.exprs_mut().into_iter().for_each(mark);
    for c in &mut s.ctes {
        c.select.exprs_mut().into_iter().for_each(mark);
        c.values.iter_mut().flatten().flatten().for_each(mark);
    }
    if let ir::StmtKind::Ddl(ir::Ddl::CreateView { select, ctes, .. }) = &mut s.kind {
        select.exprs_mut().into_iter().for_each(mark);
        for c in ctes {
            c.select.exprs_mut().into_iter().for_each(mark);
        }
    }
}

/// Keeps the lints that apply only to large tables (`check::SizeLint`) whose table has more than
/// `check::LARGE_TABLE` rows. Sizes are read like impact counts: on SQLite by default, on servers
/// only when asked. A table the file changes or creates is not judged: its size now says nothing
/// about the table the statement will see.
fn size_lints(pending: Vec<check::SizeLint>, checked: &check::Checked, explicit: Option<bool>, loader: &dyn SchemaLoader) -> Vec<Diagnostic> {
    // the tables the file creates or changes, once (not per lint: files have thousands of each)
    let changed: std::collections::HashSet<(&str, &str)> = checked
        .stmts
        .iter()
        .filter_map(|s| match &s.kind {
            ir::StmtKind::Ddl(ir::Ddl::CreateTable(t)) => Some((s.db.as_str(), t.name.as_str())),
            // a trigger changes neither the table's rows nor its indexes
            ir::StmtKind::Ddl(ir::Ddl::CreateTrigger(_) | ir::Ddl::DropTrigger { .. }) => None,
            ir::StmtKind::Ddl(d) => Some((s.db.as_str(), d.table())),
            _ => None,
        })
        .collect();
    let touched = |db: &str, table: &str| changed.contains(&(db, table));
    let mut sizes: std::collections::HashMap<(String, String), Option<i64>> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for l in pending {
        if touched(&l.db, &l.table) {
            continue;
        }
        let Some((dialect, conn)) = checked.dbs.iter().find(|(n, _, _)| *n == l.db).map(|(_, d, c)| (d.as_str(), c.as_str())) else { continue };
        if !explicit.unwrap_or(types::Dialect::parse(dialect) == Some(types::Dialect::Sqlite)) {
            continue;
        }
        let rows = *sizes.entry((l.db.clone(), l.table.clone())).or_insert_with(|| loader.count(dialect, conn, &format!("SELECT count(*) FROM {}", transpiler::quote_ident(&l.table))).ok());
        if let Some(n) = rows.filter(|n| *n > check::LARGE_TABLE) {
            out.push(l.diag.note(format!("`{}` has {n} rows", l.table)));
        }
    }
    out
}

/// Counts the rows each write would touch, on databases where that is allowed, and turns the
/// counts into `info` diagnostics, or warnings/errors when they cross a threshold.
fn impact(stmts: &[ir::Stmt], dbs: &[(String, String, String)], thresholds: &[check::Threshold], explicit: Option<bool>, loader: &dyn SchemaLoader, exempt: &dyn Fn(usize) -> bool, count_reads: bool) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    // tables the script changes (shape or rows): the live database does not show the change
    let mut changed: Vec<(String, String)> = Vec::new();
    let mut created: Vec<(String, String)> = Vec::new();
    // exported fns run later, at a time the compiler cannot know, so only the script is counted
    for s in stmts.iter().filter(|s| s.export.is_none()) {
        let is_write = !matches!(s.kind, ir::StmtKind::Select(_) | ir::StmtKind::Ddl(_)) || matches!(s.kind, ir::StmtKind::Ddl(ir::Ddl::Drop { .. } | ir::Ddl::Truncate { .. }));
        let tables = s.tables();
        let stale = tables.iter().find(|t| changed.iter().any(|(d, c)| *d == s.db && c == *t)).cloned();
        // a table the script created holds only rows the script put there: nothing to count
        let on_new = tables.iter().any(|t| created.iter().any(|(d, c)| *d == s.db && c == t));
        if let ir::StmtKind::Ddl(d) = &s.kind {
            if let ir::Ddl::CreateTable(t) = d {
                created.push((s.db.clone(), t.name.clone()));
            }
            else if !matches!(d, ir::Ddl::AddIndex { .. } | ir::Ddl::CreateTrigger(_) | ir::Ddl::DropTrigger { .. }) {
                changed.push((s.db.clone(), d.table().to_string()));
            }
        }
        if on_new {
            continue;
        }
        if let Some(t) = stale.clone().filter(|_| is_write) {
            // the count would describe the database as it is now, not as the script leaves it
            let guarded = !exempt(s.item) && !thresholds.is_empty();
            let severity = if guarded { Severity::Warning } else { Severity::Info };
            let mut d = Diagnostic::named(severity, "impact", "the rows this statement affects cannot be counted")
                .primary(s.span.clone(), format!("`{t}` is changed earlier in this script"))
                .note("counts are taken on the database as it is now, before the script runs");
            if guarded {
                d = d.help("the `#warn` / `#deny` thresholds cannot be checked for it; run the earlier changes first, or exempt it with `#allow(impact, \"<why>\")`");
            }
            d.item = Some(s.item);
            out.push(d);
            continue;
        }
        let Some((dialect, conn)) = dbs.iter().find(|(n, _, _)| *n == s.db).map(|(_, d, c)| (d.as_str(), c.as_str())) else { continue };
        // on by default for local SQLite files; servers are only queried when asked to
        let enabled = explicit.unwrap_or(types::Dialect::parse(dialect) == Some(types::Dialect::Sqlite));
        if !enabled {
            continue;
        }
        if count_reads && matches!(s.kind, ir::StmtKind::Select(_)) && stale.is_none() {
            let mut kind = s.kind.clone();
            if kind.exprs_mut().into_iter().any(|e| e.has_param()) {
                continue;
            }
            let sql = generator(dbs, &s.db).statement(s);
            let count = format!("SELECT COUNT(*) FROM ({})", sql.trim_end().trim_end_matches(';'));
            if let Ok(n) = loader.count(dialect, conn, &count) {
                let mut d = Diagnostic::named(Severity::Info, "rows", format!("this query returns {n} row{}", if n == 1 { "" } else { "s" })).primary(s.span.clone(), format!("returns {n} row{}", if n == 1 { "" } else { "s" }));
                d.item = Some(s.item);
                out.push(d);
            }
            continue;
        }
        let Some((count_sql, total_sql)) = generator(dbs, &s.db).impact_count(s) else { continue };
        let mut kind = s.kind.clone();
        if kind.exprs_mut().into_iter().any(|e| e.has_param()) {
            // depends on run-time parameters, so there is nothing to count at compile time
            continue;
        }
        let (verb, table) = match &s.kind {
            ir::StmtKind::Update(u) => ("update", u.table.as_str()),
            ir::StmtKind::Delete(d) => ("delete", d.table.as_str()),
            ir::StmtKind::Insert(i) => ("insert", i.table.as_str()),
            ir::StmtKind::Ddl(ir::Ddl::Drop { table }) => ("drop", table.as_str()),
            ir::StmtKind::Ddl(ir::Ddl::Truncate { table }) => ("truncate", table.as_str()),
            ir::StmtKind::Ddl(_) | ir::StmtKind::Select(_) => continue,
        };
        let counts = loader.count(dialect, conn, &count_sql).and_then(|n| loader.count(dialect, conn, &total_sql).map(|t| (n, t)));
        let (rows, total) = match counts {
            Ok(c) => c,
            Err(e) => {
                let mut d = Diagnostic::named(Severity::Info, "impact", format!("could not count the rows this {verb} affects")).primary(s.span.clone(), e);
                d.item = Some(s.item);
                out.push(d);
                continue;
            }
        };
        let plural = if rows == 1 { "" } else { "s" };
        let message = match verb {
            "insert" => format!("this insert adds {rows} row{plural} to `{table}`"),
            "drop" => format!("dropping `{table}` deletes its {rows} row{plural}"),
            "truncate" => format!("this truncate deletes all {rows} row{plural} of `{table}`"),
            v => format!("this {v} affects {rows} row{plural} of `{table}`"),
        };
        let ratio = if total > 0 { rows as f64 / total as f64 } else { 0.0 };
        let label = if verb == "insert" { format!("{rows} new rows; the table has {total}") } else { format!("{rows} of {total} rows ({:.1}%)", ratio * 100.0) };
        let mut severity = Severity::Info;
        let mut crossed: Vec<&str> = Vec::new();
        for t in thresholds.iter().filter(|_| !exempt(s.item)) {
            // ratios compare with the rows already in the table; for inserts only `rows` applies
            let over = if t.rows { rows as f64 > t.value } else { verb != "insert" && ratio > t.value };
            if over {
                crossed.push(&t.text);
                severity = severity.max(if t.deny { Severity::Error } else { Severity::Warning });
            }
        }
        let mut d = Diagnostic::named(severity, "impact", message).primary(s.span.clone(), label);
        for c in crossed {
            d = d.note(format!("exceeds `{c}`"));
        }
        if severity != Severity::Info {
            d = d.help(if matches!(verb, "drop" | "truncate") { "raise the threshold, or exempt this statement with `#allow(impact, \"<why>\")`, if this is intended" } else { "narrow the `.where(...)`, or raise the threshold if this is intended" });
        }
        d.item = Some(s.item);
        out.push(d);
    }
    out
}

#[cfg(test)]
mod pretty_json_tests {
    #[test]
    fn indents_like_serde() {
        for compact in [
            r#"{"a":1,"b":[],"c":{},"d":[1,-25,true,false,null],"e":{"f":"x\"y\\z","g":[{"h":"[{,:}]"}]},"i":"é ünicode"}"#,
            r#"[]"#,
            r#"{"yqlc":"0.1.0","queries":[{"name":"f","doc":null,"params":[{"name":"x","min":-5,"max":10}],"columns":[]}],"allows":[]}"#,
        ] {
            let serde = serde_json::to_string_pretty(&serde_json::from_str::<serde_json::Value>(compact).unwrap()).unwrap();
            assert_eq!(super::pretty_json(compact), serde, "{compact}");
        }
        // every escape `json_str` writes reads back the same way serde writes it
        let all: String = (0u32..0x250).filter_map(char::from_u32).chain(['\u{2028}', '\u{2029}', '😀']).collect();
        let compact = format!("{{\"s\":{}}}", super::json_str(&all));
        let serde = serde_json::to_string_pretty(&serde_json::from_str::<serde_json::Value>(&compact).unwrap()).unwrap();
        assert_eq!(super::pretty_json(&compact), serde);
    }
}
