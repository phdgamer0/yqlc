//! `yqlc lsp`: a language server over stdio. It publishes the compiler's diagnostics, offers
//! their suggestions as quick fixes, and explains error codes and lints on hover.
//!
//! Only the small part of LSP that this needs is implemented, with plain JSON values.
use crate::diag::{Applicability, Diagnostic, Severity, Span};
use crate::{FsLoader, Options, compile};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::mpsc;

/// How positions are counted in a line: UTF-16 code units (the LSP default) or bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    Utf16,
    Utf8,
}

/// What a statement returns, for a hover.
fn result_md(st: &crate::StmtSummary, doc: &Doc) -> String {
    let mut md = String::new();
    if let Some(n) = &st.export {
        md.push_str(&format!("exported as `{n}`\n\n"));
    }
    if st.cols.is_empty() {
        md.push_str("returns no rows");
    }
    else {
        let cols: Vec<String> = st.cols.iter().map(|(n, t)| format!("    {n}: {t},")).collect();
        md.push_str(&format!("returns {}:\n\n```yql\n{{\n{}\n}}\n```", if st.one { "at most one row" } else { "rows" }, cols.join("\n")));
    }
    let stmt = &doc.text[st.span.clone()];
    if let Some((_, c)) = doc.counts.iter().find(|(s, _)| s == stmt) {
        md.push_str(&format!("\n\ncounted when the file was opened or saved: {c}"));
    }
    md
}

/// Converts between byte offsets and LSP positions in one text.
pub struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
    enc: Encoding,
}

impl<'a> Lines<'a> {
    pub fn new(text: &'a str, enc: Encoding) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Lines { text, starts, enc }
    }

    pub fn position(&self, offset: usize) -> Value {
        let offset = offset.min(self.text.len());
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let start = self.starts[line];
        let mut end = offset;
        while !self.text.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = &self.text[start..end];
        let character = match self.enc {
            Encoding::Utf8 => prefix.len(),
            Encoding::Utf16 => prefix.encode_utf16().count(),
        };
        json!({ "line": line, "character": character })
    }

    pub fn range(&self, span: &Span) -> Value {
        json!({ "start": self.position(span.start), "end": self.position(span.end) })
    }

    /// The byte offset of an LSP position, clamped to the text.
    pub fn offset(&self, pos: &Value) -> usize {
        let line = pos["line"].as_u64().unwrap_or(0) as usize;
        let character = pos["character"].as_u64().unwrap_or(0) as usize;
        let Some(&start) = self.starts.get(line) else { return self.text.len() };
        let end = self.starts.get(line + 1).map_or(self.text.len(), |e| e - 1);
        let line_text = &self.text[start..end];
        let mut units = 0;
        for (i, c) in line_text.char_indices() {
            if units >= character {
                return start + i;
            }
            units += match self.enc {
                Encoding::Utf8 => c.len_utf8(),
                Encoding::Utf16 => c.len_utf16(),
            };
        }
        end
    }
}

/// `file:///a/b%20c.yql` -> `/a/b c.yql`
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(b) = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
        }
        else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let mut s = String::from_utf8(out).ok()?;
    // Windows: `file:///C:/x` -> `C:/x`
    if s.len() > 2 && s.as_bytes()[0] == b'/' && s.as_bytes()[2] == b':' {
        s.remove(0);
    }
    Some(PathBuf::from(s))
}

struct Doc {
    text: String,
    /// The diagnostics of the last compile of `text`.
    diags: Vec<Diagnostic>,
    /// The fired statements of the last compile of `text`.
    stmts: Vec<crate::StmtSummary>,
    /// Row counts from the last compile that counted (on open and save): the text of the
    /// statement and what was counted. Kept while the document is edited.
    counts: Vec<(String, String)>,
    /// The columns of the `let`s and views of the last compile.
    lets: Vec<(String, Vec<(String, crate::types::Ty)>)>,
}

pub struct Server {
    docs: HashMap<String, Doc>,
    enc: Encoding,
    out: Box<dyn Write>,
    snippets: bool,
    /// The client re-asks for inlay hints when told (`workspace/inlayHint/refresh`).
    hint_refresh: bool,
    /// Requests sent to the client so far.
    requests: u64,
    /// Introspected schemas by database file, with the modification time they were read at.
    schemas: HashMap<PathBuf, (Option<std::time::SystemTime>, crate::schema::Schema)>,
}

fn severity(s: Severity) -> u8 {
    match s {
        Severity::Error => 1,
        Severity::Warning => 2,
        Severity::Info => 3,
    }
}

impl Server {
    pub fn new(out: Box<dyn Write>) -> Self {
        Server { docs: HashMap::new(), enc: Encoding::Utf16, out, snippets: false, hint_refresh: false, requests: 0, schemas: HashMap::new() }
    }

    fn send(&mut self, msg: Value) {
        let body = msg.to_string();
        // a closed client ends the session; there is nobody left to report the error to
        let _ = write!(self.out, "Content-Length: {}\r\n\r\n{body}", body.len());
        let _ = self.out.flush();
    }

    fn reply(&mut self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn reply_error(&mut self, id: &Value, code: i64, message: &str) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
    }

    /// Handles one message. Returns false after `exit`.
    pub fn handle(&mut self, msg: &Value) -> bool {
        // a response to a request of ours (`workspace/inlayHint/refresh`): nothing to do
        if msg.get("method").is_none() {
            return true;
        }
        let method = msg["method"].as_str().unwrap_or("");
        let id = msg.get("id").cloned();
        let params = &msg["params"];
        match (method, id) {
            ("initialize", Some(id)) => {
                let offered = params["capabilities"]["general"]["positionEncodings"].as_array();
                if offered.is_some_and(|a| a.iter().any(|e| e == "utf-8")) {
                    self.enc = Encoding::Utf8;
                }
                let enc = if self.enc == Encoding::Utf8 { "utf-8" } else { "utf-16" };
                self.snippets = params["capabilities"]["textDocument"]["completion"]["completionItem"]["snippetSupport"] == true;
                self.hint_refresh = params["capabilities"]["workspace"]["inlayHint"]["refreshSupport"] == true;
                self.reply(
                    &id,
                    json!({
                        "capabilities": {
                            "positionEncoding": enc,
                            "textDocumentSync": { "openClose": true, "change": 1, "save": { "includeText": true } },
                            "codeActionProvider": { "codeActionKinds": ["quickfix"] },
                            "hoverProvider": true,
                            "completionProvider": { "triggerCharacters": [".", "#", "("] },
                            "documentFormattingProvider": true,
                            "inlayHintProvider": true,
                        },
                        "serverInfo": { "name": "yqlc", "version": crate::cli::VERSION },
                    }),
                );
            }
            ("shutdown", Some(id)) => self.reply(&id, Value::Null),
            ("exit", _) => return false,
            ("textDocument/didOpen", _) => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                let text = params["textDocument"]["text"].as_str().unwrap_or("").to_string();
                self.docs.insert(uri.clone(), Doc { text, diags: Vec::new(), stmts: Vec::new(), counts: Vec::new(), lets: Vec::new() });
                self.check(&uri, true);
            }
            ("textDocument/didChange", _) => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                // full sync: the last change holds the whole text
                if let (Some(doc), Some(text)) = (self.docs.get_mut(&uri), params["contentChanges"].as_array().and_then(|c| c.last()).and_then(|c| c["text"].as_str())) {
                    doc.text = text.to_string();
                    // counting queries the database: not on every keystroke
                    self.check(&uri, false);
                }
            }
            ("textDocument/didSave", _) => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                if let Some(doc) = self.docs.get_mut(&uri) {
                    if let Some(text) = params["text"].as_str() {
                        doc.text = text.to_string();
                    }
                    // the database may have changed, so check again even if the text did not
                    self.check(&uri, true);
                }
            }
            ("textDocument/didClose", _) => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                self.docs.remove(&uri);
                self.send(json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": uri, "diagnostics": [] } }));
            }
            ("textDocument/codeAction", Some(id)) => {
                let r = self.code_actions(params);
                self.reply(&id, r);
            }
            ("textDocument/completion", Some(id)) => {
                let r = self.completion(params);
                self.reply(&id, r);
            }
            ("textDocument/hover", Some(id)) => {
                let r = self.hover(params);
                self.reply(&id, r);
            }
            ("textDocument/inlayHint", Some(id)) => {
                let r = self.inlay_hints(params);
                self.reply(&id, r);
            }
            ("textDocument/formatting", Some(id)) => match self.formatting(params) {
                Ok(edits) => self.reply(&id, edits),
                // -32803: the request failed; the document is left as it is
                Err(e) => self.reply_error(&id, -32803, &e),
            },
            (_, Some(id)) => self.reply_error(&id, -32601, &format!("method `{method}` is not supported")),
            // other notifications ($/cancelRequest, initialized, …) need no answer
            (_, None) => {}
        }
        true
    }

    /// `yqlc fmt` of an open document, with the `yqlfmt.toml` that applies to its file: one edit
    /// that replaces the whole text, or none when it is formatted already.
    fn formatting(&self, params: &Value) -> Result<Value, String> {
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        let doc = self.docs.get(uri).ok_or("the document is not open")?;
        let path = uri_to_path(uri);
        let mut cfg = match path.as_deref().and_then(crate::fmt::Config::find) {
            Some(p) => crate::fmt::Config::parse(&std::fs::read_to_string(&p).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", p.display()))?,
            None => crate::fmt::Config::default(),
        };
        // the editor's tab size, unless the project says otherwise
        if path.as_deref().and_then(crate::fmt::Config::find).is_none()
            && let Some(n) = params["options"]["tabSize"].as_u64().filter(|n| (1..=16).contains(n))
        {
            cfg.indent_width = n as usize;
        }
        let lang = path.as_deref().and_then(crate::fmt::Lang::of).unwrap_or(crate::fmt::Lang::Yql);
        let out = crate::fmt::format(&doc.text, lang, &cfg)?;
        if out == doc.text {
            return Ok(json!([]));
        }
        let end = Lines::new(&doc.text, self.enc).position(doc.text.len());
        Ok(json!([{ "range": { "start": { "line": 0, "character": 0 }, "end": end }, "newText": out }]))
    }

    /// The row counts of the statements, after their `!`: `3 of 3503 rows`.
    fn inlay_hints(&self, params: &Value) -> Value {
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        let Some(doc) = self.docs.get(uri) else { return json!([]) };
        let lines = Lines::new(&doc.text, self.enc);
        let mut out = Vec::new();
        // a statement written twice has a count per place, in order
        let mut from: HashMap<&str, usize> = HashMap::new();
        for (stmt, label) in &doc.counts {
            let start = from.get(stmt.as_str()).copied().unwrap_or(0);
            let Some(i) = doc.text.get(start..).and_then(|t| t.find(stmt.as_str())).map(|i| i + start) else { continue };
            let mut end = i + stmt.len();
            from.insert(stmt, end);
            if doc.text[end..].starts_with('!') {
                end += 1;
            }
            out.push(json!({
                "position": lines.position(end),
                "label": label,
                "paddingLeft": true,
                "tooltip": "counted on the database as it is now, when the file was opened or saved",
            }));
        }
        Value::Array(out)
    }

    /// Compiles a document and publishes its diagnostics. `count`: also count the rows each
    /// statement of the script reads or writes (on SQLite), for the inlay hints.
    fn check(&mut self, uri: &str, count: bool) {
        let Some(doc) = self.docs.get_mut(uri) else { return };
        let path = uri_to_path(uri);
        let file_name = path.as_ref().map_or_else(|| uri.to_string(), |p| p.display().to_string());
        // database paths are relative to the .yql file; an unsaved file has no directory
        let base_dir = path.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf()).unwrap_or_default();
        // row counts query the database: only when asked (open, save), on SQLite unless the file asks
        let opts = if count { Options { impact: None, count_reads: true, ..Options::default() } } else { Options { impact: Some(false), ..Options::default() } };
        let text = doc.text.clone();
        let compiled = match std::panic::catch_unwind(|| compile(&text, &file_name, &FsLoader { base_dir }, &opts)) {
            Ok(c) => c,
            Err(_) => {
                eprintln!("yqlc lsp: the compiler panicked on `{file_name}`");
                return;
            }
        };
        // positions in files imported with `use` are shown at the `use`
        let mut diags = compiled.modules.in_main_file(&compiled.diags, text.len());
        doc.stmts = compiled.statements.iter().filter(|s| s.span.end <= text.len()).cloned().collect();
        doc.lets = compiled.lets.clone();
        // counts become inlay hints, not diagnostics (a count over a threshold stays one)
        let counted = |d: &Diagnostic| d.severity == Severity::Info && matches!(d.code_str().as_str(), "impact" | "rows");
        if count {
            doc.counts = diags
                .iter()
                .filter(|d| counted(d))
                .filter_map(|d| {
                    let sp = d.primary_span()?;
                    let label = d.labels.iter().find(|l| l.primary).map(|l| l.msg.clone())?;
                    Some((text.get(sp.clone())?.to_string(), label))
                })
                .collect();
        }
        diags.retain(|d| !counted(d));
        doc.diags = diags;
        let lines = Lines::new(&doc.text, self.enc);
        let out: Vec<Value> = doc.diags.iter().map(|d| to_lsp(d, &lines, uri)).collect();
        self.send(json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": uri, "diagnostics": out } }));
        if count && self.hint_refresh {
            self.requests += 1;
            let id = format!("yqlc-{}", self.requests);
            self.send(json!({ "jsonrpc": "2.0", "id": id, "method": "workspace/inlayHint/refresh" }));
        }
    }

    fn code_actions(&self, params: &Value) -> Value {
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        let Some(doc) = self.docs.get(uri) else { return json!([]) };
        let lines = Lines::new(&doc.text, self.enc);
        let (lo, hi) = (lines.offset(&params["range"]["start"]), lines.offset(&params["range"]["end"]));
        let mut actions = Vec::new();
        for d in &doc.diags {
            let Some(sp) = d.primary_span() else { continue };
            if sp.end < lo || sp.start > hi {
                continue;
            }
            for h in &d.helps {
                let Some(s) = &h.suggestion else { continue };
                if s.applicability == Applicability::HasPlaceholders {
                    continue;
                }
                actions.push(json!({
                    "title": h.msg,
                    "kind": "quickfix",
                    "isPreferred": s.applicability == Applicability::MachineApplicable,
                    "diagnostics": [to_lsp(d, &lines, uri)],
                    "edit": { "changes": { uri: [{ "range": lines.range(&s.span), "newText": s.replacement }] } },
                }));
            }
        }
        Value::Array(actions)
    }

    /// What the document declares, with schemas read through the cache.
    fn ctx(&mut self, uri: &str) -> Option<crate::ide::Ctx> {
        let text = self.docs.get(uri)?.text.clone();
        let base_dir = uri_to_path(uri).and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
        let schemas = &mut self.schemas;
        let dir = base_dir.clone();
        Some(crate::ide::Ctx::with_imports(&text, &dir, &mut |dialect, conn| {
            if dialect != "sqlite" {
                return None;
            }
            let path = base_dir.join(conn);
            let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if let Some((t, s)) = schemas.get(&path)
                && *t == mtime
            {
                return Some(s.clone());
            }
            let s = crate::schema::introspect_sqlite(&path).ok()?;
            schemas.insert(path, (mtime, s.clone()));
            Some(s)
        }))
    }

    fn completion(&mut self, params: &Value) -> Value {
        use crate::ide::Kind;
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
        let Some(ctx) = self.ctx(&uri) else { return json!([]) };
        let Some(doc) = self.docs.get(&uri) else { return json!([]) };
        let at = Lines::new(&doc.text, self.enc).offset(&params["position"]);
        let items: Vec<Value> = crate::ide::complete(&doc.text, at, &ctx)
            .into_iter()
            .map(|it| {
                let kind = match it.kind {
                    Kind::Keyword | Kind::Directive => 14,
                    Kind::Database => 9,
                    Kind::Table => 22,
                    Kind::Column => 5,
                    Kind::Method => 2,
                    Kind::Function => 3,
                    Kind::Type => 7,
                    Kind::Alias => 6,
                    Kind::Lint => 21,
                };
                let mut v = json!({ "label": it.label, "kind": kind, "detail": it.detail });
                if let Some(d) = it.doc {
                    v["documentation"] = json!({ "kind": "markdown", "value": d });
                }
                if let (true, Some(s)) = (self.snippets, it.snippet) {
                    v["insertText"] = json!(s);
                    v["insertTextFormat"] = json!(2);
                }
                v
            })
            .collect();
        Value::Array(items)
    }

    fn hover(&mut self, params: &Value) -> Value {
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
        let ctx = self.ctx(&uri);
        let Some(doc) = self.docs.get(&uri) else { return Value::Null };
        let lines = Lines::new(&doc.text, self.enc);
        let at = lines.offset(&params["position"]);
        // the `!` of a statement: what it returns
        if doc.text.get(at..).is_some_and(|t| t.starts_with('!'))
            && let Some(st) = doc.stmts.iter().find(|st| doc.text.get(st.span.end..at).is_some_and(|gap| gap.trim().is_empty()))
        {
            let md = result_md(st, doc);
            return json!({ "contents": { "kind": "markdown", "value": md }, "range": lines.range(&(at..at + 1)) });
        }
        // the meaning of the name under the cursor, then any diagnostic there
        let info = ctx.as_ref().and_then(|c| crate::ide::hover(&doc.text, at, c)).map(|(s, i)| {
            // a `let` or view: also its columns, as the compiler typed them
            let name = doc.text.get(s.clone()).unwrap_or("");
            match doc.lets.iter().find(|(n, _)| n == name) {
                Some((_, cols)) if !cols.is_empty() => {
                    let cols: Vec<String> = cols.iter().map(|(n, t)| format!("    {n}: {t},")).collect();
                    (s, format!("{i}\n\nits rows:\n\n```yql\n{{\n{}\n}}\n```", cols.join("\n")))
                }
                _ => (s, i),
            }
        });
        // in a statement: what the statement returns (after the doc of a method called there)
        let stmt = doc.stmts.iter().find(|st| st.span.start <= at && at < st.span.end);
        let info = match (info, stmt) {
            (Some((sp, i)), Some(st)) if sp.start > 0 && doc.text[..sp.start].ends_with('.') && doc.text[sp.end..].starts_with('(') => Some((sp, format!("{i}\n\n---\n\nthe statement {}", result_md(st, doc)))),
            (Some(x), _) => Some(x),
            (None, Some(st)) => Some((st.span.clone(), result_md(st, doc))),
            (None, None) => None,
        };

        // the innermost diagnostic under the cursor
        let hit = doc.diags.iter().filter_map(|d| d.primary_span().map(|s| (d, s))).filter(|(_, s)| s.start <= at && at <= s.end).min_by_key(|(_, s)| s.end - s.start);
        if let Some((d, s)) = hit {
            let code = d.code_str();
            let long = crate::explain::explain(&code).map(str::to_string).or_else(|| crate::explain::explain_lint(&code));
            let mut md = format!("**{code}**: {}", d.message);
            if let Some(l) = long {
                md.push_str(&format!("\n\n```text\n{l}\n```"));
            }
            if let Some((_, i)) = &info {
                md = format!("{i}\n\n---\n\n{md}");
            }
            return json!({ "contents": { "kind": "markdown", "value": md }, "range": lines.range(&s) });
        }
        if let Some((s, i)) = info {
            return json!({ "contents": { "kind": "markdown", "value": i }, "range": lines.range(&s) });
        }
        // a lint name or error code written in the source, e.g. in `#allow(cross_join, "…")`
        let bytes = doc.text.as_bytes();
        let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        let (mut a, mut b) = (at, at);
        while a > 0 && is_word(bytes[a - 1]) {
            a -= 1;
        }
        while b < bytes.len() && is_word(bytes[b]) {
            b += 1;
        }
        let word = &doc.text[a..b];
        let text = crate::explain::explain_lint(word).or_else(|| crate::explain::explain(word).map(str::to_string));
        match text {
            Some(t) => json!({ "contents": { "kind": "markdown", "value": format!("**{word}**\n\n```text\n{t}\n```") }, "range": lines.range(&(a..b)) }),
            None => Value::Null,
        }
    }
}

fn to_lsp(d: &Diagnostic, lines: &Lines, uri: &str) -> Value {
    let span = d.primary_span().unwrap_or(0..0);
    let mut message = d.message.clone();
    if let Some(l) = d.labels.iter().find(|l| l.primary && !l.msg.is_empty()) {
        message.push_str(&format!("\n{}", l.msg));
    }
    for n in &d.notes {
        message.push_str(&format!("\nnote: {n}"));
    }
    for h in &d.helps {
        message.push_str(&format!("\nhelp: {}", h.msg));
    }
    let related: Vec<Value> = d.labels.iter().filter(|l| !l.primary).map(|l| json!({ "location": { "uri": uri, "range": lines.range(&l.span) }, "message": l.msg })).collect();
    let mut v = json!({
        "range": lines.range(&span),
        "severity": severity(d.severity),
        "code": d.code_str(),
        "source": "yqlc",
        "message": message,
    });
    if !related.is_empty() {
        v["relatedInformation"] = Value::Array(related);
    }
    if d.code_str().starts_with("unused_") {
        v["tags"] = json!([1]);
    }
    v
}

/// Reads one `Content-Length` framed message. `None` at the end of input.
fn read_message(r: &mut impl BufRead) -> Option<Result<Value, String>> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let Some(len) = len else { return Some(Err("a message without Content-Length".into())) };
    // an absurd length would abort on allocation: end the session like a broken stream
    if len > 64 << 20 {
        eprintln!("yqlc lsp: message of {len} bytes is too large");
        return None;
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    Some(serde_json::from_slice(&body).map_err(|e| e.to_string()))
}

/// Runs the server on stdin/stdout until `exit` or the end of input.
pub fn run() {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut input = BufReader::new(std::io::stdin().lock());
        while let Some(m) = read_message(&mut input) {
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    let mut server = Server::new(Box::new(std::io::stdout()));
    while let Ok(first) = rx.recv() {
        // While typing, changes arrive faster than they compile: only the newest text of each
        // document is checked. Other messages keep their order.
        let mut batch = vec![first];
        batch.extend(rx.try_iter());
        let last_change: HashMap<String, usize> = batch
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.as_ref().ok().filter(|m| m["method"] == "textDocument/didChange").map(|m| (m["params"]["textDocument"]["uri"].as_str().unwrap_or("").to_string(), i)))
            .collect();
        for (i, m) in batch.into_iter().enumerate() {
            let m = match m {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("yqlc lsp: {e}");
                    continue;
                }
            };
            if m["method"] == "textDocument/didChange" && last_change.get(m["params"]["textDocument"]["uri"].as_str().unwrap_or("")) != Some(&i) {
                continue;
            }
            if !server.handle(&m) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_round_trip_in_both_encodings() {
        let text = "ab\nçé𝄞x\n";
        for enc in [Encoding::Utf16, Encoding::Utf8] {
            let l = Lines::new(text, enc);
            for off in [0, 1, 3, 5, 7, 11, 12, 13] {
                assert_eq!(l.offset(&l.position(off)), off, "{enc:?} {off}");
            }
        }
        let l = Lines::new(text, Encoding::Utf16);
        assert_eq!(l.position(11), json!({ "line": 1, "character": 4 }));
        assert_eq!(Lines::new(text, Encoding::Utf8).position(11), json!({ "line": 1, "character": 8 }));
    }

    #[test]
    fn file_uris() {
        assert_eq!(uri_to_path("file:///home/a%20b/x.yql"), Some(PathBuf::from("/home/a b/x.yql")));
        assert_eq!(uri_to_path("file:///C:/x.yql"), Some(PathBuf::from("C:/x.yql")));
        assert_eq!(uri_to_path("untitled:1"), None);
    }

    #[test]
    fn framing() {
        let mut r = std::io::Cursor::new(b"Content-Length: 2\r\n\r\n{}Content-Length: 4\r\n\r\nnull".to_vec());
        assert_eq!(read_message(&mut r), Some(Ok(json!({}))));
        assert_eq!(read_message(&mut r), Some(Ok(Value::Null)));
        assert_eq!(read_message(&mut r), None);
    }
}
