//! The SQL formatter (SQLite's syntax). It reads tokens, not a full grammar: a statement that does
//! not fit in the width gets one clause per line (`SELECT`, `FROM`, `WHERE`, …), lists one item per
//! line, conditions a line per `AND` / `OR`, and subqueries and `CASE … END` their own indentation.
//! `CREATE TRIGGER` statements stay on one line, like yqlc writes them, so tools that split a
//! script at `;` and a line break keep a trigger whole.
use super::doc::{Doc, concat, group, nest, print, text};
use super::{Config, KeywordCase};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Word,
    /// `"x"`, `` `x` ``, `[x]`
    Quoted,
    Str,
    Num,
    Blob,
    /// `?1`, `:name`, `@name`, `$name`
    Param,
    Op,
    Open,
    Close,
    Comma,
    Semi,
    Dot,
}

#[derive(Debug, Clone)]
struct Cmt {
    text: String,
    line: bool,
    nl: usize,
}

#[derive(Debug, Clone)]
struct Tk {
    k: K,
    text: String,
    trailing: Vec<Cmt>,
    leading: Vec<Cmt>,
    nl: usize,
}

/// SQLite's keywords that are never column or table names in yqlc's output, and that a formatter
/// may write in either case.
const KEYWORDS: &[&str] = &[
    "abort", "action", "add", "after", "all", "alter", "always", "and", "as", "asc", "autoincrement", "before", "begin", "between", "by", "cascade", "case", "cast", "check",
    "collate", "column", "commit", "conflict", "constraint", "create", "cross", "current", "current_date", "current_time", "current_timestamp", "default", "deferrable",
    "deferred", "delete", "desc", "distinct", "do", "drop", "each", "else", "end", "escape", "except", "exclude", "exists", "fail", "filter", "first", "following", "for",
    "foreign", "from", "full", "generated", "glob", "group", "groups", "having", "if", "ignore", "immediate", "in", "index", "initially", "inner", "insert", "instead",
    "intersect", "into", "is", "isnull", "join", "key", "last", "left", "like", "limit", "match", "materialized", "natural", "no", "not", "nothing", "notnull", "null",
    "nulls", "of", "offset", "on", "or", "order", "outer", "over", "partition", "preceding", "primary", "raise", "range", "recursive", "references", "regexp", "rename",
    "replace", "restrict", "returning", "right", "rollback", "row", "rowid", "rows", "select", "set", "stored", "strict", "table", "temp", "temporary", "then", "ties",
    "to", "transaction", "trigger", "unbounded", "union", "unique", "update", "using", "values", "view", "virtual", "when", "where", "window", "with", "without",
];

fn is_kw(w: &str) -> bool {
    KEYWORDS.binary_search(&w.to_ascii_lowercase().as_str()).is_ok()
}

/// Splits the text between two tokens into comments and counts line breaks (SQL block comments
/// do not nest).
fn gap(s: &str, has_prev: bool) -> (Vec<Cmt>, Vec<Cmt>, usize) {
    let (mut trailing, mut leading) = (Vec::new(), Vec::new());
    let mut nl = 0usize;
    let mut first_nl = None;
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '\n' {
            nl += 1;
            rest = &rest[1..];
        }
        else if rest.starts_with("--") {
            let end = rest.find('\n').unwrap_or(rest.len());
            let cm = Cmt { text: rest[..end].trim_end().to_string(), line: true, nl };
            first_nl.get_or_insert(nl);
            if has_prev && nl == 0 && leading.is_empty() { trailing.push(cm) } else { leading.push(cm) }
            nl = 0;
            rest = &rest[end..];
        }
        else if rest.starts_with("/*") {
            let end = rest[2..].find("*/").map_or(rest.len(), |e| e + 4);
            let cm = Cmt { text: rest[..end].to_string(), line: false, nl };
            first_nl.get_or_insert(nl);
            if has_prev && nl == 0 && leading.is_empty() { trailing.push(cm) } else { leading.push(cm) }
            nl = 0;
            rest = &rest[end..];
        }
        else {
            rest = &rest[c.len_utf8()..];
        }
    }
    (trailing, leading, first_nl.unwrap_or(nl))
}

/// The tokens of `src`, each with the comments before it; the last one is an empty end marker.
fn tokens(src: &str) -> Result<Vec<Tk>, String> {
    let cs: Vec<(usize, char)> = src.char_indices().collect();
    let at = |i: usize| cs.get(i).map(|c| c.1);
    let byte = |i: usize| cs.get(i).map_or(src.len(), |c| c.0);
    let mut out: Vec<Tk> = Vec::new();
    let mut i = 0;
    let mut prev_end = 0usize;
    let push = |k: K, from: usize, to: usize, out: &mut Vec<Tk>, prev_end: &mut usize| {
        let (b0, b1) = (byte(from), byte(to));
        let (trailing, leading, nl) = gap(&src[*prev_end..b0], !out.is_empty());
        out.push(Tk { k, text: src[b0..b1].to_string(), trailing, leading, nl });
        *prev_end = b1;
    };
    while i < cs.len() {
        let c = cs[i].1;
        let start = i;
        if c.is_whitespace() {
            i += 1;
        }
        else if c == '-' && at(i + 1) == Some('-') {
            while i < cs.len() && cs[i].1 != '\n' {
                i += 1;
            }
        }
        else if c == '/' && at(i + 1) == Some('*') {
            i += 2;
            while i < cs.len() && !(cs[i].1 == '*' && at(i + 1) == Some('/')) {
                i += 1;
            }
            if i >= cs.len() {
                return Err("an unterminated `/*` comment".into());
            }
            i += 2;
        }
        else if matches!(c, '\'' | '"' | '`' | '[') || (matches!(c, 'x' | 'X') && at(i + 1) == Some('\'')) {
            let blob = c != '\'' && c != '"' && c != '`' && c != '[';
            if blob {
                i += 1;
            }
            let q = cs[i].1;
            let close = if q == '[' { ']' } else { q };
            i += 1;
            loop {
                match at(i) {
                    None => return Err(format!("an unterminated `{q}`")),
                    Some(x) if x == close => {
                        if close != ']' && at(i + 1) == Some(close) {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    Some(_) => i += 1,
                }
            }
            let k = if blob { K::Blob } else if q == '\'' { K::Str } else { K::Quoted };
            push(k, start, i, &mut out, &mut prev_end);
        }
        else if c.is_ascii_digit() || (c == '.' && at(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            i += 1;
            while let Some(x) = at(i) {
                let exp = matches!(x, '+' | '-') && matches!(at(i - 1), Some('e' | 'E')) && !cs[start..i].iter().any(|c| matches!(c.1, 'x' | 'X'));
                if x.is_ascii_alphanumeric() || x == '.' || x == '_' || exp {
                    i += 1;
                }
                else {
                    break;
                }
            }
            push(K::Num, start, i, &mut out, &mut prev_end);
        }
        else if c.is_alphabetic() || c == '_' {
            while at(i).is_some_and(|x| x.is_alphanumeric() || x == '_' || x == '$') {
                i += 1;
            }
            push(K::Word, start, i, &mut out, &mut prev_end);
        }
        else if matches!(c, '?' | ':' | '@' | '$') && at(i + 1).is_some_and(|x| x.is_alphanumeric() || x == '_') || c == '?' {
            i += 1;
            while at(i).is_some_and(|x| x.is_alphanumeric() || x == '_' || x == '$') {
                i += 1;
            }
            push(K::Param, start, i, &mut out, &mut prev_end);
        }
        else {
            let two: String = cs[i..(i + 3).min(cs.len())].iter().map(|c| c.1).collect();
            let len = ["->>"].iter().chain(["||", "<=", ">=", "<>", "!=", "==", "<<", ">>", "->"].iter()).find(|o| two.starts_with(**o)).map_or(1, |o| o.chars().count());
            let k = match c {
                '(' => K::Open,
                ')' => K::Close,
                ',' => K::Comma,
                ';' => K::Semi,
                '.' => K::Dot,
                _ => K::Op,
            };
            i += if matches!(k, K::Op) { len } else { 1 };
            push(k, start, i, &mut out, &mut prev_end);
        }
    }
    let (trailing, leading, nl) = gap(&src[prev_end..], !out.is_empty());
    out.push(Tk { k: K::Semi, text: String::new(), trailing, leading, nl });
    Ok(out)
}

#[derive(Debug)]
enum Node {
    T(usize),
    /// `( … )` or `CASE … END`: the opening token, what is inside, the closing token.
    B(usize, Vec<Node>, usize),
}

fn word(t: &Tk, w: &str) -> bool {
    t.k == K::Word && t.text.eq_ignore_ascii_case(w)
}

fn tree(toks: &[Tk], range: std::ops::Range<usize>) -> Result<Vec<Node>, String> {
    let mut stack: Vec<(usize, Vec<Node>)> = vec![(usize::MAX, Vec::new())];
    for i in range {
        let t = &toks[i];
        if t.k == K::Open || word(t, "case") {
            // layout cost grows with the square of the depth
            if stack.len() > 256 {
                return Err("parentheses are nested too deeply to format (more than 256 levels)".into());
            }
            stack.push((i, Vec::new()));
        }
        else if t.k == K::Close || (word(t, "end") && stack.last().is_some_and(|(o, _)| *o != usize::MAX && word(&toks[*o], "case"))) {
            let (open, kids) = stack.pop().filter(|(o, _)| *o != usize::MAX).ok_or("unbalanced parentheses")?;
            if (toks[open].k == K::Open) != (t.k == K::Close) {
                return Err("unbalanced parentheses or CASE … END".into());
            }
            stack.last_mut().expect("the statement").1.push(Node::B(open, kids, i));
        }
        else {
            stack.last_mut().expect("the statement").1.push(Node::T(i));
        }
    }
    if stack.len() != 1 {
        return Err("unbalanced parentheses or CASE … END".into());
    }
    Ok(stack.pop().expect("the statement").1)
}

pub fn format(src: &str, cfg: &Config) -> Result<String, String> {
    let toks = tokens(src)?;
    let f = Fmt { toks: &toks, cfg, consumed: std::cell::RefCell::new(std::collections::HashSet::new()), led: std::cell::RefCell::new(std::collections::HashSet::new()) };
    let end = toks.len() - 1;
    // statements end at `;`, except inside a trigger's BEGIN … END
    let mut stmts: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    let mut begin = 0usize;
    let mut case = 0usize;
    for i in 0..end {
        let t = &toks[i];
        if word(t, "begin") && toks[start..i].iter().any(|x| word(x, "trigger")) {
            begin += 1;
        }
        else if word(t, "case") {
            case += 1;
        }
        else if word(t, "end") {
            if case > 0 { case -= 1 } else { begin = begin.saturating_sub(1) }
        }
        else if t.k == K::Semi && begin == 0 {
            stmts.push(start..i + 1);
            start = i + 1;
        }
    }
    if start < end {
        stmts.push(start..end);
    }
    let mut out = Vec::new();
    for (n, r) in stmts.into_iter().enumerate() {
        let sep = if n == 0 { text("") } else if toks[r.start].nl >= 2 { Doc::Blank } else { Doc::Hard };
        let trigger = toks[r.clone()].iter().take(4).any(|t| word(t, "trigger"));
        let mut sep = sep;
        if f.led.borrow_mut().insert(r.start) && !toks[r.start].leading.is_empty() {
            let (t, ends) = f.take_trailing(r.start);
            out.extend(t);
            out.push(if ends { Doc::Hard } else { sep });
            for c in &toks[r.start].leading {
                out.push(if c.nl >= 2 { Doc::Blank } else { Doc::Hard });
                out.push(text(c.text.clone()));
                out.push(Doc::Hard);
            }
            sep = text("");
        }
        let nodes = tree(&toks, r)?;
        out.push(if trigger { f.flat(&nodes, sep) } else { group(f.query(&nodes, sep)) });
    }
    if !toks[end].trailing.is_empty() || !toks[end].leading.is_empty() {
        let mut tail = Vec::new();
        f.push_tok(end, Doc::Hard, &mut tail);
        out.extend(tail);
    }
    Ok(print(&concat(out), cfg.max_width, cfg.indent_width))
}

struct Fmt<'a> {
    toks: &'a [Tk],
    cfg: &'a Config,
    consumed: std::cell::RefCell<std::collections::HashSet<usize>>,
    led: std::cell::RefCell<std::collections::HashSet<usize>>,
}

/// Keywords that start a clause of a query or statement, and how many words they span.
fn clause_at(toks: &[Tk], nodes: &[Node], k: usize) -> Option<usize> {
    let w = |j: usize| match nodes.get(j) {
        Some(Node::T(i)) if toks[*i].k == K::Word => Some(toks[*i].text.to_ascii_lowercase()),
        _ => None,
    };
    let a = w(k)?;
    let b = w(k + 1).unwrap_or_default();
    let c = w(k + 2).unwrap_or_default();
    Some(match a.as_str() {
        "select" | "from" | "where" | "having" | "limit" | "window" | "values" | "set" | "returning" | "with" | "intersect" | "except" | "delete" => 1,
        "join" => 1,
        "group" | "order" | "partition" if b == "by" => 2,
        "union" if b == "all" => 2,
        "union" => 1,
        "insert" | "replace" => 1,
        "update" => 1,
        "left" | "right" | "full" if b == "outer" && c == "join" => 3,
        "left" | "right" | "full" | "inner" | "cross" if b == "join" => 2,
        "natural" if b == "join" => 2,
        "on" if b == "conflict" => 2,
        _ => return None,
    })
}

impl Fmt<'_> {
    fn kw(&self, t: &str) -> String {
        if !is_kw(t) {
            return t.to_string();
        }
        match self.cfg.sql_keyword_case {
            KeywordCase::Upper => t.to_ascii_uppercase(),
            KeywordCase::Lower => t.to_ascii_lowercase(),
            KeywordCase::Preserve => t.to_string(),
        }
    }

    fn take_trailing(&self, i: usize) -> (Vec<Doc>, bool) {
        if !self.consumed.borrow_mut().insert(i) {
            return (Vec::new(), false);
        }
        let mut out = Vec::new();
        let mut ends = false;
        for c in &self.toks[i].trailing {
            out.push(text(format!(" {}", c.text)));
            if c.line {
                out.push(Doc::Hard);
                ends = true;
            }
        }
        (out, ends)
    }

    fn push_tok(&self, i: usize, sep: Doc, out: &mut Vec<Doc>) {
        let (trail, ends) = self.take_trailing(i);
        out.extend(trail);
        let mut sep = (!ends).then_some(sep);
        let leading: &[Cmt] = if self.led.borrow_mut().insert(i) { &self.toks[i].leading } else { &[] };
        for c in leading {
            out.push(if c.nl >= 2 { Doc::Blank } else { Doc::Hard });
            out.push(text(c.text.clone()));
            out.push(Doc::Hard);
            sep = None;
        }
        if let Some(s) = sep {
            out.push(s);
        }
        let t = &self.toks[i];
        out.push(text(if t.k == K::Word { self.kw(&t.text) } else { t.text.clone() }));
    }

    fn space(&self, a: usize, b: usize) -> bool {
        let (ta, tb) = (&self.toks[a], &self.toks[b]);
        if super::yql::glues_comment(&ta.text, &tb.text) {
            return true;
        }
        if matches!(tb.k, K::Comma | K::Semi | K::Close | K::Dot) || matches!(ta.k, K::Open | K::Dot) {
            return false;
        }
        // a call: `count(*)`, `CAST(`, `RAISE(`
        // (not a table: `INSERT INTO t (a)`, `CREATE TABLE t (…)`, `REFERENCES t (id)`)
        let table = a > 0 && ["into", "table", "references", "on", "view", "exists"].iter().any(|w| word(&self.toks[a - 1], w));
        if tb.k == K::Open && ta.k == K::Word && !table && (!is_kw(&ta.text) || word(ta, "cast") || word(ta, "raise")) {
            return false;
        }
        // a sign: `-1` after an operator, `(`, `,` or a keyword
        if ta.k == K::Op && matches!(ta.text.as_str(), "-" | "+" | "~") && a > 0 {
            let p = &self.toks[a - 1];
            if matches!(p.k, K::Op | K::Open | K::Comma) || (p.k == K::Word && is_kw(&p.text)) {
                return false;
            }
        }
        true
    }

    fn first(n: &Node) -> usize {
        match n {
            Node::T(i) | Node::B(i, _, _) => *i,
        }
    }

    fn last(n: &Node) -> usize {
        match n {
            Node::T(i) | Node::B(_, _, i) => *i,
        }
    }

    /// A statement or subquery: its clauses, one per line when it does not fit.
    fn query(&self, nodes: &[Node], sep: Doc) -> Vec<Doc> {
        let mut clauses: Vec<(usize, usize)> = Vec::new();
        let mut k = 0;
        let mut start = 0;
        while k < nodes.len() {
            match clause_at(self.toks, nodes, k) {
                Some(n) if k > 0 => {
                    clauses.push((start, k));
                    start = k;
                    k += n;
                }
                Some(n) => k += n,
                None => k += 1,
            }
        }
        clauses.push((start, nodes.len()));
        let mut out = Vec::new();
        let mut prev: Option<usize> = None;
        for (n, &(s, e)) in clauses.iter().enumerate() {
            let part = &nodes[s..e];
            if part.is_empty() {
                continue;
            }
            // the line break between clauses belongs to the statement, not to the clause
            let lead = if n == 0 { sep.clone() } else { Doc::Line };
            let (trail, ends) = self.take_trailing(Self::first(&part[0]));
            out.extend(trail);
            out.push(if ends { Doc::Hard } else { lead });
            // the clause's keyword(s), then its content, indented when it breaks
            let kw_len = clause_at(self.toks, part, 0).unwrap_or(0).min(part.len());
            let mut head = Vec::new();
            let mut first = Some(text(""));
            self.items(&part[..kw_len], &mut prev, &mut first, &mut head);
            let mut body = Vec::new();
            let mut first_body = if kw_len > 0 { Some(Doc::Line) } else { first.take() };
            self.list(&part[kw_len..], &mut prev, &mut first_body, &mut body);
            // a statement that does not start with a clause (`CREATE TABLE …`) is not indented
            if kw_len > 0 { head.push(nest(body)) } else { head.extend(body) }
            out.push(group(head));
        }
        out
    }

    /// Items separated by commas (a select list, `SET a = 1, b = 2`), and conditions that break
    /// before `AND` / `OR` (not the `AND` of `BETWEEN a AND b`).
    fn list(&self, nodes: &[Node], prev: &mut Option<usize>, first: &mut Option<Doc>, out: &mut Vec<Doc>) {
        let mut el = Vec::new();
        let mut between = false;
        for n in nodes {
            // the break before an item is the list's, not the item's: it goes outside its group
            if el.is_empty()
                && let Some(sep) = first.take()
            {
                let (t, ends) = self.take_trailing(Self::first(n));
                out.extend(t);
                out.push(if ends { Doc::Hard } else { sep });
                *first = Some(text(""));
            }
            if let Node::T(i) = n
                && self.toks[*i].k == K::Comma
            {
                self.push_tok(*i, text(""), &mut el);
                out.push(group(std::mem::take(&mut el)));
                *prev = Some(*i);
                if first.is_none() {
                    *first = Some(Doc::Line);
                }
                between = false;
                continue;
            }
            if let Node::T(i) = n {
                let t = &self.toks[*i];
                if word(t, "between") {
                    between = true;
                }
                else if word(t, "and") && between {
                    between = false;
                }
                else if (word(t, "and") || word(t, "or")) && first.is_none() {
                    *first = Some(Doc::Line);
                }
            }
            self.items(std::slice::from_ref(n), prev, first, &mut el);
        }
        if !el.is_empty() {
            out.push(group(el));
        }
    }

    fn items(&self, nodes: &[Node], prev: &mut Option<usize>, first: &mut Option<Doc>, out: &mut Vec<Doc>) {
        for n in nodes {
            let f = Self::first(n);
            let sep = match first.take() {
                Some(s) => s,
                None if prev.is_some_and(|p| self.space(p, f)) => text(" "),
                None => text(""),
            };
            match n {
                Node::T(i) => self.push_tok(*i, sep, out),
                Node::B(o, kids, c) => out.push(self.bracket(*o, kids, *c, sep)),
            }
            *prev = Some(Self::last(n));
        }
    }

    fn bracket(&self, open: usize, kids: &[Node], close: usize, sep: Doc) -> Doc {
        let mut out = Vec::new();
        self.push_tok(open, sep, &mut out);
        let mut prev = Some(open);
        if word(&self.toks[open], "case") {
            // CASE x WHEN … THEN … ELSE … END: a line per WHEN and ELSE when it breaks
            let mut inner = Vec::new();
            let mut first: Option<Doc> = None;
            for n in kids {
                if matches!(n, Node::T(i) if word(&self.toks[*i], "when") || word(&self.toks[*i], "else")) {
                    first = Some(Doc::Line);
                }
                self.items(std::slice::from_ref(n), &mut prev, &mut first, &mut inner);
            }
            out.push(nest(inner));
            self.push_tok(close, Doc::Line, &mut out);
            return group(out);
        }
        if kids.is_empty() {
            self.push_tok(close, text(""), &mut out);
            return concat(out);
        }
        let subquery = matches!(kids.first(), Some(Node::T(i)) if ["select", "with", "values"].iter().any(|w| word(&self.toks[*i], w)));
        let mut inner = Vec::new();
        if subquery {
            inner.extend(self.query(kids, Doc::Soft));
        }
        else {
            let mut first = Some(Doc::Soft);
            self.list(kids, &mut prev, &mut first, &mut inner);
        }
        out.push(nest(inner));
        self.push_tok(close, Doc::Soft, &mut out);
        group(out)
    }

    /// A statement on one line (a trigger), its spacing made regular.
    fn flat(&self, nodes: &[Node], sep: Doc) -> Doc {
        fn walk(f: &Fmt, nodes: &[Node], prev: &mut Option<usize>, first: &mut Option<Doc>, out: &mut Vec<Doc>) {
            for n in nodes {
                match n {
                    Node::T(i) => {
                        let sep = first.take().unwrap_or_else(|| text(if prev.is_some_and(|p| f.space(p, *i)) { " " } else { "" }));
                        f.push_tok(*i, sep, out);
                        *prev = Some(*i);
                    }
                    Node::B(o, kids, c) => {
                        let sep = first.take().unwrap_or_else(|| text(if prev.is_some_and(|p| f.space(p, *o)) { " " } else { "" }));
                        f.push_tok(*o, sep, out);
                        *prev = Some(*o);
                        walk(f, kids, prev, first, out);
                        let sep = text(if prev.is_some_and(|p| f.space(p, *c)) { " " } else { "" });
                        f.push_tok(*c, sep, out);
                        *prev = Some(*c);
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(self, nodes, &mut None, &mut Some(sep), &mut out);
        concat(out)
    }
}

/// Whether two SQL texts have the same tokens (keywords in any case) and comments.
pub fn same_tokens(a: &str, b: &str) -> bool {
    let key = |s: &str| -> Option<Vec<(K, String, Vec<String>)>> {
        let t = tokens(s).ok()?;
        Some(
            t.into_iter()
                .map(|x| {
                    let text = if x.k == K::Word && is_kw(&x.text) { x.text.to_ascii_lowercase() } else { x.text };
                    let comments = x.trailing.iter().chain(&x.leading).map(|c| c.text.trim().to_string()).collect();
                    (x.k, text, comments)
                })
                .collect(),
        )
    };
    // comments may move between the trailing and leading place of a token: compare them in order
    let flat = |v: Option<Vec<(K, String, Vec<String>)>>| v.map(|v| (v.iter().map(|x| (x.0, x.1.clone())).collect::<Vec<_>>(), v.into_iter().flat_map(|x| x.2).collect::<Vec<_>>()));
    let ka = flat(key(a));
    ka.is_some() && ka == flat(key(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(s: &str) -> String {
        format(s, &Config::default()).unwrap()
    }

    #[test]
    fn keywords_are_sorted() {
        let mut k = KEYWORDS.to_vec();
        k.sort();
        assert_eq!(k, KEYWORDS);
    }

    #[test]
    fn layout() {
        assert_eq!(fmt("select a,b from t where x=1;"), "SELECT a, b FROM t WHERE x = 1;\n");
        let long = "SELECT \"Track\".\"Name\", \"Album\".\"Title\" AS \"album\", count(*) AS n FROM \"Track\" JOIN \"Album\" ON \"Album\".\"AlbumId\" = \"Track\".\"AlbumId\" WHERE \"Track\".\"Milliseconds\" > 300000 AND \"Track\".\"UnitPrice\" BETWEEN 1 AND 2 GROUP BY 1;";
        assert_eq!(
            fmt(long),
            "SELECT \"Track\".\"Name\", \"Album\".\"Title\" AS \"album\", count(*) AS n\nFROM \"Track\"\nJOIN \"Album\" ON \"Album\".\"AlbumId\" = \"Track\".\"AlbumId\"\nWHERE \"Track\".\"Milliseconds\" > 300000 AND \"Track\".\"UnitPrice\" BETWEEN 1 AND 2\nGROUP BY 1;\n"
        );
        // a trigger stays on one line
        let trig = "create trigger t after insert on x for each row begin insert into y (a) values (new.a); end;";
        assert_eq!(fmt(trig), "CREATE TRIGGER t AFTER INSERT ON x FOR EACH ROW BEGIN INSERT INTO y (a) VALUES (new.a); END;\n");
        // comments stay
        let c = "-- head\nselect 1; -- one\n\n/* two */\nselect -2 /* neg */;\n";
        assert_eq!(fmt(c), "-- head\nSELECT 1; -- one\n\n/* two */\nSELECT -2 /* neg */;\n");
        assert!(same_tokens(c, &fmt(c)));
    }
}
