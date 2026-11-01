use crate::error::Err;
use std::{error, fs, ops::Range, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenType {
    Add,
    Alias,
    All,
    And,
    Assign,
    Comma,
    Div,
    Dot,
    Eq,
    Fdiv,
    Gt,
    Gte,
    Hashtag,
    Identifier,
    Let,
    Lpar,
    Lt,
    Lte,
    Mod,
    Mul,
    Neq,
    Not,
    Number,
    Or,
    Query,
    Rpar,
    Select,
    Semicolon,
    String,
    Sub,
    Where,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub value: String,
    pub line: usize,
    pub char: usize,
    pub span: Range<usize>,
    pub token_type: TokenType,
}

#[allow(dead_code)]
impl Token {
    pub fn new(value: String, line: usize, char: usize, span: Range<usize>, token_type: TokenType) -> Self {
        Self { value, line, char, span, token_type }
    }
}

#[inline(always)]
pub fn is_kw(s: &str) -> TokenType {
    match s {
        "alias" => TokenType::Alias,
        "all" => TokenType::All,
        "and" => TokenType::And,
        "let" => TokenType::Let,
        "not" => TokenType::Not,
        "or" => TokenType::Or,
        "query" => TokenType::Query,
        "select" => TokenType::Select,
        "where" => TokenType::Where,
        _ => TokenType::Identifier,
    }
}

#[inline(always)]
fn pair_token(s: &[char], i: usize, first: char) -> Option<(usize, &'static str, TokenType)> {
    let (second, value, tt): (char, &'static str, TokenType) = match first {
        '/' => ('/', "//", TokenType::Div),
        '&' => ('&', "&&", TokenType::And),
        '|' => ('|', "||", TokenType::Or),
        '=' => ('=', "==", TokenType::Eq),
        '!' => ('=', "!=", TokenType::Neq),
        '>' => ('=', ">=", TokenType::Gte),
        '<' => ('=', "<=", TokenType::Lte),
        _ => return None,
    };
    let mut j = i + 1;
    while j < s.len() && s[j].is_whitespace() && s[j] != '\n' {
        j += 1;
    }
    if j < s.len() && s[j] == second { Some((j, value, tt)) } else { None }
}

#[inline(always)]
fn consume_through(s: &[char], i: &mut usize, l: &mut usize, c: &mut usize, end: usize) {
    while *i <= end {
        if s[*i] == '\n' {
            *c = 1;
            *l += 1;
        }
        else {
            *c += 1;
        }
        *i += 1;
    }
}

#[inline(always)]
pub fn tokenize(file_path: &Path) -> Result<Vec<Token>, Box<dyn error::Error>> {
    let src = fs::read_to_string(file_path)?;
    tokenize_str(&src)
}

#[inline(always)]
fn tokenize_str(src: &str) -> Result<Vec<Token>, Box<dyn error::Error>> {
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
    let mut res: Vec<Token> = Vec::new();
    let (mut l, mut c): (usize, usize) = (1, 1);
    let mut i: usize = 0;
    while i < s.len() {
        let ch = s[i];
        if ch == '\n' {
            c = 1;
            l += 1;
            i += 1;
            continue;
        }
        else if ch.is_whitespace() {
            c += 1;
            i += 1;
            continue;
        }
        else if ch == '-' && i + 1 < s.len() && s[i + 1] == '-' {
            while i < s.len() && s[i] != '\n' {
                i += 1;
                c += 1;
            }
            continue;
        }
        else if ch == '"' || ch == '\'' {
            let quote = ch;
            let (start, start_line, start_i) = (c, l, i);
            i += 1;
            c += 1;
            let mut word = String::new();
            let mut closed = false;
            while i < s.len() {
                let cur = s[i];
                if cur == '\\' {
                    i += 1;
                    c += 1;
                    if i >= s.len() {
                        return Err(Box::new(Err::InvalidToken(start_line, start, String::from("unterminated escape sequence"))));
                    }
                    let decoded = match s[i] {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '0' => '\0',
                        '\\' => '\\',
                        '"' => '"',
                        '\'' => '\'',
                        other => {
                            return Err(Box::new(Err::InvalidToken(l, c, format!("unknown escape sequence '\\{other}'"))));
                        }
                    };
                    word.push(decoded);
                    i += 1;
                    c += 1;
                    continue;
                }
                if cur == quote {
                    closed = true;
                    i += 1;
                    c += 1;
                    break;
                }
                if cur == '\n' {
                    l += 1;
                    c = 1;
                }
                else {
                    c += 1;
                }
                word.push(cur);
                i += 1;
            }
            if !closed {
                return Err(Box::new(Err::InvalidToken(start_line, start, String::from("unterminated string literal"))));
            }
            res.push(Token::new(word, start_line, start, offs[start_i]..offs[i], TokenType::String));
            continue;
        }
        else if ch.is_alphabetic() || ch == '_' {
            let (start, start_line, start_i) = (c, l, i);
            let mut word = String::new();
            word.push(ch);
            c += 1;
            i += 1;
            while i < s.len() && (s[i].is_alphanumeric() || s[i] == '_') {
                word.push(s[i]);
                i += 1;
                c += 1;
            }
            let tt = is_kw(word.as_str());
            res.push(Token::new(word, start_line, start, offs[start_i]..offs[i], tt));
            continue;
        }
        else if ch.is_ascii_digit() {
            let (start, start_line, start_i) = (c, l, i);
            let mut word = String::new();
            word.push(ch);
            c += 1;
            i += 1;
            while i < s.len() && s[i].is_ascii_digit() {
                word.push(s[i]);
                i += 1;
                c += 1;
            }
            if i + 1 < s.len() && s[i] == '.' && s[i + 1].is_ascii_digit() {
                word.push('.');
                c += 1;
                i += 1;
                while i < s.len() && s[i].is_ascii_digit() {
                    word.push(s[i]);
                    i += 1;
                    c += 1;
                }
            }
            if i < s.len() && (s[i].is_alphanumeric() || s[i] == '_') {
                return Err(Box::new(Err::InvalidToken(l, c, format!("invalid character '{}' after number literal", s[i]))));
            }
            res.push(Token::new(word, start_line, start, offs[start_i]..offs[i], TokenType::Number));
            continue;
        }
        else if let Some((j, value, tt)) = pair_token(&s, i, ch) {
            let (start, start_line, start_i) = (c, l, i);
            consume_through(&s, &mut i, &mut l, &mut c, j);
            res.push(Token::new(String::from(value), start_line, start, offs[start_i]..offs[i], tt));
            continue;
        }
        else {
            let tt = match ch {
                '!' => TokenType::Not,
                '#' => TokenType::Hashtag,
                '%' => TokenType::Mod,
                '(' => TokenType::Lpar,
                ')' => TokenType::Rpar,
                '*' => TokenType::Mul,
                '+' => TokenType::Add,
                '-' => TokenType::Sub,
                '.' => TokenType::Dot,
                '/' => TokenType::Fdiv,
                ';' => TokenType::Semicolon,
                '=' => TokenType::Assign,
                ',' => TokenType::Comma,
                '>' => TokenType::Gt,
                '<' => TokenType::Lt,
                other => {
                    return Err(Box::new(Err::InvalidToken(l, c, format!("invalid token '{other}'"))));
                }
            };
            res.push(Token::new(ch.to_string(), l, c, offs[i]..offs[i + 1], tt));
            i += 1;
            c += 1;
            continue;
        }
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn toks(src: &str) -> Vec<Token> {
        tokenize_str(src).unwrap()
    }
    fn kinds(src: &str) -> Vec<TokenType> {
        toks(src).iter().map(|t| t.token_type).collect()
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
        assert!(tokenize_str("\"abc").is_err());
        assert!(tokenize_str("'abc").is_err());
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
        assert!(tokenize_str(r#""a\qb""#).is_err());
        assert!(tokenize_str("\"a\\").is_err());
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
        assert!(tokenize_str("12abc").is_err());
        assert!(tokenize_str("1e10").is_err());
        assert!(tokenize_str("1_000").is_err());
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
    fn invalid_char_errors() {
        assert!(tokenize_str("@").is_err());
        assert!(tokenize_str("&").is_err());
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
        assert_eq!(kinds("select where all"), vec![TokenType::Select, TokenType::Where, TokenType::All]);
        assert_eq!(kinds("_x1"), vec![TokenType::Identifier]);
        assert_eq!(toks("café")[0].token_type, TokenType::Identifier);
    }
}
