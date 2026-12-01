//! The YQL formatter. It works on the tokens (so it formats code that does not type-check, and
//! keeps every comment), arranged in a tree of brackets, and lays them out with `doc`.
use super::Config;
use super::doc::{Doc, concat, group, nest, print, text};
use crate::tokenizer::{TokenType as T, tokenize_str};
use std::cell::RefCell;
use std::collections::HashSet;

#[derive(Debug, Clone)]
struct Cmt {
    text: String,
    /// `--` (it ends the line), not `/* */`.
    line: bool,
    /// Line breaks before it, since the previous token or comment.
    nl: usize,
}

#[derive(Debug, Clone)]
struct Tk {
    tt: T,
    text: String,
    /// Comments on the line of the previous token, before this one.
    trailing: Vec<Cmt>,
    /// Comments on lines of their own before this token.
    leading: Vec<Cmt>,
    /// Line breaks between the previous token and the first thing after it.
    nl: usize,
    /// Whitespace or a comment separates it from the previous token in the source.
    spaced: bool,
}

#[derive(Debug)]
enum Node {
    T(usize),
    /// A bracket: its opening token, what is inside, its closing token.
    B(usize, Vec<Node>, usize),
}

/// The comments and line breaks between two tokens.
fn gap(s: &str, has_prev: bool) -> (Vec<Cmt>, Vec<Cmt>, usize) {
    let cs: Vec<char> = s.chars().collect();
    let (mut trailing, mut leading) = (Vec::new(), Vec::new());
    let mut nl = 0usize;
    let mut first_nl: Option<usize> = None;
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '\n' {
            nl += 1;
            i += 1;
        }
        else if cs[i] == '-' && cs.get(i + 1) == Some(&'-') {
            let start = i;
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
            let c = Cmt { text: cs[start..i].iter().collect::<String>().trim_end().to_string(), line: true, nl };
            first_nl.get_or_insert(nl);
            if has_prev && nl == 0 && leading.is_empty() { trailing.push(c) } else { leading.push(c) }
            nl = 0;
        }
        else if cs[i] == '/' && cs.get(i + 1) == Some(&'*') {
            let start = i;
            let mut depth = 0usize;
            while i < cs.len() {
                if cs[i] == '/' && cs.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                }
                else if cs[i] == '*' && cs.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                }
                else {
                    i += 1;
                }
            }
            let c = Cmt { text: cs[start..i].iter().collect(), line: false, nl };
            first_nl.get_or_insert(nl);
            if has_prev && nl == 0 && leading.is_empty() { trailing.push(c) } else { leading.push(c) }
            nl = 0;
        }
        else {
            i += 1;
        }
    }
    (trailing, leading, first_nl.unwrap_or(nl))
}

/// Formats YQL source. Errors when it cannot be read as tokens with balanced brackets.
pub fn format(src: &str, cfg: &Config) -> Result<String, String> {
    let lexed = tokenize_str(src);
    if let Some(d) = lexed.diags.first() {
        return Err(format!("the file has a syntax error ({}); fix it first", d.message));
    }
    let mut toks: Vec<Tk> = Vec::new();
    let mut prev_end: Option<usize> = None;
    for t in &lexed.tokens {
        let start = t.span.start.min(src.len());
        let from = prev_end.unwrap_or(0);
        let between = &src[from..start];
        let (trailing, leading, nl) = gap(between, prev_end.is_some());
        let body = if t.token_type == T::Eof { String::new() } else { src[t.span.clone()].to_string() };
        toks.push(Tk { tt: t.token_type, text: body, trailing, leading, nl, spaced: !between.is_empty() });
        prev_end = Some(t.span.end.min(src.len()));
    }
    if toks.last().is_none_or(|t| t.tt != T::Eof) {
        toks.push(Tk { tt: T::Eof, text: String::new(), trailing: Vec::new(), leading: Vec::new(), nl: 0, spaced: false });
    }
    let nodes = tree(&toks)?;
    let f = Fmt { roles: roles(&toks), toks, consumed: RefCell::new(HashSet::new()), led: RefCell::new(HashSet::new()) };
    let eof = f.toks.len() - 1;
    let mut out = f.statements(&nodes, true);
    // comments after the last statement
    if !f.toks[eof].trailing.is_empty() || !f.toks[eof].leading.is_empty() {
        let mut tail = Vec::new();
        f.push_tok(eof, Doc::Hard, &mut tail);
        out.extend(tail);
    }
    Ok(print(&concat(out), cfg.max_width, cfg.indent_width))
}

fn tree(toks: &[Tk]) -> Result<Vec<Node>, String> {
    let mut stack: Vec<(usize, Vec<Node>)> = vec![(usize::MAX, Vec::new())];
    for (i, t) in toks.iter().enumerate() {
        match t.tt {
            T::Eof => {}
            T::Lpar | T::LBracket | T::LBrace => stack.push((i, Vec::new())),
            T::Rpar | T::RBracket | T::RBrace => {
                let (open, kids) = stack.pop().filter(|(o, _)| *o != usize::MAX).ok_or("unbalanced brackets; fix them first")?;
                let fits = matches!((toks[open].tt, t.tt), (T::Lpar, T::Rpar) | (T::LBracket, T::RBracket) | (T::LBrace, T::RBrace));
                if !fits {
                    return Err("unbalanced brackets; fix them first".into());
                }
                stack.last_mut().expect("the top level").1.push(Node::B(open, kids, i));
            }
            _ => stack.last_mut().expect("the top level").1.push(Node::T(i)),
        }
    }
    if stack.len() != 1 {
        return Err("unbalanced brackets; fix them first".into());
    }
    Ok(stack.pop().expect("the top level").1)
}

/// What a token is, where its kind alone does not say.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Role {
    /// `-x`, `!x`
    unary: bool,
    /// `q!` firing a statement
    fire: bool,
    /// `a.b`, `q.where(...)` (not the `.Col` of a column)
    member: bool,
    /// `f(` of a call
    call: bool,
    /// `<` / `>` of a type argument: `String<20>`, `Query<T>`, `raw<i64>`
    angle: bool,
}

/// A token that ends a value: after it, `.x` is a member, `(` a call, `!` a fire.
fn ends_value(t: &Tk, r: Role) -> bool {
    matches!(t.tt, T::Identifier | T::Number | T::String | T::DateLit | T::TimeLit | T::DateTimeLit | T::UuidLit | T::BytesLit | T::True | T::False | T::Null | T::Rpar | T::RBracket | T::RBrace | T::Question)
        || (r.angle && t.tt == T::Gt)
}

fn roles(toks: &[Tk]) -> Vec<Role> {
    let mut out = vec![Role::default(); toks.len()];
    let mut angle_depth = 0usize;
    for i in 0..toks.len() {
        let prev = i.checked_sub(1).map(|p| (&toks[p], out[p]));
        // a keyword after `.` is a name (`.type`)
        let after_member_dot = prev.is_some_and(|(_, r)| r.member);
        let value_before = prev.is_some_and(|(t, r)| ends_value(t, r) || (after_member_dot_name(toks, i - 1, &out)));
        let t = &toks[i];
        let mut r = Role::default();
        match t.tt {
            T::Sub | T::Bang | T::Not => {
                r.unary = !value_before;
                r.fire = t.tt == T::Bang && value_before;
            }
            T::Dot => r.member = value_before,
            T::Lpar => r.call = prev.is_some_and(|(p, pr)| p.tt == T::Identifier || (pr.angle && p.tt == T::Gt)) || after_member_dot_name(toks, i.saturating_sub(1), &out),
            T::Lt if prev.is_some_and(|(p, _)| p.tt == T::Identifier && matches!(p.text.as_str(), "String" | "Query" | "raw")) && !t.spaced => {
                r.angle = true;
                angle_depth += 1;
            }
            T::Gt | T::Gte if angle_depth > 0 => {
                r.angle = true;
                angle_depth -= 1;
            }
            _ => {}
        }
        let _ = after_member_dot;
        out[i] = r;
    }
    out
}

/// Whether token `i` is the name after a member `.` (`.select`, `.type`), which ends a value.
fn after_member_dot_name(toks: &[Tk], i: usize, roles: &[Role]) -> bool {
    i > 0 && i < toks.len() && roles[i - 1].member && toks[i].tt != T::Eof
}

struct Fmt {
    toks: Vec<Tk>,
    roles: Vec<Role>,
    /// Tokens whose trailing comments are already printed.
    consumed: RefCell<HashSet<usize>>,
    /// Tokens whose leading comments are already printed.
    led: RefCell<HashSet<usize>>,
}

fn first_tok(nodes: &[Node]) -> Option<usize> {
    match nodes.first()? {
        Node::T(i) => Some(*i),
        Node::B(o, _, _) => Some(*o),
    }
}

fn last_tok(nodes: &[Node]) -> Option<usize> {
    match nodes.last()? {
        Node::T(i) => Some(*i),
        Node::B(_, _, c) => Some(*c),
    }
}

impl Fmt {
    /// The trailing comments of token `i`, printed now (before a separator that comes before
    /// the token). Returns their docs and whether one of them ends the line.
    fn take_trailing(&self, i: usize) -> (Vec<Doc>, bool) {
        if !self.consumed.borrow_mut().insert(i) {
            return (Vec::new(), false);
        }
        let mut out = Vec::new();
        let mut ends_line = false;
        for c in &self.toks[i].trailing {
            out.push(text(format!(" {}", c.text)));
            if c.line {
                out.push(Doc::Hard);
                ends_line = true;
            }
        }
        (out, ends_line)
    }

    /// Token `i`, after `sep`: its comments first.
    fn push_tok(&self, i: usize, sep: Doc, out: &mut Vec<Doc>) {
        let (trail, ends_line) = self.take_trailing(i);
        out.extend(trail);
        let t = &self.toks[i];
        let mut sep = (!ends_line).then_some(sep);
        let leading: &[Cmt] = if self.led.borrow_mut().insert(i) { &t.leading } else { &[] };
        for c in leading {
            out.push(if c.nl >= 2 { Doc::Blank } else { Doc::Hard });
            out.push(text(c.text.clone()));
            out.push(Doc::Hard);
            sep = None;
        }
        if let Some(s) = sep {
            out.push(s);
        }
        out.push(text(t.text.clone()));
    }

    /// Whether a space goes between tokens `a` and `b`.
    fn space(&self, a: usize, b: usize) -> bool {
        let (ta, tb) = (&self.toks[a], &self.toks[b]);
        let (ra, rb) = (self.roles[a], self.roles[b]);
        // `-` `-` would read as a `--` comment, `/` `*` as `/*`
        if glues_comment(&ta.text, &tb.text) {
            return true;
        }
        if matches!(tb.tt, T::Comma | T::Semicolon | T::Rpar | T::RBracket | T::Colon | T::Question) || rb.fire || rb.member || rb.call || rb.angle {
            return false;
        }
        if matches!(ta.tt, T::Lpar | T::LBracket | T::Hashtag | T::At) || ra.member || ra.angle && ta.tt == T::Lt {
            return false;
        }
        // `.Col`: nothing between the dot and the name
        if ta.tt == T::Dot {
            return false;
        }
        if ra.unary && ta.tt != T::Not {
            return false;
        }
        if tb.tt == T::LBrace && matches!(ta.tt, T::Lpar | T::LBracket) {
            return false;
        }
        true
    }

    /// Items separated by `;` (and blocks that end an item), each laid out on its own lines.
    fn statements(&self, nodes: &[Node], top: bool) -> Vec<Doc> {
        let mut stmts: Vec<&[Node]> = Vec::new();
        let mut start = 0;
        for (k, n) in nodes.iter().enumerate() {
            let next = nodes.get(k + 1).and_then(|n| first_tok(std::slice::from_ref(n)));
            let ends = match n {
                Node::T(i) => self.toks[*i].tt == T::Semicolon,
                // `fn f() { … }` and `#allow(lint, "why")` end an item without `;`
                Node::B(o, _, _) => next.is_some_and(|nx| {
                    let t = &self.toks[nx];
                    let attr = self.toks[*o].tt == T::Lpar && k >= 2 && matches!(nodes[k - 2], Node::T(h) if self.toks[h].tt == T::Hashtag) && matches!(nodes[k - 1], Node::T(w) if matches!(self.toks[w].text.as_str(), "allow" | "warn" | "deny"));
                    let block = self.toks[*o].tt == T::LBrace && t.nl > 0;
                    (attr || block) && !matches!(t.tt, T::Semicolon | T::Dot | T::Bang | T::Rpar | T::Else | T::Comma) && !self.roles[nx].member
                }),
            };
            if ends {
                stmts.push(&nodes[start..=k]);
                start = k + 1;
            }
        }
        if start < nodes.len() {
            stmts.push(&nodes[start..]);
        }
        let mut out = Vec::new();
        for (k, s) in stmts.iter().enumerate() {
            let Some(first) = first_tok(s) else { continue };
            let sep = if k == 0 && top {
                Doc::Text(String::new())
            }
            else if self.toks[first].nl >= 2 {
                Doc::Blank
            }
            else {
                Doc::Hard
            };
            // the break before a statement is not part of it (its group may stay on one line)
            let (trail, ends) = self.take_trailing(first);
            out.extend(trail);
            out.push(if ends { Doc::Hard } else { sep });
            // so are the comments on the lines above it
            if self.led.borrow_mut().insert(first) {
                for c in &self.toks[first].leading {
                    out.push(if c.nl >= 2 { Doc::Blank } else { Doc::Hard });
                    out.push(text(c.text.clone()));
                    out.push(Doc::Hard);
                }
            }
            out.push(group(self.seq(s, text(""))));
        }
        out
    }

    /// A sequence of nodes; `sep` goes before its first token.
    fn seq(&self, nodes: &[Node], sep: Doc) -> Vec<Doc> {
        // the calls of a chain: `.name(` … — `nodes` positions of their dots
        let call_dots: Vec<usize> = (0..nodes.len())
            .filter(|&k| matches!(nodes[k], Node::T(i) if self.roles[i].member) && matches!(nodes.get(k + 2), Some(Node::B(o, _, _)) if self.roles[*o].call))
            .collect();
        // chains with two calls or more break before each call when they do not fit
        let mut out = Vec::new();
        let mut prev: Option<usize> = None;
        let mut k = 0;
        let mut first = Some(sep);
        while k < nodes.len() {
            if let Some(&d) = call_dots.iter().find(|&&d| d >= k) {
                // the receiver starts after the last operator before the first call
                let start = self.receiver_start(nodes, d).max(k);
                let mut end = d;
                let mut calls = Vec::new();
                while end < nodes.len() {
                    let is_member = matches!(nodes[end], Node::T(i) if self.roles[i].member);
                    if !is_member || end + 1 >= nodes.len() {
                        break;
                    }
                    if call_dots.contains(&end) {
                        calls.push(end);
                        end += 3;
                    }
                    else {
                        end += 2;
                    }
                    // `!` / `?` after a call belong to the chain
                    while matches!(nodes.get(end), Some(Node::T(i)) if self.roles[*i].fire) {
                        end += 1;
                    }
                }
                if calls.len() >= 2 {
                    self.plain(&nodes[k..start], &mut prev, &mut first, &[], &mut out);
                    let mut recv = Vec::new();
                    self.plain(&nodes[start..calls[0]], &mut prev, &mut first, &[], &mut recv);
                    // a last call whose argument ends with a block (`.run(old => { … })`) may
                    // span lines while the chain stays on one
                    let last = *calls.last().expect("two calls");
                    let tail = matches!(&nodes[last + 2], Node::B(_, kids, _) if self.ends_with_block(kids));
                    let mut segs = Vec::new();
                    let split = if tail { last } else { end };
                    let breaks: Vec<usize> = calls.iter().filter(|&&c| c < split).map(|c| c - calls[0]).collect();
                    self.plain(&nodes[calls[0]..split], &mut prev, &mut first, &breaks, &mut segs);
                    if tail {
                        segs.push(Doc::Soft);
                        let mut t = Vec::new();
                        self.plain(&nodes[last..end], &mut prev, &mut first, &[], &mut t);
                        segs.push(Doc::Tail(Box::new(concat(t))));
                    }
                    recv.push(Doc::BreakNest(segs));
                    out.push(group(recv));
                    k = end;
                    continue;
                }
                self.plain(&nodes[k..end.max(k + 1).min(nodes.len())], &mut prev, &mut first, &[], &mut out);
                k = end.max(k + 1);
                continue;
            }
            self.plain(&nodes[k..], &mut prev, &mut first, &[], &mut out);
            break;
        }
        out
    }

    /// Whether a call's arguments end with a block of statements (`.run(new => { … })`).
    fn ends_with_block(&self, kids: &[Node]) -> bool {
        matches!(kids.last(), Some(Node::B(o, inner, _)) if self.toks[*o].tt == T::LBrace && inner.iter().any(|n| matches!(n, Node::T(i) if self.toks[*i].tt == T::Semicolon || self.roles[*i].fire)))
    }

    /// Where the receiver of the call at `nodes[dot]` starts: the names, members, brackets and
    /// literals directly before it.
    fn receiver_start(&self, nodes: &[Node], dot: usize) -> usize {
        let mut j = dot;
        while j > 0 {
            match &nodes[j - 1] {
                Node::B(..) => j -= 1,
                Node::T(i) => {
                    let (t, r) = (&self.toks[*i], self.roles[*i]);
                    if r.member || ends_value(t, r) || r.fire {
                        j -= 1;
                    }
                    else if t.tt == T::Dot {
                        // `.Col.len()`: the column starts the receiver
                        j -= 1;
                        break;
                    }
                    else {
                        break;
                    }
                }
            }
        }
        j
    }

    /// Nodes laid out one after another; `breaks` are positions (in `nodes`) that get a soft line
    /// break before them.
    fn plain(&self, nodes: &[Node], prev: &mut Option<usize>, first: &mut Option<Doc>, breaks: &[usize], out: &mut Vec<Doc>) {
        for (k, n) in nodes.iter().enumerate() {
            let tok = first_tok(std::slice::from_ref(n)).expect("a node has a token");
            let sep = if let Some(s) = first.take() {
                s
            }
            else if breaks.contains(&k) {
                Doc::Soft
            }
            else if matches!(self.toks[tok].tt, T::And | T::Or) || (matches!(self.toks[tok].text.as_str(), "&&" | "||")) {
                Doc::Line
            }
            else if prev.is_some_and(|p| self.space(p, tok)) {
                text(" ")
            }
            else {
                text("")
            };
            // the braces of `if c { a } else { b }` break together, with the expression around them
            let if_branch = matches!(n, Node::B(o, _, _) if self.toks[*o].tt == T::LBrace)
                && (prev.is_some_and(|p| self.toks[p].tt == T::Else) || nodes[..k].iter().rev().take_while(|x| !matches!(x, Node::B(o, _, _) if self.toks[*o].tt == T::LBrace)).any(|x| matches!(x, Node::T(i) if self.toks[*i].tt == T::If)));
            match n {
                Node::T(i) => self.push_tok(*i, sep, out),
                Node::B(o, kids, c) => {
                    let b = self.bracket(*o, kids, *c, sep, *prev);
                    match b {
                        Doc::Group { items, .. } if if_branch => out.push(concat(items)),
                        b => out.push(b),
                    }
                }
            }
            *prev = last_tok(std::slice::from_ref(n));
        }
    }

    fn bracket(&self, open: usize, kids: &[Node], close: usize, sep: Doc, before: Option<usize>) -> Doc {
        let mut out = Vec::new();
        self.push_tok(open, sep, &mut out);
        let ot = self.toks[open].tt;
        let brace = ot == T::LBrace;
        // a block of statements: always one per line
        let block = brace && kids.iter().any(|n| matches!(n, Node::T(i) if self.toks[*i].tt == T::Semicolon || self.roles[*i].fire));
        if block {
            let body = self.statements(kids, false);
            let mut inner = vec![Doc::Hard];
            inner.extend(body);
            out.push(nest(inner));
            self.push_tok(close, Doc::Hard, &mut out);
            return concat(out);
        }
        if kids.is_empty() {
            self.push_tok(close, text(""), &mut out);
            return concat(out);
        }
        // the elements, split at commas
        let mut elems: Vec<&[Node]> = Vec::new();
        let mut commas: Vec<usize> = Vec::new();
        let mut s = 0;
        for (k, n) in kids.iter().enumerate() {
            if let Node::T(i) = n
                && self.toks[*i].tt == T::Comma
            {
                elems.push(&kids[s..k]);
                commas.push(*i);
                s = k + 1;
            }
        }
        let had_trailing = s == kids.len();
        if !had_trailing {
            elems.push(&kids[s..]);
        }
        // `create table Name { … }`: one column per line
        let table = brace && before.is_some_and(|b| b >= 1 && self.toks[b - 1].tt == T::Table);
        let call = ot == T::Lpar && self.roles[open].call;
        let trailing_ok = (brace || ot == T::LBracket || call) && (elems.len() >= 2 || had_trailing);
        // a sole argument that ends with a bracket hugs it: `.insert({`, `.run(old => {`
        let hug = !brace && elems.len() == 1 && !had_trailing && matches!(elems[0].last(), Some(Node::B(..))) && self.toks[first_tok(elems[0]).expect("an element")].leading.is_empty();
        if hug {
            out.extend(self.seq(elems[0], text("")));
            self.push_tok(close, text(""), &mut out);
            return concat(out);
        }
        let pad = if brace { Doc::Line } else { Doc::Soft };
        // `name: value` elements of braces (columns, record fields): the values line up when the
        // braces take several lines
        let key = |e: &[Node]| -> Option<(usize, usize)> {
            match e {
                [Node::T(n), Node::T(c), _, ..] if self.toks[*c].tt == T::Colon && self.toks[*n].leading.is_empty() => Some((*n, *c)),
                _ => None,
            }
        };
        let keyed: Vec<usize> = elems.iter().filter_map(|e| key(e)).map(|(n, _)| unicode_width::UnicodeWidthStr::width(self.toks[n].text.as_str())).collect();
        let align = brace && keyed.len() >= 2;
        let widest = keyed.iter().copied().max().unwrap_or(0);
        let mut inner = Vec::new();
        for (k, e) in elems.iter().enumerate() {
            if e.is_empty() {
                continue;
            }
            let sep = if k == 0 {
                if table { Doc::Hard } else { pad.clone() }
            }
            else {
                // the comma, then the comments on its line, then the break
                self.push_tok(commas[k - 1], text(""), &mut inner);
                let f = first_tok(e).expect("an element");
                let (trail, ends_line) = self.take_trailing(f);
                inner.extend(trail);
                if ends_line || table { Doc::Hard } else { Doc::Line }
            };
            inner.push(sep);
            // the element breaks on its own when it is too long
            if let Some((n, c)) = key(e).filter(|_| align) {
                self.push_tok(n, text(""), &mut inner);
                self.push_tok(c, text(""), &mut inner);
                let fill = " ".repeat(widest - unicode_width::UnicodeWidthStr::width(self.toks[n].text.as_str()));
                inner.push(if table { text(fill) } else { Doc::IfBreak(fill) });
                inner.push(group(self.seq(&e[2..], text(" "))));
            }
            else {
                inner.push(group(self.seq(e, text(""))));
            }
        }
        if had_trailing {
            // the source's trailing comma: kept where the layout keeps one
            let c = *commas.last().expect("a trailing comma");
            if trailing_ok {
                // its comments stay (the comma itself is the layout's to place)
                let (trail, ends) = self.take_trailing(c);
                inner.extend(trail);
                inner.push(Doc::IfBreak(",".into()));
                if ends {
                    inner.push(Doc::Hard);
                }
            }
            else {
                self.push_tok(c, text(""), &mut inner);
            }
        }
        else if trailing_ok {
            inner.push(Doc::IfBreak(",".into()));
        }
        out.push(nest(inner));
        self.push_tok(close, if table { Doc::Hard } else { pad }, &mut out);
        if table { concat(out) } else { group(out) }
    }
}

/// Whether the formatted text has the same tokens and comments as the source (trailing commas
/// before a closing bracket aside, which the layout adds or removes).
pub fn same_tokens(a: &str, b: &str) -> bool {
    let key = |s: &str| -> Option<Vec<(T, String)>> {
        let l = tokenize_str(s);
        if !l.diags.is_empty() {
            return None;
        }
        let t = &l.tokens;
        Some(
            t.iter()
                .enumerate()
                .filter(|(i, x)| !(x.token_type == T::Comma && t.get(i + 1).is_some_and(|n| matches!(n.token_type, T::Rpar | T::RBracket | T::RBrace))))
                .map(|(_, x)| (x.token_type, x.value.clone()))
                .collect(),
        )
    };
    let comments = |s: &str| -> Vec<String> {
        let l = tokenize_str(s);
        let mut out = Vec::new();
        let mut prev = 0;
        for t in &l.tokens {
            let start = t.span.start.min(s.len());
            let (tr, le, _) = gap(&s[prev.min(start)..start], true);
            out.extend(tr.into_iter().chain(le).map(|c| c.text.trim().to_string()));
            prev = t.span.end.min(s.len());
        }
        out
    };
    key(a).is_some() && key(a) == key(b) && comments(a) == comments(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(s: &str) -> String {
        format(s, &Config::default()).unwrap()
    }

    #[test]
    fn layout() {
        assert_eq!(fmt("#Music=sqlite( \"x.db\" ) ;"), "#Music = sqlite(\"x.db\");\n");
        assert_eq!(fmt("Music.Track.where( .TrackId==1 ).select(.Name , .Milliseconds//1000 as secs)!;"), "Music.Track.where(.TrackId == 1).select(.Name, .Milliseconds // 1000 as secs)!;\n");
        assert_eq!(fmt("fn f(x:i64)->String<20>?=Music.T.where(.a== -x&&!.b).select(.c).first()!;"), "fn f(x: i64) -> String<20>? = Music.T.where(.a == -x && !.b).select(.c).first()!;\n");
        let long = "Music.Track.where(.Milliseconds > 300000 && .UnitPrice > 0.99d).join(Music.Album).order_by(.Track.Name).select(.Track.Name, .Album.Title as album)!;";
        assert_eq!(
            fmt(long),
            "Music.Track\n    .where(.Milliseconds > 300000 && .UnitPrice > 0.99d)\n    .join(Music.Album)\n    .order_by(.Track.Name)\n    .select(.Track.Name, .Album.Title as album)!;\n"
        );
        // a table: one column per line, with a trailing comma
        assert_eq!(fmt("M.create table T { id: i64 @pk @auto, name: String<20> @unique }!;"), "M.create table T {\n    id:   i64 @pk @auto,\n    name: String<20> @unique,\n}!;\n");
        // records line their values up when they break, not on one line
        assert_eq!(fmt("M.T.insert({ a: 1, bb: 2 })!;"), "M.T.insert({ a: 1, bb: 2 })!;\n");
        let long = format!("M.T.insert({{ a: 1, {}: 2 }})!;", "b".repeat(90));
        assert_eq!(fmt(&long), format!("M.T.insert({{\n    a:{} 1,\n    {}: 2,\n}})!;\n", " ".repeat(89), "b".repeat(90)));
        // blocks: one statement per line
        assert_eq!(
            fmt("let trigger t = M.T.after_insert().run(new => { M.Log.insert({ id: new.id })!; fail(\"x\")!; })!;"),
            "let trigger t = M.T.after_insert().run(new => {\n    M.Log.insert({ id: new.id })!;\n    fail(\"x\")!;\n})!;\n"
        );
    }

    #[test]
    fn comments_and_blank_lines_are_kept() {
        let src = "--- doc\nfn f() = M.T.all_rows().all_cols()!; -- trailing\n\n\n/* block */\nalias a = .x > 1; -- after\nM.create table T {\n  a: i64, -- the a\n  b: i64 -- the b\n}!;\n-- end\n";
        let out = fmt(src);
        assert_eq!(out, "--- doc\nfn f() = M.T.all_rows().all_cols()!; -- trailing\n\n/* block */\nalias a = .x > 1; -- after\nM.create table T {\n    a: i64, -- the a\n    b: i64, -- the b\n}!;\n-- end\n");
        assert!(same_tokens(src, &out));
    }
}

/// Whether `a` followed directly by `b` would start a comment (`--`, `/*`) or end one (`*/`).
pub(super) fn glues_comment(a: &str, b: &str) -> bool {
    a.ends_with('-') && b.starts_with('-')
        || a.ends_with('/') && b.starts_with('*')
        || a.ends_with('*') && b.starts_with('/')
}
