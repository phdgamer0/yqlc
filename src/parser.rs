use crate::ast::*;
use crate::diag::{Applicability, Diagnostic, Span};
use crate::tokenizer::{Token, TokenType as T};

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

impl<'a> Parser<'a> {
    pub fn new(toks: &'a [Token], lex_errors: Vec<usize>) -> Self {
        Self { toks, pos: 0, depth: 0, lex_errors, stmt_start: 0, diags: Vec::new() }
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
        let t = self.peek();
        if t.is_name() {
            self.bump();
            Ok(Ident { name: t.value.clone(), span: t.span.clone() })
        }
        else {
            self.error_expected("a name after `.`");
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

    fn unsupported(&mut self, span: Span, what: &str) {
        self.err(
            Diagnostic::error("E0110", format!("{what} is not supported yet"))
                .primary(span, "not implemented in this version of yqlc")
                .note("this feature is part of the language spec (docs/SPEC.md) and is planned for a later milestone"),
        );
    }

    pub fn parse_program(&mut self) -> Program {
        let mut items = Vec::new();
        let mut pending: Vec<LintAttr> = Vec::new();
        while !self.at(T::Eof) {
            let start = self.peek().span.start;
            self.stmt_start = start;
            match self.item(&mut pending) {
                Ok(Some(kind)) => {
                    let span = start..self.prev_end();
                    let attrs = std::mem::take(&mut pending);
                    items.push(Item { attrs, kind, span });
                }
                Ok(None) => {}
                Err(Reported) => {
                    pending.clear();
                    self.recover();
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
            T::Fn | T::Let | T::Use | T::Type | T::Tx | T::Create | T::Rec => {
                let span = t.span.clone();
                self.unsupported(span, &format!("`{}`", t.value));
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
                    let s = self.peek().span.clone();
                    self.unsupported(s, "blocks (`{ … }`, e.g. `tx { … }`)");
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

    fn directive(&mut self, pending: &mut Vec<LintAttr>) -> PResult<Option<ItemKind>> {
        let hash = self.bump().span.clone();
        let name = self.ident("a directive name after `#`")?;
        match name.name.as_str() {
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
                self.unsupported(span, &format!("the `#{}` directive", name.name));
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
            self.unsupported(dot.start..self.peek().span.end, "`create table`");
            return Err(Reported);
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

    fn args(&mut self) -> PResult<Vec<Arg>> {
        self.expect(T::Lpar, "`(`")?;
        let mut args = Vec::new();
        while !self.at(T::Rpar) {
            if self.at(T::Identifier) && self.peek_at(1).token_type == T::Colon {
                let s = self.peek().span.start..self.peek_at(1).span.end;
                self.unsupported(s, "named arguments (`name: value`)");
                return Err(Reported);
            }
            let expr = self.expr(0)?;
            let alias = if self.eat(T::As) { Some(self.member_name()?) } else { None };
            args.push(Arg { expr, alias });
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
                let s = t.span.start..self.peek_at(1).span.end;
                self.unsupported(s, "lambda syntax (`x => …`)");
                Err(Reported)
            }
            T::Identifier if v == "raw" && self.peek_at(1).token_type == T::Lt => {
                let s = t.span.clone();
                self.unsupported(s, "`raw<T>(...)`");
                Err(Reported)
            }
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
                    let s = t.span.clone();
                    self.unsupported(s, "lambda syntax (`(a, b) => …`)");
                    return Err(Reported);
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
            T::If | T::Match => {
                let s = t.span.clone();
                self.unsupported(s, &format!("`{v}` expressions"));
                Err(Reported)
            }
            T::LBrace => {
                let s = t.span.clone();
                self.unsupported(s, "record literals (`{ … }`)");
                Err(Reported)
            }
            _ => {
                self.error_expected("an expression");
                Err(Reported)
            }
        }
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
pub fn parse(toks: &[Token], lex_errors: Vec<usize>) -> (Program, Vec<Diagnostic>) {
    let mut p = Parser::new(toks, lex_errors);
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
        let (p, d) = parse(&lx.tokens, Vec::new());
        assert!(d.is_empty(), "unexpected: {d:?}");
        p
    }

    fn parse_codes(src: &str) -> Vec<String> {
        let lx = tokenize_str(src);
        let (_, d) = parse(&lx.tokens, Vec::new());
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
        let (_, d) = parse(&lx.tokens, Vec::new());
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
        assert_eq!(parse_codes("fn f() = 1;"), vec!["E0110"]);
        assert_eq!(parse_codes("q.where((t) => t.x)!;"), vec!["E0110"]);
        assert_eq!(parse_codes("#impact on;"), vec!["E0110"]);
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
