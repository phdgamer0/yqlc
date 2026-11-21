use crate::diag::{Diagnostic, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenType {
    // literals
    Identifier,
    Number,
    String,
    DateLit,
    TimeLit,
    DateTimeLit,
    UuidLit,
    BytesLit,
    /// A malformed literal that was already reported; lets the parser continue quietly.
    Invalid,
    // keywords
    Alias,
    And,
    As,
    Create,
    Else,
    False,
    Fn,
    If,
    Let,
    Match,
    Not,
    Null,
    Or,
    Rec,
    Table,
    True,
    Tx,
    Type,
    Use,
    // punctuation and operators
    Add,
    Arrow,
    Assign,
    At,
    Bang,
    Coalesce,
    Colon,
    Comma,
    Concat,
    Div,
    Dot,
    Eq,
    FatArrow,
    Fdiv,
    Gt,
    Gte,
    Hashtag,
    LBrace,
    LBracket,
    Lpar,
    Lt,
    Lte,
    Mod,
    Mul,
    Neq,
    Question,
    RBrace,
    RBracket,
    Rpar,
    Semicolon,
    Sub,
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub value: String,
    pub line: usize,
    pub char: usize,
    pub span: Span,
    pub token_type: TokenType,
}

impl Token {
    pub fn new(value: String, line: usize, char: usize, span: Span, token_type: TokenType) -> Self {
        Self { value, line, char, span, token_type }
    }

    /// Keywords can be used as names after `.` (e.g. a column called `type`).
    pub fn is_name(&self) -> bool {
        self.token_type == TokenType::Identifier || is_kw(&self.value) != TokenType::Identifier
    }
}

/// A `---` doc comment: its span and text (one leading space stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocComment {
    pub span: Span,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Lexed {
    pub tokens: Vec<Token>,
    pub docs: Vec<DocComment>,
    pub diags: Vec<Diagnostic>,
}

#[inline(always)]
pub fn is_kw(s: &str) -> TokenType {
    match s {
        "alias" => TokenType::Alias,
        "and" => TokenType::And,
        "as" => TokenType::As,
        "create" => TokenType::Create,
        "else" => TokenType::Else,
        "false" => TokenType::False,
        "fn" => TokenType::Fn,
        "if" => TokenType::If,
        "let" => TokenType::Let,
        "match" => TokenType::Match,
        "not" => TokenType::Not,
        "null" => TokenType::Null,
        "or" => TokenType::Or,
        "rec" => TokenType::Rec,
        "table" => TokenType::Table,
        "true" => TokenType::True,
        "tx" => TokenType::Tx,
        "type" => TokenType::Type,
        "use" => TokenType::Use,
        _ => TokenType::Identifier,
    }
}

#[inline(always)]
fn string_prefix(s: &str) -> Option<TokenType> {
    match s {
        "date" => Some(TokenType::DateLit),
        "time" => Some(TokenType::TimeLit),
        "datetime" => Some(TokenType::DateTimeLit),
        "uuid" => Some(TokenType::UuidLit),
        "b" => Some(TokenType::BytesLit),
        _ => None,
    }
}

pub const NUMBER_SUFFIXES: &[&str] = &["i32", "i64", "f64", "d"];

/// Two-character operators. Like the original sketch, the two characters may be separated by
/// spaces on the same line (`a = = b` is `a == b`), but never by a newline.
#[inline(always)]
fn pair_token(s: &[char], i: usize, first: char) -> Option<(usize, &'static str, TokenType)> {
    let mut j = i + 1;
    while j < s.len() && s[j].is_whitespace() && s[j] != '\n' {
        j += 1;
    }
    let second = *s.get(j)?;
    // `/ /* comment */` is a division followed by a comment, not `//`
    if second == '/' && s.get(j + 1) == Some(&'*') {
        return None;
    }
    let (value, tt): (&'static str, TokenType) = match (first, second) {
        ('/', '/') => ("//", TokenType::Div),
        ('&', '&') => ("&&", TokenType::And),
        ('|', '|') => ("||", TokenType::Or),
        ('=', '=') => ("==", TokenType::Eq),
        ('=', '>') => ("=>", TokenType::FatArrow),
        ('!', '=') => ("!=", TokenType::Neq),
        ('>', '=') => (">=", TokenType::Gte),
        ('<', '=') => ("<=", TokenType::Lte),
        ('+', '+') => ("++", TokenType::Concat),
        ('?', '?') => ("??", TokenType::Coalesce),
        ('-', '>') => ("->", TokenType::Arrow),
        _ => return None,
    };
    Some((j, value, tt))
}

struct Lexer<'a> {
    src: &'a str,
    s: Vec<char>,
    offs: Vec<usize>,
    i: usize,
    l: usize,
    c: usize,
    out: &'a mut Lexed,
}

impl Lexer<'_> {
    /// The source text from char index `from` to the current position.
    fn text(&self, from: usize) -> &str {
        &self.src[self.offs[from]..self.offs[self.i]]
    }

    fn peek(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }

    /// Advances one char, keeping line/column up to date.
    fn bump(&mut self) {
        if self.s[self.i] == '\n' {
            self.l += 1;
            self.c = 1;
        }
        else {
            self.c += 1;
        }
        self.i += 1;
    }

    fn span_from(&self, start_i: usize) -> Span {
        self.offs[start_i]..self.offs[self.i]
    }

    fn push(&mut self, value: String, start: (usize, usize, usize), tt: TokenType) {
        let (start_i, line, col) = start;
        let span = self.span_from(start_i);
        self.out.tokens.push(Token::new(value, line, col, span, tt));
    }

    fn line_comment(&mut self) {
        let start_i = self.i;
        let doc = self.peek(2) == Some('-') && self.peek(3) != Some('-');
        while self.i < self.s.len() && self.s[self.i] != '\n' {
            self.bump();
        }
        if doc {
            let text: String = self.s[start_i + 3..self.i].iter().collect();
            let text = text.strip_prefix(' ').unwrap_or(&text).trim_end().to_string();
            let span = self.span_from(start_i);
            self.out.docs.push(DocComment { span, text });
        }
    }

    fn block_comment(&mut self) {
        let start_i = self.i;
        let mut depth = 0usize;
        while self.i < self.s.len() {
            if self.peek(0) == Some('/') && self.peek(1) == Some('*') {
                depth += 1;
                self.bump();
                self.bump();
            }
            else if self.peek(0) == Some('*') && self.peek(1) == Some('/') {
                depth -= 1;
                self.bump();
                self.bump();
                if depth == 0 {
                    return;
                }
            }
            else {
                self.bump();
            }
        }
        let span = self.offs[start_i]..self.offs[start_i + 2];
        self.out.diags.push(
            Diagnostic::error("E0005", "unterminated block comment")
                .primary(span, "comment starts here")
                .help("close it with `*/` (block comments nest, so every `/*` needs its own `*/`)"),
        );
    }

    /// Lexes a quoted string starting at the opening quote. Returns None if unterminated.
    fn string_body(&mut self) -> Option<String> {
        let quote = self.s[self.i];
        let open_i = self.i;
        self.bump();
        let mut word = String::new();
        while self.i < self.s.len() {
            let cur = self.s[self.i];
            if cur == '\\' {
                let esc_i = self.i;
                self.bump();
                let Some(next) = self.peek(0) else { break };
                let decoded = match next {
                    'n' => Some('\n'),
                    'r' => Some('\r'),
                    't' => Some('\t'),
                    '0' => Some('\0'),
                    '\\' => Some('\\'),
                    '"' => Some('"'),
                    '\'' => Some('\''),
                    _ => None,
                };
                self.bump();
                match decoded {
                    Some(d) => word.push(d),
                    None => {
                        let span = self.offs[esc_i]..self.offs[self.i];
                        self.out.diags.push(
                            Diagnostic::error("E0004", format!("unknown escape sequence `\\{next}`"))
                                .primary(span, "unknown escape")
                                .help("supported escapes are \\n \\r \\t \\0 \\\\ \\\" \\'")
                                .suggest("to write a literal backslash, escape it", esc_i_span(&self.offs, esc_i), "\\\\", crate::diag::Applicability::MaybeIncorrect),
                        );
                        word.push(next);
                    }
                }
                continue;
            }
            if cur == quote {
                self.bump();
                return Some(word);
            }
            word.push(cur);
            self.bump();
        }
        let span = self.offs[open_i]..self.offs[open_i + 1];
        self.out.diags.push(
            Diagnostic::error("E0002", "unterminated string literal")
                .primary(span, "string starts here")
                .help(format!("add a closing `{quote}`")),
        );
        None
    }
}

fn esc_i_span(offs: &[usize], esc_i: usize) -> Span {
    offs[esc_i]..offs[esc_i + 1]
}

pub fn tokenize_str(src: &str) -> Lexed {
    let mut out = Lexed::default();
    let mut s: Vec<char> = src.chars().collect();
    let mut base: usize = 0;
    if s.first() == Some(&'\u{feff}') {
        s.remove(0);
        base = '\u{feff}'.len_utf8();
    }
    // byte offset of every char index (plus one past the end) for token spans
    let mut offs: Vec<usize> = Vec::with_capacity(s.len() + 1);
    offs.push(base);
    for ch in &s {
        offs.push(offs[offs.len() - 1] + ch.len_utf8());
    }
    let mut lx = Lexer { src, s, offs, i: 0, l: 1, c: 1, out: &mut out };
    while lx.i < lx.s.len() {
        let ch = lx.s[lx.i];
        let start = (lx.i, lx.l, lx.c);
        if ch.is_whitespace() {
            lx.bump();
        }
        else if ch == '-' && lx.peek(1) == Some('-') {
            lx.line_comment();
        }
        else if ch == '/' && lx.peek(1) == Some('*') {
            lx.block_comment();
        }
        else if ch == '"' || ch == '\'' {
            if let Some(word) = lx.string_body() {
                lx.push(word, start, TokenType::String);
            }
        }
        else if ch.is_alphabetic() || ch == '_' {
            let from = lx.i;
            while lx.i < lx.s.len() && (lx.s[lx.i].is_alphanumeric() || lx.s[lx.i] == '_') {
                lx.bump();
            }
            let word = lx.text(from).to_string();
            let prefixed = string_prefix(&word).filter(|_| matches!(lx.peek(0), Some('"') | Some('\'')));
            if let Some(tt) = prefixed {
                if let Some(body) = lx.string_body() {
                    lx.push(body, start, tt);
                }
            }
            else {
                let tt = is_kw(&word);
                lx.push(word, start, tt);
            }
        }
        else if ch.is_ascii_digit() {
            let from = lx.i;
            while lx.i < lx.s.len() && lx.s[lx.i].is_ascii_digit() {
                lx.bump();
            }
            if lx.peek(0) == Some('.') && lx.peek(1).is_some_and(|c| c.is_ascii_digit()) {
                lx.bump();
                while lx.i < lx.s.len() && lx.s[lx.i].is_ascii_digit() {
                    lx.bump();
                }
            }
            let mut word = lx.text(from).to_string();
            if lx.peek(0).is_some_and(|c| c.is_alphanumeric() || c == '_') {
                let suf_i = lx.i;
                let mut suffix = String::new();
                while lx.i < lx.s.len() && (lx.s[lx.i].is_alphanumeric() || lx.s[lx.i] == '_') {
                    suffix.push(lx.s[lx.i]);
                    lx.bump();
                }
                if NUMBER_SUFFIXES.contains(&suffix.as_str()) {
                    word.push_str(&suffix);
                }
                else {
                    let span = lx.offs[suf_i]..lx.offs[lx.i];
                    lx.out.diags.push(
                        Diagnostic::error("E0003", format!("invalid suffix `{suffix}` on number literal `{word}`"))
                            .primary(span, "unknown suffix")
                            .note("valid suffixes are `i32`, `i64`, `f64` and `d` (Decimal); exponents and `_` separators are not supported"),
                    );
                    lx.push(word, start, TokenType::Invalid);
                    continue;
                }
            }
            lx.push(word, start, TokenType::Number);
        }
        else if let Some((j, value, tt)) = pair_token(&lx.s, lx.i, ch) {
            while lx.i <= j {
                lx.bump();
            }
            lx.push(String::from(value), start, tt);
        }
        else {
            let tt = match ch {
                '!' => Some(TokenType::Bang),
                '#' => Some(TokenType::Hashtag),
                '%' => Some(TokenType::Mod),
                '(' => Some(TokenType::Lpar),
                ')' => Some(TokenType::Rpar),
                '{' => Some(TokenType::LBrace),
                '}' => Some(TokenType::RBrace),
                '[' => Some(TokenType::LBracket),
                ']' => Some(TokenType::RBracket),
                '*' => Some(TokenType::Mul),
                '+' => Some(TokenType::Add),
                '-' => Some(TokenType::Sub),
                '.' => Some(TokenType::Dot),
                '/' => Some(TokenType::Fdiv),
                ';' => Some(TokenType::Semicolon),
                ':' => Some(TokenType::Colon),
                '@' => Some(TokenType::At),
                '?' => Some(TokenType::Question),
                '=' => Some(TokenType::Assign),
                ',' => Some(TokenType::Comma),
                '>' => Some(TokenType::Gt),
                '<' => Some(TokenType::Lt),
                _ => None,
            };
            lx.bump();
            match tt {
                Some(tt) => lx.push(ch.to_string(), start, tt),
                None => {
                    let span = lx.span_from(start.0);
                    let mut d = Diagnostic::error("E0001", format!("invalid character `{}`", ch.escape_default())).primary(span, "not valid here");
                    d = match ch {
                        '&' => d.help("logical AND is `&&` or `and`"),
                        '|' => d.help("logical OR is `||` or `or`"),
                        '$' => d.help("parameters are written as fn params, e.g. `fn f(id: i64)`; placeholders are generated for you"),
                        '`' => d.help("strings use \"double\" or 'single' quotes"),
                        _ => d,
                    };
                    lx.out.diags.push(d);
                }
            }
        }
    }
    let end = *lx.offs.last().unwrap_or(&0);
    let (l, c) = (lx.l, lx.c);
    out.tokens.push(Token::new(String::new(), l, c, end..end, TokenType::Eof));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn toks(src: &str) -> Vec<Token> {
        let lx = tokenize_str(src);
        assert!(lx.diags.is_empty(), "unexpected diagnostics: {:?}", lx.diags);
        let mut t = lx.tokens;
        assert_eq!(t.pop().map(|t| t.token_type), Some(TokenType::Eof));
        t
    }
    fn kinds(src: &str) -> Vec<TokenType> {
        toks(src).iter().map(|t| t.token_type).collect()
    }
    fn errs(src: &str) -> Vec<&'static str> {
        tokenize_str(src)
            .diags
            .iter()
            .map(|d| match d.code {
                crate::diag::Code::Error(c) => c,
                _ => "lint",
            })
            .collect()
    }
    #[test]
    fn comment_at_eof_fully_consumed() {
        assert!(toks("--abc").is_empty());
        assert!(toks("--").is_empty());
    }
    #[test]
    fn comment_with_newline() {
        let t = toks("--abc\nx");
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].value, "x");
        assert_eq!(t[0].line, 2);
    }
    #[test]
    fn unterminated_string_errors() {
        assert_eq!(errs("\"abc"), vec!["E0002"]);
        assert_eq!(errs("'abc"), vec!["E0002"]);
    }
    #[test]
    fn multiline_string_tracks_lines() {
        let t = toks("\"a\nb\"\nx");
        assert_eq!(t[0].token_type, TokenType::String);
        assert_eq!(t[0].value, "a\nb");
        assert_eq!(t[0].line, 1);
        assert_eq!(t[1].value, "x");
        assert_eq!(t[1].line, 3);
    }
    #[test]
    fn escapes_are_decoded() {
        let t = toks(r#""a\tb\"c""#);
        assert_eq!(t[0].value, "a\tb\"c");
        assert_eq!(errs(r#""a\qb""#), vec!["E0004"]);
        assert_eq!(errs("\"a\\"), vec!["E0002"]);
    }
    #[test]
    fn single_quoted_strings() {
        let t = toks("'hi'");
        assert_eq!(t[0].token_type, TokenType::String);
        assert_eq!(t[0].value, "hi");
    }
    #[test]
    fn columns_are_one_based_on_every_line() {
        let t = toks("a\n b");
        assert_eq!(t[0].char, 1);
        assert_eq!(t[1].char, 2);
    }
    #[test]
    fn numbers() {
        assert_eq!(kinds("1.5"), vec![TokenType::Number]);
        assert_eq!(kinds("1."), vec![TokenType::Number, TokenType::Dot]);
        assert_eq!(toks("42")[0].value, "42");
        assert_eq!(errs("12abc"), vec!["E0003"]);
        assert_eq!(errs("1e10"), vec!["E0003"]);
        assert_eq!(errs("1_000"), vec!["E0003"]);
    }
    #[test]
    fn number_suffixes() {
        assert_eq!(toks("18i32")[0].value, "18i32");
        assert_eq!(toks("0.99d")[0].value, "0.99d");
        assert_eq!(toks("2f64")[0].value, "2f64");
        assert_eq!(kinds("1.abs"), vec![TokenType::Number, TokenType::Dot, TokenType::Identifier]);
    }
    #[test]
    fn spaced_two_char_operators() {
        assert_eq!(kinds("a = = b"), vec![TokenType::Identifier, TokenType::Eq, TokenType::Identifier]);
        assert_eq!(kinds("a ! = b"), vec![TokenType::Identifier, TokenType::Neq, TokenType::Identifier]);
        assert_eq!(kinds("a > = b"), vec![TokenType::Identifier, TokenType::Gte, TokenType::Identifier]);
        assert_eq!(kinds("a < = b"), vec![TokenType::Identifier, TokenType::Lte, TokenType::Identifier]);
        assert_eq!(kinds("a & & b"), vec![TokenType::Identifier, TokenType::And, TokenType::Identifier]);
        assert_eq!(kinds("a | | b"), vec![TokenType::Identifier, TokenType::Or, TokenType::Identifier]);
        assert_eq!(kinds("a / / b"), vec![TokenType::Identifier, TokenType::Div, TokenType::Identifier]);
    }
    #[test]
    fn new_operators() {
        use TokenType::*;
        assert_eq!(kinds("a ?? b ++ c"), vec![Identifier, Coalesce, Identifier, Concat, Identifier]);
        assert_eq!(kinds("(t) => x -> y"), vec![Lpar, Identifier, Rpar, FatArrow, Identifier, Arrow, Identifier]);
        assert_eq!(kinds("q!;"), vec![Identifier, Bang, Semicolon]);
        assert_eq!(kinds("{ } [ ] : @ ?"), vec![LBrace, RBrace, LBracket, RBracket, Colon, At, Question]);
    }
    #[test]
    fn operators_do_not_merge_across_newlines() {
        assert_eq!(kinds("a =\n= b"), vec![TokenType::Identifier, TokenType::Assign, TokenType::Assign, TokenType::Identifier]);
    }
    #[test]
    fn bom_is_skipped() {
        let t = toks("\u{feff}x");
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].value, "x");
    }
    #[test]
    fn invalid_char_errors_and_recovers() {
        assert_eq!(errs("@"), Vec::<&str>::new());
        let lx = tokenize_str("a & b $ c");
        assert_eq!(lx.diags.len(), 2);
        // lexing continues after the errors
        assert_eq!(lx.tokens.iter().filter(|t| t.token_type == TokenType::Identifier).count(), 3);
    }
    #[test]
    fn spans_are_byte_offsets() {
        let src = "café = \"ü\"\n> =";
        let t = toks(src);
        assert_eq!(&src[t[0].span.clone()], "café");
        assert_eq!(&src[t[1].span.clone()], "=");
        assert_eq!(&src[t[2].span.clone()], "\"ü\"");
        assert_eq!(&src[t[3].span.clone()], "> =");
    }
    #[test]
    fn spans_account_for_bom() {
        let src = "\u{feff}x";
        assert_eq!(&src[toks(src)[0].span.clone()], "x");
    }
    #[test]
    fn keywords_and_identifiers() {
        assert_eq!(kinds("alias fn let and"), vec![TokenType::Alias, TokenType::Fn, TokenType::Let, TokenType::And]);
        // select/where/all are plain method names now
        assert_eq!(kinds("select where all"), vec![TokenType::Identifier; 3]);
        assert_eq!(kinds("_x1"), vec![TokenType::Identifier]);
        assert_eq!(toks("café")[0].token_type, TokenType::Identifier);
    }
    #[test]
    fn prefixed_strings() {
        let t = toks(r#"date"2009-01-01" b'ab' uuid"x" datetime"y" time"z""#);
        let k: Vec<_> = t.iter().map(|t| t.token_type).collect();
        assert_eq!(k, vec![TokenType::DateLit, TokenType::BytesLit, TokenType::UuidLit, TokenType::DateTimeLit, TokenType::TimeLit]);
        assert_eq!(t[0].value, "2009-01-01");
        // a space breaks the prefix
        assert_eq!(kinds(r#"date "x""#), vec![TokenType::Identifier, TokenType::String]);
        // unknown prefixes stay identifiers
        assert_eq!(kinds(r#"foo"x""#), vec![TokenType::Identifier, TokenType::String]);
    }
    #[test]
    fn comments() {
        let lx = tokenize_str("--- Doc here\n---- not doc\n/* a /* nested */ b */ x");
        assert!(lx.diags.is_empty());
        assert_eq!(lx.docs.len(), 1);
        assert_eq!(lx.docs[0].text, "Doc here");
        assert_eq!(lx.tokens.len(), 2);
        assert_eq!(errs("/* open"), vec!["E0005"]);
    }
}
