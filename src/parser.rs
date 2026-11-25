use crate::ast::*;
use crate::diag::{Applicability, Diagnostic, Span};
use crate::tokenizer::{DocComment, Token, TokenType as T};

/// Maximum depth of an expression tree (nesting plus operator/method chain length). Later passes
/// recurse over expressions, so this bounds their stack use.
pub const MAX_DEPTH: usize = 256;

pub struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    depth: usize,
    /// Byte offsets of lexer errors; parse errors in the same statement are follow-on noise.
    lex_errors: Vec<usize>,
    stmt_start: usize,
    docs: Vec<DocComment>,
    /// End of the previous item; doc comments between it and a `fn` belong to the `fn`.
    last_item_end: usize,
    /// Position of a `>=` token whose `>` closed a generic type, leaving its `=` unconsumed
    /// (`fn f() -> String<5> = …` lexes as `String < 5 >= …`).
    split_gte: Option<usize>,
    /// `#allow(…)` written inside a trigger body: they apply to the whole item.
    inner_attrs: Vec<LintAttr>,
    pub diags: Vec<Diagnostic>,
}

/// The error has already been reported as a diagnostic; `Err` only tells the caller to recover.
#[derive(Debug)]
pub struct Reported;

type PResult<X> = Result<X, Reported>;

fn describe(t: &Token) -> String {
    match t.token_type {
        T::Eof => "end of file".to_string(),
        T::String => "a string literal".to_string(),
        T::Number => format!("number `{}`", t.value),
        T::Identifier => format!("`{}`", t.value),
        T::DateLit | T::TimeLit | T::DateTimeLit | T::UuidLit | T::BytesLit => "a literal".to_string(),
        _ => format!("`{}`", t.value),
    }
}

/// Binding powers: (left, right). Higher binds tighter. See docs/SPEC.md §8 "Precedence".
fn infix_bp(t: T) -> Option<(u8, u8, BinOp)> {
    Some(match t {
        T::Coalesce => (2, 1, BinOp::Coalesce),
        T::Or => (3, 4, BinOp::Or),
        T::And => (5, 6, BinOp::And),
        T::Eq => (7, 8, BinOp::Eq),
        T::Neq => (7, 8, BinOp::Neq),
        T::Lt => (7, 8, BinOp::Lt),
        T::Lte => (7, 8, BinOp::Lte),
        T::Gt => (7, 8, BinOp::Gt),
        T::Gte => (7, 8, BinOp::Gte),
        T::Add => (9, 10, BinOp::Add),
        T::Sub => (9, 10, BinOp::Sub),
        T::Concat => (9, 10, BinOp::Concat),
        T::Mul => (11, 12, BinOp::Mul),
        T::Fdiv => (11, 12, BinOp::Div),
        T::Div => (11, 12, BinOp::FloorDiv),
        T::Mod => (11, 12, BinOp::Mod),
        _ => return None,
    })
}

const PREFIX_BP: u8 = 13;

/// `a` or `a.b.c` as one name `a.b.c` (bare names and members only).
fn dotted_name(e: &Expr) -> Option<Ident> {
    match &e.kind {
        ExprKind::Name(id) => Some(id.clone()),
        ExprKind::Member { recv, name } => {
            let r = dotted_name(recv)?;
            Some(Ident { name: format!("{}.{}", r.name, name.name), span: r.span.start..name.span.end })
        }
        _ => None,
    }
}

impl<'a> Parser<'a> {
    pub fn new(toks: &'a [Token], lex_errors: Vec<usize>) -> Self {
        Self { toks, pos: 0, depth: 0, lex_errors, stmt_start: 0, docs: Vec::new(), last_item_end: 0, split_gte: None, inner_attrs: Vec::new(), diags: Vec::new() }
    }

    fn err(&mut self, d: Diagnostic) {
        let end = d.primary_span().map(|s| s.end).unwrap_or(usize::MAX);
        if self.lex_errors.iter().any(|&o| o >= self.stmt_start && o <= end) {
            return;
        }
        self.diags.push(d);
    }

    fn peek(&self) -> &'a Token {
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }

    fn peek_at(&self, k: usize) -> &'a Token {
        &self.toks[(self.pos + k).min(self.toks.len() - 1)]
    }

    fn at(&self, t: T) -> bool {
        self.peek().token_type == t
    }

    fn bump(&mut self) -> &'a Token {
        let t = self.peek();
        if t.token_type != T::Eof {
            self.pos += 1;
        }
        t
    }

    fn prev_end(&self) -> usize {
        if self.pos == 0 { 0 } else { self.toks[self.pos - 1].span.end }
    }

    fn eat(&mut self, t: T) -> bool {
        if self.at(t) {
            self.bump();
            true
        }
        else {
            false
        }
    }

    fn error_expected(&mut self, what: &str) {
        let t = self.peek();
        let d = Diagnostic::error("E0101", format!("expected {what}, found {}", describe(t))).primary(t.span.clone(), format!("expected {what}"));
        self.err(d);
    }

    fn expect(&mut self, t: T, what: &str) -> PResult<&'a Token> {
        if self.at(t) {
            Ok(self.bump())
        }
        else {
            self.error_expected(what);
            Err(Reported)
        }
    }

    /// Expects the `;` ending a statement. A missing `;` before a token on a later line gets a fix.
    fn expect_semi(&mut self) -> PResult<()> {
        if self.eat(T::Semicolon) {
            return Ok(());
        }
        let t = self.peek();
        let end = self.prev_end();
        let mut d = Diagnostic::error("E0101", format!("expected `;`, found {}", describe(t)));
        if t.token_type == T::Eof || t.line > self.toks[self.pos.saturating_sub(1)].line {
            // The statement is complete; only the `;` at the end of the line is missing. Keep
            // the statement so it is still checked, and continue with the next line.
            d = d.primary(end..end, "expected `;` here").suggest("add a semicolon", end..end, ";", Applicability::MachineApplicable);
            self.err(d);
            return Ok(());
        }
        d = d.primary(t.span.clone(), "expected `;`");
        self.err(d);
        Err(Reported)
    }

    fn ident(&mut self, what: &str) -> PResult<Ident> {
        let t = self.expect(T::Identifier, what)?;
        Ok(Ident { name: t.value.clone(), span: t.span.clone() })
    }

    /// A name after `.`: identifiers and keywords both work (columns may be called `type`).
    fn member_name(&mut self) -> PResult<Ident> {
        self.any_name("a name after `.`")
    }

    /// An identifier or keyword; `what` describes it in the error.
    fn any_name(&mut self, what: &str) -> PResult<Ident> {
        let t = self.peek();
        if t.is_name() {
            self.bump();
            Ok(Ident { name: t.value.clone(), span: t.span.clone() })
        }
        else {
            self.error_expected(what);
            Err(Reported)
        }
    }

    /// Skips to just after the next `;` at nesting depth 0 (or to a closing `}` / EOF).
    fn recover(&mut self) {
        let mut depth: i32 = 0;
        loop {
            match self.peek().token_type {
                T::Eof => return,
                T::Lpar | T::LBracket | T::LBrace => depth += 1,
                T::Rpar | T::RBracket | T::RBrace => {
                    depth -= 1;
                    if depth < 0 {
                        // stray closer: skip it and keep going at depth 0
                        depth = 0;
                    }
                }
                T::Semicolon if depth == 0 => {
                    self.bump();
                    return;
                }
                _ => {}
            }
            self.bump();
        }
    }

    pub fn parse_program(&mut self) -> Program {
        let mut items = Vec::new();
        let mut pending: Vec<LintAttr> = Vec::new();
        while !self.at(T::Eof) {
            let start = self.peek().span.start;
            self.stmt_start = start;
            self.depth = 0;
            self.split_gte = None;
            match self.item(&mut pending) {
                Ok(Some(kind)) => {
                    let span = start..self.prev_end();
                    let mut attrs = std::mem::take(&mut pending);
                    attrs.append(&mut self.inner_attrs);
                    items.push(Item { attrs, kind, span, imported: false, ns: None });
                    self.last_item_end = self.prev_end();
                }
                Ok(None) => {}
                Err(Reported) => {
                    pending.clear();
                    self.inner_attrs.clear();
                    self.recover();
                    self.last_item_end = self.prev_end();
                }
            }
        }
        for a in pending {
            self.err(
                Diagnostic::error("E0703", "lint attribute is not followed by an item")
                    .primary(a.span.clone(), "nothing to apply this to")
                    .suggest("to apply it to the whole file, end it with `;`", a.span.end..a.span.end, ";", Applicability::MaybeIncorrect),
            );
        }
        Program { items }
    }

    /// Parses one item. `Ok(None)` means an item-scoped attribute was collected into `pending`.
    fn item(&mut self, pending: &mut Vec<LintAttr>) -> PResult<Option<ItemKind>> {
        let t = self.peek();
        match t.token_type {
            T::Hashtag => self.directive(pending),
            T::Alias => {
                self.bump();
                let name = self.ident("an alias name")?;
                self.expect(T::Assign, "`=`")?;
                let value = self.expr(0)?;
                if self.at(T::Bang) {
                    let b = self.peek().span.clone();
                    self.err(
                        Diagnostic::error("E0102", "an alias cannot be fired")
                            .primary(b.clone(), "`!` is only allowed at the end of a statement that runs a query")
                            .suggest("remove the `!` and fire the alias where it is used", b, "", Applicability::MachineApplicable),
                    );
                    return Err(Reported);
                }
                self.expect_semi()?;
                Ok(Some(ItemKind::Alias { name, value }))
            }
            T::Fn => self.fn_item().map(Some),
            T::Let => {
                self.bump();
                let rec = self.eat(T::Rec);
                // `view` / `temp` are lifetimes only before a name: `let view = …` names a CTE `view`
                let life = match self.peek().value.as_str() {
                    "view" if self.peek_at(1).token_type == T::Identifier => LetLife::View,
                    "temp" if self.peek_at(1).token_type == T::Identifier => LetLife::Temp,
                    "trigger" if self.peek_at(1).token_type == T::Identifier && !rec => LetLife::Trigger,
                    _ => LetLife::Cte,
                };
                if life != LetLife::Cte {
                    self.bump();
                }
                let name = self.ident("a name for the `let`")?;
                self.expect(T::Assign, "`=`")?;
                let value = if life == LetLife::Trigger { self.trigger_chain(&name)? } else { self.expr(0)? };
                if life == LetLife::Trigger {
                    if !self.eat(T::Bang) {
                        let at = self.prev_end();
                        self.err(
                            Diagnostic::error("E0105", format!("`let trigger {}` creates a trigger, so it must be fired", name.name))
                                .primary(at..at, "missing `!`")
                                .suggest("fire it", at..at, "!", Applicability::MachineApplicable),
                        );
                    }
                    self.expect_semi()?;
                    return Ok(Some(ItemKind::Let { name, value, rec, life }));
                }
                if life != LetLife::Cte {
                    // creating a view is a schema change: fired like `create table`
                    if !self.eat(T::Bang) {
                        let at = self.prev_end();
                        self.err(
                            Diagnostic::error("E0105", format!("`let {} {}` creates a view, so it must be fired", if life == LetLife::View { "view" } else { "temp" }, name.name))
                                .primary(at..at, "missing `!`")
                                .suggest("fire it", at..at, "!", Applicability::MachineApplicable),
                        );
                        // keep the view, so its uses are not reported too
                    }
                    self.expect_semi()?;
                    return Ok(Some(ItemKind::Let { name, value, rec, life }));
                }
                if self.at(T::Bang) {
                    let b = self.peek().span.clone();
                    self.err(
                        Diagnostic::error("E0102", "a `let` cannot be fired")
                            .primary(b.clone(), "`let` names a query; fire the statement that uses it")
                            .suggest("remove the `!`", b, "", Applicability::MachineApplicable),
                    );
                    return Err(Reported);
                }
                self.expect_semi()?;
                Ok(Some(ItemKind::Let { name, value, rec, life }))
            }
            T::Type => {
                self.bump();
                let name = self.ident("a name for the type")?;
                if self.peek_at(1).token_type == T::Identifier && self.peek_at(1).value == "enum" {
                    return match self.enum_members() {
                        Ok(members) => Ok(Some(ItemKind::EnumDef { name, members })),
                        Err(Reported) => {
                            self.recover();
                            Ok(Some(ItemKind::Unsupported { name: Some(name) }))
                        }
                    };
                }
                match self.record_fields() {
                    Ok(fields) => Ok(Some(ItemKind::TypeDef { name, fields })),
                    Err(Reported) => {
                        // uses of the name are follow-on errors
                        self.recover();
                        Ok(Some(ItemKind::Unsupported { name: Some(name) }))
                    }
                }
            }
            T::Use => {
                self.bump();
                let p = self.expect(T::String, "a file path such as `\"./common.yql\"`")?;
                let (path, path_span) = (p.value.clone(), p.span.clone());
                let alias = if self.eat(T::As) { Some(self.ident("a name for the file's definitions, e.g. `lib`")?) } else { None };
                self.expect_semi()?;
                Ok(Some(ItemKind::Use { path, path_span, alias }))
            }
            T::Tx | T::Create | T::Rec => {
                let span = t.span.clone();
                let (msg, help) = match t.token_type {
                    T::Tx => ("a transaction belongs to a database", "write `Db.tx { stmt!; stmt!; }`"),
                    T::Create => ("`create table` belongs to a database", "write `Db.create table Name { col: T, … }!;`"),
                    _ => ("`rec` can only follow `let`", "write `let rec name = base.union_all(step);`"),
                };
                self.err(Diagnostic::error("E0101", msg).primary(span, format!("unexpected `{}`", t.value)).help(help));
                self.bump();
                self.eat(T::Rec);
                let name = if self.at(T::Identifier) { Some(Ident { name: self.peek().value.clone(), span: self.peek().span.clone() }) } else { None };
                self.recover();
                Ok(Some(ItemKind::Unsupported { name }))
            }
            T::Semicolon => {
                let span = t.span.clone();
                self.bump();
                self.err(
                    Diagnostic::error("E0101", "unexpected `;`")
                        .primary(span.clone(), "empty statement")
                        .suggest("remove it", span, "", Applicability::MachineApplicable),
                );
                Ok(None)
            }
            _ => {
                let expr = self.expr(0)?;
                if self.at(T::LBrace) {
                    if let ExprKind::Member { recv, name } = &expr.kind
                        && name.name == "tx"
                        && let Some(db) = dotted_name(recv)
                    {
                        // `lib.Db.tx { … }` names the database of a file imported as `lib`
                        return self.tx_block(db);
                    }
                    let s = self.peek().span.clone();
                    self.err(Diagnostic::error("E0101", "unexpected block").primary(s, "a `{ … }` block can only follow `DB.tx`").help("transactions are written `DB.tx { stmt!; stmt!; }`"));
                    return Err(Reported);
                }
                if self.at(T::Bang) {
                    let bang = self.bump().span.clone();
                    if self.at(T::Bang) {
                        let s = self.peek().span.clone();
                        self.err(
                            Diagnostic::error("E0102", "a statement can only be fired once")
                                .primary(s.clone(), "second `!`")
                                .suggest("remove it", s, "", Applicability::MachineApplicable),
                        );
                        return Err(Reported);
                    }
                    self.expect_semi()?;
                    Ok(Some(ItemKind::Fire { expr, bang }))
                }
                else {
                    self.expect_semi()?;
                    Ok(Some(ItemKind::Bare { expr }))
                }
            }
        }
    }

    /// `DB.tx { stmt!; … }`: every statement inside must be fired. After an error inside, the rest
    /// of the block is skipped, so the closing `}` does not cause a follow-on error.
    fn tx_block(&mut self, db: Ident) -> PResult<Option<ItemKind>> {
        self.expect(T::LBrace, "`{`")?;
        let r = self.tx_body(db);
        if r.is_err() {
            let mut depth = 0i32;
            loop {
                match self.peek().token_type {
                    T::Eof => break,
                    T::LBrace | T::Lpar | T::LBracket => depth += 1,
                    T::RBrace if depth == 0 => {
                        self.bump();
                        self.eat(T::Semicolon);
                        break;
                    }
                    T::RBrace | T::Rpar | T::RBracket => depth -= 1,
                    _ => {}
                }
                self.bump();
            }
            return Ok(None);
        }
        r
    }

    fn tx_body(&mut self, db: Ident) -> PResult<Option<ItemKind>> {
        let mut stmts = Vec::new();
        while !self.at(T::RBrace) && !self.at(T::Eof) {
            if self.inner_lint_attr("`tx` block")? {
                continue;
            }
            if matches!(self.peek().token_type, T::Alias | T::Fn | T::Let | T::Hashtag) {
                let s = self.peek().span.clone();
                self.err(Diagnostic::error("E0101", "only fired statements can appear in a `tx { … }` block").primary(s, "not a statement").help("define aliases and fns above the transaction"));
                return Err(Reported);
            }
            let expr = self.expr(0)?;
            if self.at(T::LBrace) {
                let s = self.peek().span.clone();
                self.err(Diagnostic::error("E0101", "transactions cannot be nested").primary(s, "a `tx` block inside a `tx` block"));
                return Err(Reported);
            }
            if !self.at(T::Bang) {
                let end = expr.span.end;
                self.err(
                    Diagnostic::error("E0105", "statements in a transaction must be fired")
                        .primary(expr.span.clone(), "this statement is never run")
                        .suggest("fire it with `!`", end..end, "!", Applicability::MachineApplicable),
                );
                return Err(Reported);
            }
            let bang = self.bump().span.clone();
            self.expect_semi()?;
            stmts.push((expr, bang));
        }
        let close = self.expect(T::RBrace, "`}` closing the transaction")?.span.clone();
        self.eat(T::Semicolon);
        Ok(Some(ItemKind::Tx { db, stmts, close }))
    }

    fn directive(&mut self, pending: &mut Vec<LintAttr>) -> PResult<Option<ItemKind>> {
        let hash = self.bump().span.clone();
        let name = self.ident("a directive name after `#`")?;
        match name.name.as_str() {
            "warn" | "deny" if self.at(T::Identifier) => {
                let metric = self.ident("`rows` or `ratio`")?;
                self.expect(T::Gt, "`>`")?;
                let n = self.expect(T::Number, "a number")?;
                let (value, value_span) = (n.value.clone(), n.span.clone());
                self.expect_semi()?;
                Ok(Some(ItemKind::Threshold { level: name, metric, value, value_span }))
            }
            "impact" => {
                let v = self.ident("`on` or `off`")?;
                let on = match v.name.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => {
                        self.err(Diagnostic::error("E0101", format!("expected `on` or `off`, found `{}`", v.name)).primary(v.span, "expected `on` or `off`"));
                        return Err(Reported);
                    }
                };
                self.expect_semi()?;
                Ok(Some(ItemKind::Impact { on }))
            }
            "guards" => {
                let v = self.ident("`silent` or `loud`")?;
                let loud = match v.name.as_str() {
                    "silent" => false,
                    "loud" => true,
                    _ => {
                        self.err(Diagnostic::error("E0101", format!("expected `silent` or `loud`, found `{}`", v.name)).primary(v.span, "expected `silent` or `loud`"));
                        return Err(Reported);
                    }
                };
                let span = name.span.start..v.span.end;
                self.expect_semi()?;
                Ok(Some(ItemKind::Guards { loud, span }))
            }
            "pedantic" if self.at(T::Semicolon) => {
                self.bump();
                Ok(Some(ItemKind::Pedantic))
            }
            "strict" if self.at(T::Semicolon) => {
                self.bump();
                Ok(Some(ItemKind::Strict))
            }
            "allow" | "warn" | "deny" if self.at(T::Lpar) => {
                self.bump();
                let parsed = (|| -> PResult<(Ident, Option<String>)> {
                    let lint = self.member_name()?;
                    let mut reason = None;
                    if self.eat(T::Comma) {
                        let r = self.expect(T::String, "a reason string")?;
                        reason = Some(r.value.clone());
                    }
                    self.expect(T::Rpar, "`)`")?;
                    Ok((lint, reason))
                })();
                let Ok((lint, reason)) = parsed else {
                    // skip the rest of the attribute only, not the item it belongs to
                    while !matches!(self.peek().token_type, T::Rpar | T::Semicolon | T::Eof) {
                        self.bump();
                    }
                    self.eat(T::Rpar);
                    self.eat(T::Semicolon);
                    return Ok(None);
                };
                let attr = LintAttr { level: name, lint, reason, span: hash.start..self.prev_end() };
                if self.eat(T::Semicolon) {
                    for p in pending.drain(..) {
                        self.err(
                            Diagnostic::error("E0703", "lint attribute is not followed by an item")
                                .primary(p.span.clone(), "nothing to apply this to")
                                .secondary(attr.span.clone(), "a file-wide attribute is not an item")
                                .suggest("to apply it to the whole file, end it with `;`", p.span.end..p.span.end, ";", Applicability::MaybeIncorrect),
                        );
                    }
                    Ok(Some(ItemKind::FileLint(attr)))
                }
                else {
                    pending.push(attr);
                    Ok(None)
                }
            }
            _ if self.at(T::Assign) => {
                self.bump();
                let dialect = self.ident("a dialect such as `sqlite`")?;
                self.expect(T::Lpar, "`(`")?;
                let conn = self.expect(T::String, "a connection string")?;
                let (conn_s, conn_span) = (conn.value.clone(), conn.span.clone());
                self.expect(T::Rpar, "`)`")?;
                self.expect_semi()?;
                Ok(Some(ItemKind::Db { name, dialect, conn: conn_s, conn_span }))
            }
            _ => {
                let span = hash.start..name.span.end;
                let mut d = Diagnostic::error("E0101", format!("unknown directive `#{}`", name.name))
                    .primary(span, "not a directive")
                    .note("directives: `#allow(…)`, `#warn(…)`, `#deny(…)`, `#warn rows > N;`, `#deny ratio > R;`, `#impact on;`, `#guards loud;`, `#pedantic;`, `#strict;`; a database is `#Name = sqlite(\"path\");`");
                if let Some(s) = crate::diag::did_you_mean(&name.name, ["allow", "warn", "deny", "impact", "guards", "pedantic", "strict"]) {
                    let s = s.to_string();
                    d = d.suggest(format!("did you mean `#{s}`?"), name.span.clone(), s, Applicability::MaybeIncorrect);
                }
                self.err(d);
                Err(Reported)
            }
        }
    }

    pub fn expr(&mut self, min_bp: u8) -> PResult<Expr> {
        let saved = self.depth;
        let r = self.deeper().and_then(|()| self.expr_inner(min_bp));
        self.depth = saved;
        r
    }

    fn expr_inner(&mut self, min_bp: u8) -> PResult<Expr> {
        let lhs = self.prefix()?;
        // Each operator or method call in a chain wraps `lhs` one level deeper; count those
        // levels against the same limit as nesting.
        let saved = self.depth;
        let r = self.chain(lhs, min_bp);
        self.depth = saved;
        r
    }

    fn deeper(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let s = self.peek().span.clone();
            self.err(
                Diagnostic::error("E0101", "expression is too deeply nested or too long")
                    .primary(s, "limit reached here")
                    .note(format!("an expression may be at most {MAX_DEPTH} levels deep, counting operators and method calls in a chain"))
                    .help("split it up with `alias`"),
            );
            return Err(Reported);
        }
        Ok(())
    }

    fn chain(&mut self, mut lhs: Expr, min_bp: u8) -> PResult<Expr> {
        loop {
            let t = self.peek();
            if t.token_type == T::Dot {
                self.deeper()?;
                lhs = self.postfix(lhs)?;
                continue;
            }
            let Some((lbp, rbp, op)) = infix_bp(t.token_type) else { break };
            if lbp < min_bp {
                break;
            }
            let op_span = t.span.clone();
            self.deeper()?;
            self.bump();
            if op.is_comparison()
                && let ExprKind::Binary { op: prev, .. } = &lhs.kind
                    && prev.is_comparison() {
                        self.err(
                            Diagnostic::error("E0104", "comparison operators cannot be chained")
                                .primary(op_span, "second comparison")
                                .secondary(lhs.span.clone(), "first comparison")
                                .help("combine them with `&&`, e.g. `a < b && b < c`, or use `.between(lo, hi)`"),
                        );
                        return Err(Reported);
                    }
            let rhs = self.expr(rbp)?;
            let span = lhs.span.start..rhs.span.end;
            lhs = Expr { kind: ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span };
        }
        Ok(lhs)
    }

    fn postfix(&mut self, recv: Expr) -> PResult<Expr> {
        let dot = self.bump().span.clone();
        let name = self.member_name()?;
        if name.name == "create" && self.at(T::Table) {
            return self.create_table(recv, name.span.start);
        }
        let next_is = |me: &Self, word: &str| me.at(T::Identifier) && me.peek().value == word;
        if name.name == "create" && next_is(self, "trigger") {
            return self.old_create_trigger(recv, name.span.start);
        }
        if name.name == "drop" && next_is(self, "trigger") {
            self.bump();
            let trigger = self.ident("the trigger's name")?;
            let span = recv.span.start..trigger.span.end;
            self.err(
                Diagnostic::error("E0101", "`Db.drop trigger name` is not YQL syntax")
                    .primary(span.clone(), "SQL-style syntax")
                    .suggest("a trigger is dropped by its name", span.clone(), format!("{}.drop()", trigger.name), Applicability::MachineApplicable),
            );
            return Ok(Expr { kind: ExprKind::Error, span });
        }
        if name.name == "add_column" && self.at(T::Lpar) {
            self.bump();
            let col = self.column_def()?;
            self.expect(T::Rpar, "`)`")?;
            let call_span = dot.start..self.prev_end();
            let span = recv.span.start..self.prev_end();
            return Ok(Expr { kind: ExprKind::AddColumn { recv: Box::new(recv), col: Box::new(col), call_span }, span });
        }
        if self.at(T::Lpar) {
            let args = self.args()?;
            let call_span = dot.start..self.prev_end();
            let span = recv.span.start..self.prev_end();
            Ok(Expr { kind: ExprKind::Method { recv: Box::new(recv), name, args, call_span }, span })
        }
        else {
            let span = recv.span.start..name.span.end;
            Ok(Expr { kind: ExprKind::Member { recv: Box::new(recv), name }, span })
        }
    }

    /// `create table Name { col: T @attr = default, …, @index(a, b), }` after `Db.`.
    fn create_table(&mut self, db: Expr, start: usize) -> PResult<Expr> {
        self.expect(T::Table, "`table`")?;
        let name = self.ident("a table name")?;
        let head_span = start..name.span.end;
        self.expect(T::LBrace, "`{`")?;
        let mut columns = Vec::new();
        let mut attrs = Vec::new();
        while !self.at(T::RBrace) {
            if self.at(T::At) {
                attrs.push(self.attr()?);
            }
            else {
                columns.push(self.column_def()?);
            }
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect(T::RBrace, "`,` or `}`")?;
        let span = db.span.start..self.prev_end();
        Ok(Expr { kind: ExprKind::CreateTable(Box::new(CreateTable { db, name, columns, attrs, head_span })), span })
    }

    /// A contextual word of the trigger syntax (`before`, `on`, `of`, …).
    fn word(&mut self, words: &[&str], what: &str) -> PResult<Ident> {
        let t = self.peek();
        if t.is_name() && words.contains(&t.value.as_str()) {
            self.bump();
            return Ok(Ident { name: t.value.clone(), span: t.span.clone() });
        }
        self.error_expected(what);
        Err(Reported)
    }

    /// `#allow(lint, "reason")` before a statement of a trigger body or `tx` block: it applies to
    /// the whole item. Returns whether one was read.
    fn inner_lint_attr(&mut self, what: &str) -> PResult<bool> {
        if !(self.at(T::Hashtag) && matches!(self.peek_at(1).value.as_str(), "allow" | "warn" | "deny") && self.peek_at(2).token_type == T::Lpar) {
            return Ok(false);
        }
        let mut local = Vec::new();
        if let Some(ItemKind::FileLint(a)) = self.directive(&mut local)? {
            self.err(
                Diagnostic::error("E0703", format!("a file-wide lint attribute cannot be inside a {what}"))
                    .primary(a.span.clone(), "ends with `;`")
                    .help(format!("remove the `;` to apply it to the whole {what}, or move it to the top of the file")),
            );
            return Ok(true);
        }
        self.inner_attrs.append(&mut local);
        Ok(true)
    }

    /// The `{ stmt!; … }` body of a trigger.
    fn trigger_body(&mut self) -> PResult<Vec<(Expr, Span)>> {
        self.expect(T::LBrace, "`{` and the statements of the trigger")?;
        let mut body = Vec::new();
        while !self.at(T::RBrace) && !self.at(T::Eof) {
            if self.inner_lint_attr("trigger")? {
                continue;
            }
            if self.at(T::If) {
                let e = self.trigger_if()?;
                let end = e.span.end;
                body.push((e, end - 1..end));
                continue;
            }
            if matches!(self.peek().token_type, T::Alias | T::Fn | T::Let | T::Hashtag) {
                let s = self.peek().span.clone();
                self.err(Diagnostic::error("E0101", "only fired statements can appear in a trigger").primary(s, "not a statement").help("define aliases and fns outside the trigger; SQLite has no CTEs in triggers, so a `let` cannot be used"));
                return Err(Reported);
            }
            let expr = self.expr(0)?;
            if !self.at(T::Bang) {
                let end = expr.span.end;
                self.err(
                    Diagnostic::error("E0105", "statements in a trigger must be fired")
                        .primary(expr.span.clone(), "this statement is never run")
                        .suggest("fire it with `!`", end..end, "!", Applicability::MachineApplicable),
                );
                return Err(Reported);
            }
            let bang = self.bump().span.clone();
            self.expect_semi()?;
            body.push((expr, bang));
        }
        self.expect(T::RBrace, "`}` closing the trigger")?;
        Ok(body)
    }

    /// `if c { stmt!; … } else if d { … } else { … }` in a trigger body.
    fn trigger_if(&mut self) -> PResult<Expr> {
        let start = self.expect(T::If, "`if`")?.span.start;
        let cond = self.expr(0)?;
        let then = self.trigger_body()?;
        let otherwise = if self.eat(T::Else) {
            if self.at(T::If) {
                let e = self.trigger_if()?;
                let end = e.span.end;
                vec![(e, end - 1..end)]
            }
            else {
                self.trigger_body()?
            }
        }
        else {
            Vec::new()
        };
        Ok(Expr { kind: ExprKind::TriggerIf { cond: Box::new(cond), then, otherwise }, span: start..self.prev_end() })
    }

    /// The rows of a trigger's lambda: `new =>`, `(old, new) =>`.
    fn trigger_params(&mut self) -> PResult<Vec<Ident>> {
        let mut params = Vec::new();
        if self.eat(T::Lpar) {
            while !self.at(T::Rpar) {
                params.push(self.ident("a name for a row")?);
                if !self.eat(T::Comma) {
                    break;
                }
            }
            self.expect(T::Rpar, "`,` or `)`")?;
        }
        else {
            params.push(self.ident("a name for the row, e.g. `new =>`")?);
        }
        self.expect(T::FatArrow, "`=>`")?;
        Ok(params)
    }

    /// After `let trigger name =`: `Target.<timing>_<event>(cols) [.when(rows => cond)]
    /// .run(rows => { stmt!; … })`, where Target is `Db.Table` or the name of a `let view`.
    fn trigger_chain(&mut self, name: &Ident) -> PResult<Expr> {
        const EVENTS: &[&str] = &["before_insert", "after_insert", "instead_of_insert", "before_update", "after_update", "instead_of_update", "before_delete", "after_delete", "instead_of_delete"];
        let first = self.ident("the table, e.g. `Music.Track`")?;
        let start = first.span.start;
        let mut path = vec![first];
        let method = loop {
            self.expect(T::Dot, "`.` and the trigger's timing, e.g. `.after_insert()`")?;
            let m = self.member_name()?;
            if EVENTS.contains(&m.name.as_str()) {
                break m;
            }
            if !self.at(T::Dot) {
                let mut d = Diagnostic::error("E0101", format!("`.{}` is not the timing of a trigger", m.name)).primary(m.span.clone(), "expected e.g. `.after_insert()`");
                if let Some(sug) = crate::diag::did_you_mean(&m.name, EVENTS.iter().copied()) {
                    d = d.suggest(format!("did you mean `.{sug}()`?"), m.span.clone(), sug, Applicability::MaybeIncorrect);
                }
                self.err(d.note("the timings are `before_`, `after_` and `instead_of_` (on views) with `insert`, `update` and `delete`"));
                return Err(Reported);
            }
            path.push(m);
        };
        let (timing, event) = method.name.split_once('_').expect("every event name has a `_`");
        let (timing, event) = match (timing, event) {
            ("before", e) => (TriggerTiming::Before, e),
            ("after", e) => (TriggerTiming::After, e),
            (_, e) => (TriggerTiming::InsteadOf, e.trim_start_matches("of_")),
        };
        let event = match event {
            "insert" => TriggerEvent::Insert,
            "update" => TriggerEvent::Update,
            _ => TriggerEvent::Delete,
        };
        // `after_update(.Name, .Composer)`: only updates that set one of them
        self.expect(T::Lpar, "`(`")?;
        let mut of = Vec::new();
        while !self.at(T::Rpar) {
            let e = self.expr(0)?;
            let ExprKind::Column(id) = e.kind else {
                self.err(Diagnostic::error("E0101", "expected a column such as `.Name`").primary(e.span, "not a column"));
                return Err(Reported);
            };
            of.push(id);
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect(T::Rpar, "`,` or `)`")?;
        let head_span = start..self.prev_end();
        if !of.is_empty() && event != TriggerEvent::Update {
            self.err(Diagnostic::error("E0101", format!("`.{}()` takes no columns", method.name)).primary(of[0].span.start..of[of.len() - 1].span.end, "only an update sets some columns").help("list columns on `.after_update(.Name)`, `.before_update(…)` or `.instead_of_update(…)`"));
            return Err(Reported);
        }
        let mut when = None;
        let mut body = None;
        while self.at(T::Dot) {
            self.bump();
            let m = self.member_name()?;
            match m.name.as_str() {
                "when" if when.is_none() && body.is_none() => {
                    self.expect(T::Lpar, "`(`")?;
                    let params = self.trigger_params()?;
                    let cond = self.expr(0)?;
                    self.expect(T::Rpar, "`)`")?;
                    when = Some((params, cond));
                }
                "run" if body.is_none() => {
                    self.expect(T::Lpar, "`(`")?;
                    let params = self.trigger_params()?;
                    let stmts = self.trigger_body()?;
                    self.expect(T::Rpar, "`)`")?;
                    body = Some((params, stmts));
                }
                _ => {
                    let what = if body.is_some() { "`.run(...)` ends a trigger" } else { "a trigger takes `.when(...)` and then `.run(...)`" };
                    self.err(Diagnostic::error("E0101", format!("`.{}` cannot be used here", m.name)).primary(m.span.clone(), "unexpected").note(what));
                    return Err(Reported);
                }
            }
        }
        let Some((params, body)) = body else {
            let at = self.prev_end();
            self.err(Diagnostic::error("E0101", "a trigger needs `.run(row => { … })`").primary(at..at, "the statements it runs are missing").help("e.g. `.run(new => { Db.Log.insert({ … })!; })`"));
            return Err(Reported);
        };
        // `Db.Table`, or `lib.Db.Table` for a database of a file imported as `lib`
        let target = path.pop().expect("at least one name");
        let db = (!path.is_empty()).then(|| {
            let mut names = path.into_iter();
            let first = names.next().expect("not empty");
            let mut e = Expr { span: first.span.clone(), kind: ExprKind::Name(first) };
            for n in names {
                let span = e.span.start..n.span.end;
                e = Expr { kind: ExprKind::Member { recv: Box::new(e), name: n }, span };
            }
            e
        });
        let span = start..self.prev_end();
        Ok(Expr { kind: ExprKind::CreateTrigger(Box::new(CreateTrigger { db, name: name.clone(), timing, event, of, target, when, params, body, head_span })), span })
    }

    /// The SQL-like form of earlier versions, `Db.create trigger name … on T { … }`: parsed so the
    /// rest of the file is checked, and reported with the chained form.
    fn old_create_trigger(&mut self, db: Expr, start: usize) -> PResult<Expr> {
        self.bump();
        let name = self.ident("a name for the trigger")?;
        let timing = self.word(&["before", "after", "instead"], "`before`, `after` or `instead of`")?.name;
        if timing == "instead" {
            self.word(&["of"], "`of` (the timing is `instead of`)")?;
        }
        let event = self.word(&["insert", "update", "delete"], "`insert`, `update` or `delete`")?.name;
        let mut of = Vec::new();
        if event == "update" && self.peek().is_name() && self.peek().value == "of" {
            self.bump();
            self.expect(T::Lpar, "`(`")?;
            while !self.at(T::Rpar) {
                of.push(format!(".{}", self.any_name("a column name")?.name));
                if !self.eat(T::Comma) {
                    break;
                }
            }
            self.expect(T::Rpar, "`,` or `)`")?;
        }
        self.word(&["on"], "`on` and the table or view")?;
        let target = self.ident("the table or view the trigger is on")?;
        let head = start..target.span.end;
        let has_when = self.peek().is_name() && self.peek().value == "when";
        if has_when {
            self.bump();
            self.expr(0)?;
        }
        self.trigger_body()?;
        let rows = match event.as_str() {
            "insert" => "new",
            "delete" => "old",
            _ => "(old, new)",
        };
        let timing = if timing == "instead" { "instead_of".to_string() } else { timing };
        let db_name = match &db.kind {
            ExprKind::Name(d) => d.name.clone(),
            _ => "Db".to_string(),
        };
        let when = if has_when { format!(".when({rows} => …)") } else { String::new() };
        self.err(
            Diagnostic::error("E0101", "`Db.create trigger …` is not YQL syntax")
                .primary(head, "SQL-style syntax")
                .help(format!("write `let trigger {} = {db_name}.{}.{timing}_{event}({}){when}.run({rows} => {{ … }})!;`", name.name, target.name, of.join(", "))),
        );
        Ok(Expr { kind: ExprKind::Error, span: db.span.start..self.prev_end() })
    }

    /// `name: T @attr… = default`
    fn column_def(&mut self) -> PResult<ColumnDef> {
        let name = self.any_name("a column name")?;
        self.expect(T::Colon, "`:` and the column type")?;
        let ty = self.ty()?;
        let mut attrs = Vec::new();
        // `String<20> @unique`: a `>` closing the type cannot have merged with `@`
        while self.split_gte.is_none() && self.at(T::At) {
            attrs.push(self.attr()?);
        }
        let default = if self.eat_assign() { Some(self.expr(0)?) } else { None };
        let span = name.span.start..self.prev_end();
        Ok(ColumnDef { name, ty, attrs, default, span })
    }

    /// `@name` or `@name(arg, …)`
    fn attr(&mut self) -> PResult<Attr> {
        let start = self.expect(T::At, "`@`")?.span.start;
        let name = self.any_name("an attribute name after `@`")?;
        let mut args = Vec::new();
        if self.eat(T::Lpar) {
            while !self.at(T::Rpar) {
                args.push(self.expr(0)?);
                if !self.eat(T::Comma) {
                    break;
                }
            }
            self.expect(T::Rpar, "`,` or `)`")?;
        }
        Ok(Attr { name, args, span: start..self.prev_end() })
    }

    /// A call's arguments, positional or `name: value`. Where names are allowed (calls of fns and
    /// `.over(...)`) is checked later.
    fn args(&mut self) -> PResult<Vec<Arg>> {
        self.expect(T::Lpar, "`(`")?;
        let mut args = Vec::new();
        while !self.at(T::Rpar) {
            let mut arg_name = None;
            if self.at(T::Identifier) && self.peek_at(1).token_type == T::Colon {
                let t = self.bump();
                arg_name = Some(Ident { name: t.value.clone(), span: t.span.clone() });
                self.bump();
            }
            let expr = self.expr(0)?;
            let alias = if self.eat(T::As) { Some(self.member_name()?) } else { None };
            args.push(Arg { expr, alias, name: arg_name });
            if !self.eat(T::Comma) {
                break;
            }
        }
        if !self.at(T::Rpar) && self.at(T::Bang) {
            let s = self.peek().span.clone();
            self.err(
                Diagnostic::error("E0102", "`!` can only end a statement")
                    .primary(s, "a query cannot be fired inside an expression")
                    .help("pass the query without `!`; the statement that uses it is fired as a whole"),
            );
            return Err(Reported);
        }
        self.expect(T::Rpar, "`,` or `)`")?;
        Ok(args)
    }

    fn lit(&mut self, kind: ExprKind) -> PResult<Expr> {
        let t = self.bump();
        Ok(Expr { kind, span: t.span.clone() })
    }

    fn prefix(&mut self) -> PResult<Expr> {
        let t = self.peek();
        let v = t.value.clone();
        match t.token_type {
            T::Number => self.lit(ExprKind::Number(v)),
            // already reported by the lexer
            T::Invalid => self.lit(ExprKind::Error),
            T::String => self.lit(ExprKind::Str(v)),
            T::DateLit => self.lit(ExprKind::Date(v)),
            T::TimeLit => self.lit(ExprKind::Time(v)),
            T::DateTimeLit => self.lit(ExprKind::DateTime(v)),
            T::UuidLit => self.lit(ExprKind::Uuid(v)),
            T::BytesLit => self.lit(ExprKind::Bytes(v)),
            T::True => self.lit(ExprKind::Bool(true)),
            T::False => self.lit(ExprKind::Bool(false)),
            T::Null => self.lit(ExprKind::Null),
            T::Sub | T::Bang | T::Not => {
                let op = if t.token_type == T::Sub { UnOp::Neg } else { UnOp::Not };
                let start = self.bump().span.start;
                let expr = self.expr(PREFIX_BP)?;
                let span = start..expr.span.end;
                Ok(Expr { kind: ExprKind::Unary { op, expr: Box::new(expr) }, span })
            }
            T::Dot => {
                let start = self.bump().span.start;
                let name = self.member_name()?;
                let span = start..name.span.end;
                Ok(Expr { kind: ExprKind::Column(name), span })
            }
            T::Identifier if self.peek_at(1).token_type == T::FatArrow => {
                let start = t.span.start;
                let p = Ident { name: v, span: t.span.clone() };
                self.bump();
                self.bump();
                self.lambda(start, vec![p])
            }
            T::Identifier if v == "raw" && self.peek_at(1).token_type == T::Lt => self.raw(),
            T::Identifier => {
                let name = Ident { name: v, span: t.span.clone() };
                self.bump();
                if self.at(T::Lpar) {
                    let args = self.args()?;
                    let span = name.span.start..self.prev_end();
                    Ok(Expr { kind: ExprKind::Call { name, args }, span })
                }
                else {
                    let span = name.span.clone();
                    Ok(Expr { kind: ExprKind::Name(name), span })
                }
            }
            T::Lpar => {
                if self.looks_like_lambda() {
                    let start = self.bump().span.start;
                    let mut params = Vec::new();
                    while !self.at(T::Rpar) {
                        params.push(self.ident("a lambda parameter name")?);
                        if !self.eat(T::Comma) {
                            break;
                        }
                    }
                    self.expect(T::Rpar, "`)`")?;
                    self.expect(T::FatArrow, "`=>`")?;
                    return self.lambda(start, params);
                }
                let start = self.bump().span.start;
                let inner = self.expr(0)?;
                self.expect(T::Rpar, "`)`")?;
                Ok(Expr { kind: ExprKind::Paren(Box::new(inner)), span: start..self.prev_end() })
            }
            T::LBracket => {
                let start = self.bump().span.start;
                let mut items = Vec::new();
                while !self.at(T::RBracket) {
                    items.push(self.expr(0)?);
                    if !self.eat(T::Comma) {
                        break;
                    }
                }
                self.expect(T::RBracket, "`,` or `]`")?;
                Ok(Expr { kind: ExprKind::List(items), span: start..self.prev_end() })
            }
            T::If => self.if_expr(),
            T::Match => self.match_expr(),
            T::LBrace => {
                let start = self.bump().span.start;
                let mut fields = Vec::new();
                while !self.at(T::RBrace) {
                    let name = self.member_name()?;
                    self.expect(T::Colon, "`:` and a value")?;
                    let value = self.expr(0)?;
                    fields.push((name, value));
                    if !self.eat(T::Comma) {
                        break;
                    }
                }
                self.expect(T::RBrace, "`,` or `}`")?;
                Ok(Expr { kind: ExprKind::Record(fields), span: start..self.prev_end() })
            }
            _ => {
                self.error_expected("an expression");
                Err(Reported)
            }
        }
    }

    /// Parses a lambda body after `=>`. A parenthesized list with several elements (or an `as`)
    /// is a tuple; a single parenthesized expression continues as a normal expression.
    fn lambda(&mut self, start: usize, params: Vec<Ident>) -> PResult<Expr> {
        self.deeper()?;
        let body = if self.at(T::Lpar) && !self.looks_like_lambda() {
            let open = self.bump().span.start;
            let mut items = Vec::new();
            while !self.at(T::Rpar) {
                let expr = self.expr(0)?;
                let alias = if self.eat(T::As) { Some(self.member_name()?) } else { None };
                items.push(Arg { expr, alias, name: None });
                if !self.eat(T::Comma) {
                    break;
                }
            }
            self.expect(T::Rpar, "`,` or `)`")?;
            let span = open..self.prev_end();
            if items.len() == 1 && items[0].alias.is_none() {
                let inner = items.pop().expect("one item").expr;
                let paren = Expr { kind: ExprKind::Paren(Box::new(inner)), span };
                self.chain(paren, 0)?
            }
            else {
                Expr { kind: ExprKind::Tuple(items), span }
            }
        }
        else {
            self.expr(0)?
        };
        let span = start..body.span.end;
        Ok(Expr { kind: ExprKind::Lambda { params, body: Box::new(body) }, span })
    }

    /// `fn name(p: T, …) [-> T] = body [!];`  or  `fn name(…) [-> T] { alias a = …; body [!] [;] }`
    fn fn_item(&mut self) -> PResult<ItemKind> {
        let fn_start = self.bump().span.start;
        let doc: Vec<&str> = self.docs.iter().filter(|d| d.span.start >= self.last_item_end && d.span.end <= fn_start).map(|d| d.text.as_str()).collect();
        let doc = if doc.is_empty() { None } else { Some(doc.join("\n")) };
        let name = self.ident("a function name")?;
        self.expect(T::Lpar, "`(`")?;
        let mut params = Vec::new();
        while !self.at(T::Rpar) {
            let pname = self.ident("a parameter name")?;
            self.expect(T::Colon, "`:` and a type")?;
            let ty = self.ty()?;
            params.push(Param { name: pname, ty });
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect(T::Rpar, "`,` or `)`")?;
        let ret = if self.eat(T::Arrow) { Some(self.ty()?) } else { None };
        let mut locals = Vec::new();
        let (body, bang);
        if self.eat_assign() {
            body = self.expr(0)?;
            bang = if self.at(T::Bang) { Some(self.bump().span.clone()) } else { None };
            self.expect_semi()?;
        }
        else if self.eat(T::LBrace) {
            loop {
                let is_let = self.at(T::Let);
                if !is_let && !self.at(T::Alias) {
                    break;
                }
                self.bump();
                let rec = is_let && self.eat(T::Rec);
                if is_let && matches!(self.peek().value.as_str(), "view" | "temp") && self.peek_at(1).token_type == T::Identifier {
                    let s = self.peek().span.clone();
                    self.err(
                        Diagnostic::error("E0349", format!("`let {}` cannot be inside a fn", self.peek().value))
                            .primary(s, "creating a view is a schema change")
                            .help("define the view at the top level of the script"),
                    );
                    // keep parsing the body as a plain `let`
                    self.bump();
                }
                let n = self.ident(if is_let { "a name for the `let`" } else { "an alias name" })?;
                self.expect(T::Assign, "`=`")?;
                let v = self.expr(0)?;
                if is_let && self.at(T::Bang) {
                    let b = self.peek().span.clone();
                    self.err(
                        Diagnostic::error("E0102", "a `let` cannot be fired")
                            .primary(b.clone(), "`let` names a query; fire the statement that uses it")
                            .suggest("remove the `!`", b, "", Applicability::MachineApplicable),
                    );
                    return Err(Reported);
                }
                self.expect_semi()?;
                locals.push(LocalDef { name: n, value: v, is_let, rec });
            }
            body = self.expr(0)?;
            bang = if self.at(T::Bang) { Some(self.bump().span.clone()) } else { None };
            self.eat(T::Semicolon);
            self.expect(T::RBrace, "`}` closing the function body")?;
        }
        else {
            self.error_expected("`=` or `{` starting the function body");
            return Err(Reported);
        }
        Ok(ItemKind::Fn(FnDef { name, params, ret, locals, body, bang, doc }))
    }

    /// `= { field: T, … };` of a `type` item.
    /// `= enum("a", "b");`
    fn enum_members(&mut self) -> PResult<Vec<(String, Span)>> {
        self.expect(T::Assign, "`=`")?;
        self.bump();
        self.expect(T::Lpar, "`(` after `enum`")?;
        let mut members = Vec::new();
        while !self.at(T::Rpar) {
            let m = self.expect(T::String, "a value of the enum, as a string literal")?;
            members.push((m.value.clone(), m.span.clone()));
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect(T::Rpar, "`,` or `)`")?;
        self.expect_semi()?;
        Ok(members)
    }

    fn record_fields(&mut self) -> PResult<Vec<(Ident, TypeExpr)>> {
        self.expect(T::Assign, "`=`")?;
        self.expect(T::LBrace, "`{` starting the record's fields")?;
        let mut fields = Vec::new();
        while !self.at(T::RBrace) {
            let f = self.ident("a field name")?;
            self.expect(T::Colon, "`:`")?;
            let ty = self.ty()?;
            fields.push((f, ty));
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect(T::RBrace, "`,` or `}`")?;
        self.expect_semi()?;
        Ok(fields)
    }

    /// `raw<T>(args)` (kept out of `primary`, whose stack frame bounds the nesting depth).
    #[inline(never)]
    fn raw(&mut self) -> PResult<Expr> {
        let start = self.bump().span.start;
        self.bump();
        let ty = self.ty()?;
        self.expect(T::Gt, "`>` closing the type")?;
        let args = self.args()?;
        Ok(Expr { kind: ExprKind::Raw { ty: Box::new(ty), args }, span: start..self.prev_end() })
    }

    /// Accepts `=`, including the `=` half of a `>=` that closed a generic type.
    fn eat_assign(&mut self) -> bool {
        if self.split_gte.is_some() && self.split_gte == Some(self.pos.wrapping_sub(1)) {
            self.split_gte = None;
            return true;
        }
        self.eat(T::Assign)
    }

    /// A type: `i64`, `String<200>`, `Track?`, `Query<Music.Track>`.
    fn ty(&mut self) -> PResult<TypeExpr> {
        let saved = self.depth;
        let r = self.deeper().and_then(|()| self.ty_inner());
        self.depth = saved;
        r
    }

    fn ty_inner(&mut self) -> PResult<TypeExpr> {
        let start = self.peek().span.start;
        let mut path = vec![self.ident("a type name")?];
        while self.at(T::Dot) {
            self.bump();
            path.push(self.member_name()?);
        }
        let mut args = Vec::new();
        if self.eat(T::Lt) {
            loop {
                if self.at(T::Number) {
                    let t = self.bump();
                    match t.value.parse::<u64>() {
                        Ok(n) => args.push(TypeArg::Num(n, t.span.clone())),
                        Err(_) => {
                            self.err(Diagnostic::error("E0101", "expected a whole number in a type").primary(t.span.clone(), "not a length"));
                            return Err(Reported);
                        }
                    }
                }
                else {
                    args.push(TypeArg::Ty(self.ty()?));
                }
                if !self.eat(T::Comma) {
                    break;
                }
            }
            if self.at(T::Gte) {
                self.split_gte = Some(self.pos);
                self.bump();
            }
            else {
                self.expect(T::Gt, "`>`")?;
            }
        }
        // after a split `>=`, the type ends at the `>`
        let end = match self.split_gte {
            Some(p) if p + 1 == self.pos => self.toks[p].span.start + 1,
            _ => self.prev_end(),
        };
        let nullable = self.split_gte.is_none() && self.eat(T::Question);
        let end = if nullable { self.prev_end() } else { end };
        Ok(TypeExpr { path, args, nullable, span: start..end })
    }

    /// `{ expr }`: the body of an `if` branch.
    fn braced(&mut self, what: &str) -> PResult<Expr> {
        self.expect(T::LBrace, what)?;
        let e = self.expr(0)?;
        self.expect(T::RBrace, "`}`")?;
        Ok(e)
    }

    /// `if c { a } else if d { b } else { e }`; the `else` is required, because an `if` is a value.
    fn if_expr(&mut self) -> PResult<Expr> {
        let start = self.peek().span.start;
        self.deeper()?;
        let mut branches = Vec::new();
        loop {
            self.expect(T::If, "`if`")?;
            let cond = self.expr(0)?;
            let value = self.braced("`{` starting the branch")?;
            branches.push((cond, value));
            if !self.at(T::Else) {
                let at = self.prev_end();
                self.err(
                    Diagnostic::error("E0101", "an `if` expression needs an `else`")
                        .primary(at..at, "every branch must produce a value")
                        .suggest("add an `else` branch", at..at, " else { <value> }", Applicability::HasPlaceholders),
                );
                return Err(Reported);
            }
            self.bump();
            if !self.at(T::If) {
                break;
            }
        }
        let otherwise = self.braced("`{` or `if` after `else`")?;
        Ok(Expr { kind: ExprKind::If { branches, otherwise: Box::new(otherwise) }, span: start..self.prev_end() })
    }

    /// `match x { pattern => value, … }` with literal patterns and `_`.
    fn match_expr(&mut self) -> PResult<Expr> {
        let start = self.bump().span.start;
        self.deeper()?;
        let scrutinee = self.expr(0)?;
        self.expect(T::LBrace, "`{` starting the match arms")?;
        let mut arms = Vec::new();
        while !self.at(T::RBrace) {
            let pat = if self.at(T::Identifier) && self.peek().value == "_" {
                Pattern::Wildcard(self.bump().span.clone())
            }
            else {
                Pattern::Lit(self.expr(0)?)
            };
            self.expect(T::FatArrow, "`=>`")?;
            let value = self.expr(0)?;
            arms.push((pat, value));
            if !self.eat(T::Comma) {
                break;
            }
        }
        self.expect(T::RBrace, "`,` or `}`")?;
        Ok(Expr { kind: ExprKind::Match { scrutinee: Box::new(scrutinee), arms }, span: start..self.prev_end() })
    }

    /// `x =>` or `(a, b) =>` / `() =>`
    fn looks_like_lambda(&self) -> bool {
        let mut k = 1;
        loop {
            let t = self.peek_at(k);
            match t.token_type {
                T::Identifier | T::Comma => k += 1,
                T::Rpar => return self.peek_at(k + 1).token_type == T::FatArrow,
                _ => return false,
            }
        }
    }
}

/// `lex_errors`: byte offsets of lexer errors, used to suppress follow-on parse errors.
pub fn parse(toks: &[Token], lex_errors: Vec<usize>, docs: Vec<DocComment>) -> (Program, Vec<Diagnostic>) {
    let mut p = Parser::new(toks, lex_errors);
    p.docs = docs;
    let prog = p.parse_program();
    (prog, p.diags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize_str;

    fn parse_ok(src: &str) -> Program {
        let lx = tokenize_str(src);
        assert!(lx.diags.is_empty());
        let (p, d) = parse(&lx.tokens, Vec::new(), lx.docs.clone());
        assert!(d.is_empty(), "unexpected: {d:?}");
        p
    }

    fn parse_codes(src: &str) -> Vec<String> {
        let lx = tokenize_str(src);
        let (_, d) = parse(&lx.tokens, Vec::new(), lx.docs.clone());
        d.iter().map(|d| d.code_str()).collect()
    }

    /// Renders an expression fully parenthesized to check precedence.
    fn show(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Number(n) => n.clone(),
            ExprKind::Name(i) => i.name.clone(),
            ExprKind::Column(i) => format!(".{}", i.name),
            ExprKind::Binary { op, lhs, rhs } => format!("({} {} {})", show(lhs), op.symbol(), show(rhs)),
            ExprKind::Unary { op, expr } => format!("({}{})", if *op == UnOp::Neg { "-" } else { "!" }, show(expr)),
            ExprKind::Method { recv, name, args, .. } => {
                format!("{}.{}({})", show(recv), name.name, args.iter().map(|a| show(&a.expr)).collect::<Vec<_>>().join(", "))
            }
            ExprKind::Member { recv, name } => format!("{}.{}", show(recv), name.name),
            ExprKind::Paren(x) => show(x),
            other => format!("{other:?}"),
        }
    }

    fn expr_of(src: &str) -> String {
        let p = parse_ok(&format!("{src};"));
        match &p.items[0].kind {
            ItemKind::Bare { expr } => show(expr),
            k => panic!("{k:?}"),
        }
    }

    #[test]
    fn precedence() {
        assert_eq!(expr_of("a + b * c"), "(a + (b * c))");
        assert_eq!(expr_of("a - b - c"), "((a - b) - c)");
        assert_eq!(expr_of("a || b && c"), "(a || (b && c))");
        assert_eq!(expr_of("a or b and not c"), "(a || (b && (!c)))");
        assert_eq!(expr_of("a ?? b ?? c"), "(a ?? (b ?? c))");
        assert_eq!(expr_of("a ?? b || c"), "(a ?? (b || c))");
        assert_eq!(expr_of("-a.abs()"), "(-a.abs())");
        assert_eq!(expr_of("a ++ b == c"), "((a ++ b) == c)");
        assert_eq!(expr_of(".x // 2 % 3"), "((.x // 2) % 3)");
        assert_eq!(expr_of("!a == b"), "((!a) == b)");
    }

    #[test]
    fn chained_comparison_is_error() {
        assert_eq!(parse_codes("a < b < c;"), vec!["E0104"]);
        // parenthesized is a type error later, not a syntax error
        assert!(parse_codes("(a < b) == c;").is_empty());
    }

    #[test]
    fn statements() {
        let p = parse_ok("#Music = sqlite(\"x.db\");\nalias big = .Milliseconds > 300000;\nMusic.Track.where(big).all_cols()!;");
        assert_eq!(p.items.len(), 3);
        assert!(matches!(p.items[0].kind, ItemKind::Db { .. }));
        assert!(matches!(p.items[1].kind, ItemKind::Alias { .. }));
        assert!(matches!(p.items[2].kind, ItemKind::Fire { .. }));
    }

    #[test]
    fn select_args_with_as_and_keyword_columns() {
        let p = parse_ok("DB.T.all_rows().select(.Name, .type as kind, .x // 2 as half,)!;");
        let ItemKind::Fire { expr, .. } = &p.items[0].kind else { panic!() };
        let ExprKind::Method { name, args, .. } = &expr.kind else { panic!() };
        assert_eq!(name.name, "select");
        assert_eq!(args.len(), 3);
        assert_eq!(args[1].alias.as_ref().unwrap().name, "kind");
    }

    #[test]
    fn lint_attributes() {
        let p = parse_ok("#deny(float_equality);\n#allow(unused_alias, \"kept for docs\")\nalias a = 1;");
        assert!(matches!(p.items[0].kind, ItemKind::FileLint(_)));
        assert_eq!(p.items[1].attrs.len(), 1);
        assert_eq!(p.items[1].attrs[0].reason.as_deref(), Some("kept for docs"));
        assert_eq!(parse_codes("#allow(x)"), vec!["E0703"]);
    }

    #[test]
    fn recovery_reports_multiple_errors() {
        let codes = parse_codes("a +;\nb.where(;\nc!;\nd! e!;");
        assert_eq!(codes, vec!["E0101", "E0101", "E0101"]);
    }

    #[test]
    fn missing_semicolon_gets_fix() {
        let lx = tokenize_str("a!\nb!;");
        let (_, d) = parse(&lx.tokens, Vec::new(), lx.docs.clone());
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].helps[0].suggestion.as_ref().unwrap().replacement, ";");
    }

    #[test]
    fn bang_rules() {
        assert_eq!(parse_codes("alias a = q!;"), vec!["E0102"]);
        assert_eq!(parse_codes("q!!;"), vec!["E0102"]);
        assert_eq!(parse_codes("f(q!);"), vec!["E0102"]);
    }

    #[test]
    fn unsupported_features() {
        assert!(parse_codes("use \"x.yql\";").is_empty());
        assert_eq!(parse_codes("tx;"), vec!["E0101"]);
        assert!(parse_codes("#impact on;").is_empty());
        assert!(parse_codes("#warn rows > 1000;").is_empty());
    }

    #[test]
    fn fn_items() {
        let p = parse_ok("--- Finds a track.\nfn track_by_id(id: i64) -> Track? = M.Track.where(.TrackId == id).all_cols().first()!;");
        let ItemKind::Fn(f) = &p.items[0].kind else { panic!() };
        assert_eq!(f.name.name, "track_by_id");
        assert_eq!(f.doc.as_deref(), Some("Finds a track."));
        assert!(f.bang.is_some());
        assert!(f.ret.as_ref().unwrap().nullable);
        let p = parse_ok("fn f(q: Query<M.Customer>, n: String<50>?) -> String<5> = q;");
        let ItemKind::Fn(f) = &p.items[0].kind else { panic!() };
        assert!(matches!(&f.params[0].ty.args[0], TypeArg::Ty(t) if t.path.len() == 2));
        assert!(f.params[1].ty.nullable);
        assert!(matches!(f.params[1].ty.args[0], TypeArg::Num(50, _)));
        // `> =` closing a generic before the body
        assert!(f.bang.is_none() && f.ret.is_some());
        let p = parse_ok("fn g(x: i64) {\n  alias big = .A > x;\n  M.T.where(big).select(.A)!\n}");
        let ItemKind::Fn(f) = &p.items[0].kind else { panic!() };
        assert_eq!(f.locals.len(), 1);
        assert!(f.bang.is_some());
    }

    #[test]
    fn lambdas_and_tuples() {
        let p = parse_ok("q.select((t, a) => (t.Name, a.Title as album)).where(x => x.A > 1).order_by((t) => (t.A).desc())!;");
        let ItemKind::Fire { expr, .. } = &p.items[0].kind else { panic!() };
        let s = format!("{expr:?}");
        assert!(s.contains("Tuple"), "{s}");
        assert!(s.contains("Lambda"));
    }

    #[test]
    fn deep_nesting_does_not_overflow() {
        let src = format!("{}1{};", "(".repeat(5000), ")".repeat(5000));
        assert!(parse_codes(&src).contains(&"E0101".to_string()));
        let src = format!("{}1;", "-".repeat(5000));
        // `--` starts a comment, so use `- ` pairs
        let _ = src;
        let src = format!("{}1;", "- ".repeat(5000));
        assert!(parse_codes(&src).contains(&"E0101".to_string()));
    }
}
