//! What the CHECK constraints of a table say about its values (docs/SPEC.md §29).
//!
//! The constraints are read from the table's SQL, whoever wrote it. A constraint the reader does
//! not understand completely is kept as `Rule::Unknown` (in whole or in part), which never proves
//! anything: every use of a rule only acts on what is certain.
use crate::schema::Column;
use crate::types::Base;
use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Lit {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Cmp {
    fn flipped(self) -> Cmp {
        match self {
            Cmp::Lt => Cmp::Gt,
            Cmp::Le => Cmp::Ge,
            Cmp::Gt => Cmp::Lt,
            Cmp::Ge => Cmp::Le,
            o => o,
        }
    }

    fn sql(self) -> &'static str {
        match self {
            Cmp::Eq => "=",
            Cmp::Ne => "<>",
            Cmp::Lt => "<",
            Cmp::Le => "<=",
            Cmp::Gt => ">",
            Cmp::Ge => ">=",
        }
    }

    fn holds(self, o: Ordering) -> bool {
        match self {
            Cmp::Eq => o == Ordering::Equal,
            Cmp::Ne => o != Ordering::Equal,
            Cmp::Lt => o == Ordering::Less,
            Cmp::Le => o != Ordering::Greater,
            Cmp::Gt => o == Ordering::Greater,
            Cmp::Ge => o != Ordering::Less,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Col(String),
    Lit(Lit),
}

/// A condition on one row. SQL's three truth values are kept apart only as far as needed: a rule
/// is violated when it is false, and passes when it is true or NULL.
#[derive(Debug, Clone, PartialEq)]
pub enum Rule {
    Cmp(Operand, Cmp, Operand),
    /// `x IN (a, b, …)`
    In(Operand, Vec<Lit>),
    /// `column IS NULL`
    IsNull(String),
    And(Vec<Rule>),
    Or(Vec<Rule>),
    Not(Box<Rule>),
    /// Something the compiler does not read: a function call, a collation, a comparison whose
    /// result depends on SQLite's type affinity, …
    Unknown,
}

/// One CHECK constraint of a table.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckRule {
    pub rule: Rule,
    /// The columns the constraint mentions (also where the rule is `Unknown`).
    pub cols: Vec<String>,
    /// The column whose definition the constraint is written in; None for a table constraint.
    /// (SQLite drops a column's own constraints with it, and refuses to drop a column another
    /// constraint mentions.)
    pub on_column: Option<String>,
}

impl fmt::Display for Lit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Lit::Null => write!(f, "NULL"),
            Lit::Int(v) => write!(f, "{v}"),
            Lit::Real(v) => write!(f, "{v:?}"),
            Lit::Text(s) => write!(f, "'{}'", s.replace('\'', "''")),
        }
    }
}

impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Operand::Col(c) => write!(f, "{c}"),
            Operand::Lit(l) => write!(f, "{l}"),
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let nested = |r: &Rule| if matches!(r, Rule::And(_) | Rule::Or(_)) { format!("({r})") } else { r.to_string() };
        match self {
            Rule::Cmp(a, op, b) => write!(f, "{a} {} {b}", op.sql()),
            Rule::In(x, items) => write!(f, "{x} IN ({})", items.iter().map(Lit::to_string).collect::<Vec<_>>().join(", ")),
            Rule::IsNull(c) => write!(f, "{c} IS NULL"),
            Rule::And(parts) => write!(f, "{}", parts.iter().map(nested).collect::<Vec<_>>().join(" AND ")),
            Rule::Or(parts) => write!(f, "{}", parts.iter().map(nested).collect::<Vec<_>>().join(" OR ")),
            Rule::Not(r) => write!(f, "NOT ({r})"),
            Rule::Unknown => write!(f, "…"),
        }
    }
}

// ----- reading SQL ------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    /// A bare word: a keyword, a name or a function.
    Word(String),
    /// `"x"`, `` `x` `` or `[x]`
    Quoted(String),
    Str(String),
    Num(String),
    /// `x'00'`
    Blob,
    Sym(&'static str),
    /// A character no rule reads.
    Other,
}

const SYMBOLS: &[&str] = &["<=", ">=", "<>", "!=", "==", "||", "<<", ">>", "->", "(", ")", ",", "<", ">", "=", "+", "-", "*", "/", "%", ".", "&", "|", "~", ";"];

fn tokens(sql: &str) -> Vec<Tok> {
    let cs: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        }
        else if c == '-' && cs.get(i + 1) == Some(&'-') {
            while i < cs.len() && cs[i] != '\n' {
                i += 1;
            }
        }
        else if c == '/' && cs.get(i + 1) == Some(&'*') {
            i += 2;
            while i < cs.len() && !(cs[i] == '*' && cs.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        }
        else if matches!(c, '"' | '`' | '[' | '\'') {
            let close = if c == '[' { ']' } else { c };
            let mut text = String::new();
            i += 1;
            while i < cs.len() {
                if cs[i] == close {
                    // a doubled quote is the quote itself
                    if close != ']' && cs.get(i + 1) == Some(&close) {
                        text.push(close);
                        i += 2;
                        continue;
                    }
                    break;
                }
                text.push(cs[i]);
                i += 1;
            }
            i += 1;
            out.push(if c == '\'' { Tok::Str(text) } else { Tok::Quoted(text) });
        }
        else if c.is_ascii_digit() || (c == '.' && cs.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_alphanumeric() || cs[i] == '.' || cs[i] == '_' || (matches!(cs[i], '+' | '-') && matches!(cs[i - 1], 'e' | 'E') && !cs[start..i].iter().any(|x| matches!(x, 'x' | 'X')))) {
                i += 1;
            }
            out.push(Tok::Num(cs[start..i].iter().collect()));
        }
        else if c.is_alphanumeric() || c == '_' {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_' || cs[i] == '$') {
                i += 1;
            }
            let word: String = cs[start..i].iter().collect();
            if word.eq_ignore_ascii_case("x") && cs.get(i) == Some(&'\'') {
                i += 1;
                while i < cs.len() && cs[i] != '\'' {
                    i += 1;
                }
                i += 1;
                out.push(Tok::Blob);
            }
            else {
                out.push(Tok::Word(word));
            }
        }
        else {
            let rest: String = cs[i..(i + 2).min(cs.len())].iter().collect();
            match SYMBOLS.iter().find(|s| rest.starts_with(**s)) {
                Some(s) => {
                    out.push(Tok::Sym(s));
                    i += s.len();
                }
                None => {
                    out.push(Tok::Other);
                    i += 1;
                }
            }
        }
    }
    out
}

/// How SQLite compares the values of a column, as far as the reader relies on it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Numbers, compared as numbers.
    Num,
    /// Text compared byte by byte (the BINARY collation).
    Text,
    Other,
}

fn class_of(c: &Column) -> Class {
    match c.ty.base {
        Base::I32 | Base::I64 | Base::F64 | Base::Decimal | Base::Bool => Class::Num,
        Base::Str(_) | Base::Enum(_) if c.collation == "BINARY" => Class::Text,
        _ => Class::Other,
    }
}

fn lit_class(l: &Lit) -> Class {
    match l {
        Lit::Int(_) | Lit::Real(_) => Class::Num,
        Lit::Text(_) => Class::Text,
        Lit::Null => Class::Other,
    }
}

/// The value of a parsed expression.
enum Ex {
    Val(Operand),
    /// A value the reader does not follow.
    Opaque,
    Bool(Rule),
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
    columns: &'a [Column],
    seen: Vec<String>,
}

/// The syntax is not one the reader knows: the whole constraint is unknown.
struct Unread;

type Parsed<T> = Result<T, Unread>;

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn kw(&self, k: &str) -> bool {
        self.kw_at(0, k)
    }

    fn kw_at(&self, off: usize, k: &str) -> bool {
        matches!(self.toks.get(self.pos + off), Some(Tok::Word(w)) if w.eq_ignore_ascii_case(k))
    }

    fn eat_kw(&mut self, k: &str) -> bool {
        let hit = self.kw(k);
        self.pos += usize::from(hit);
        hit
    }

    fn sym(&self, s: &str) -> bool {
        matches!(self.peek(), Some(Tok::Sym(x)) if *x == s)
    }

    fn eat_sym(&mut self, s: &str) -> bool {
        let hit = self.sym(s);
        self.pos += usize::from(hit);
        hit
    }

    fn column(&mut self, name: &str) -> Option<String> {
        let c = self.columns.iter().find(|c| c.name.eq_ignore_ascii_case(name))?;
        if !self.seen.contains(&c.name) {
            self.seen.push(c.name.clone());
        }
        Some(c.name.clone())
    }

    fn class(&self, o: &Operand) -> Class {
        match o {
            Operand::Col(c) => self.columns.iter().find(|x| x.name == *c).map_or(Class::Other, class_of),
            Operand::Lit(l) => lit_class(l),
        }
    }

    fn rule(e: Ex) -> Rule {
        match e {
            Ex::Bool(r) => r,
            _ => Rule::Unknown,
        }
    }

    /// `a op b`, when SQLite compares the two as the reader would: numbers with numbers, or
    /// BINARY text with text. Anything else depends on type affinity or a collation.
    fn compare(&self, a: Ex, op: Cmp, b: Ex) -> Rule {
        let (Ex::Val(a), Ex::Val(b)) = (a, b) else { return Rule::Unknown };
        let (ca, cb) = (self.class(&a), self.class(&b));
        if ca == Class::Other || ca != cb {
            return Rule::Unknown;
        }
        Rule::Cmp(a, op, b)
    }

    fn or(&mut self) -> Parsed<Ex> {
        let first = self.and()?;
        if !self.kw("OR") {
            return Ok(first);
        }
        let mut parts = vec![Self::rule(first)];
        while self.eat_kw("OR") {
            parts.push(Self::rule(self.and()?));
        }
        Ok(Ex::Bool(Rule::Or(parts)))
    }

    fn and(&mut self) -> Parsed<Ex> {
        let first = self.not()?;
        if !self.kw("AND") {
            return Ok(first);
        }
        let mut parts = vec![Self::rule(first)];
        while self.eat_kw("AND") {
            parts.push(Self::rule(self.not()?));
        }
        Ok(Ex::Bool(Rule::And(parts)))
    }

    fn not(&mut self) -> Parsed<Ex> {
        if self.eat_kw("NOT") {
            let inner = Self::rule(self.not()?);
            return Ok(Ex::Bool(negate(inner)));
        }
        self.equality()
    }

    /// `=`, `IS`, `IN`, `BETWEEN`, `LIKE` and the other operators of that precedence.
    fn equality(&mut self) -> Parsed<Ex> {
        let mut left = self.relational()?;
        loop {
            let eq = [("=", Cmp::Eq), ("==", Cmp::Eq), ("<>", Cmp::Ne), ("!=", Cmp::Ne)].into_iter().find(|(s, _)| self.sym(s));
            if let Some((_, op)) = eq {
                self.pos += 1;
                let right = self.relational()?;
                left = Ex::Bool(self.compare(left, op, right));
                continue;
            }
            if self.eat_kw("ISNULL") {
                left = Ex::Bool(Self::is_null(left));
                continue;
            }
            if self.eat_kw("NOTNULL") || (self.kw("NOT") && self.kw_at(1, "NULL")) {
                if self.kw("NOT") {
                    self.pos += 2;
                }
                left = Ex::Bool(Rule::Not(Box::new(Self::is_null(left))));
                continue;
            }
            if self.eat_kw("IS") {
                let negated = self.eat_kw("NOT");
                if self.eat_kw("NULL") {
                    let r = Self::is_null(left);
                    left = Ex::Bool(if negated { Rule::Not(Box::new(r)) } else { r });
                    continue;
                }
                if self.eat_kw("DISTINCT") && !self.eat_kw("FROM") {
                    return Err(Unread);
                }
                self.relational()?;
                left = Ex::Bool(Rule::Unknown);
                continue;
            }
            let negated = self.kw("NOT") && ["IN", "BETWEEN", "LIKE", "GLOB", "REGEXP", "MATCH"].iter().any(|k| self.kw_at(1, k));
            let at = self.pos + usize::from(negated);
            let word = match self.toks.get(at) {
                Some(Tok::Word(w)) => w.to_ascii_uppercase(),
                _ => break,
            };
            let rule = match word.as_str() {
                "IN" => {
                    self.pos = at + 1;
                    if !self.eat_sym("(") {
                        return Err(Unread);
                    }
                    let mut items = Vec::new();
                    let mut known = true;
                    loop {
                        match self.or()? {
                            Ex::Val(Operand::Lit(l)) => items.push(l),
                            _ => known = false,
                        }
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    if !self.eat_sym(")") {
                        return Err(Unread);
                    }
                    match left {
                        Ex::Val(x) if known && self.class(&x) != Class::Other && items.iter().all(|l| *l == Lit::Null || lit_class(l) == self.class(&x)) => Rule::In(x, items),
                        _ => Rule::Unknown,
                    }
                }
                "BETWEEN" => {
                    self.pos = at + 1;
                    let lo = self.relational()?;
                    if !self.eat_kw("AND") {
                        return Err(Unread);
                    }
                    let hi = self.relational()?;
                    match left {
                        Ex::Val(x) => Rule::And(vec![self.compare(Ex::Val(x.clone()), Cmp::Ge, lo), self.compare(Ex::Val(x), Cmp::Le, hi)]),
                        _ => Rule::Unknown,
                    }
                }
                "LIKE" | "GLOB" | "REGEXP" | "MATCH" => {
                    self.pos = at + 1;
                    self.relational()?;
                    if self.eat_kw("ESCAPE") {
                        self.relational()?;
                    }
                    Rule::Unknown
                }
                _ => break,
            };
            left = Ex::Bool(if negated { negate(rule) } else { rule });
        }
        Ok(left)
    }

    fn is_null(e: Ex) -> Rule {
        match e {
            Ex::Val(Operand::Col(c)) => Rule::IsNull(c),
            _ => Rule::Unknown,
        }
    }

    fn relational(&mut self) -> Parsed<Ex> {
        let mut left = self.additive()?;
        while let Some((_, op)) = [("<=", Cmp::Le), (">=", Cmp::Ge), ("<", Cmp::Lt), (">", Cmp::Gt)].into_iter().find(|(s, _)| self.sym(s)) {
            self.pos += 1;
            let right = self.additive()?;
            left = Ex::Bool(self.compare(left, op, right));
        }
        Ok(left)
    }

    /// Arithmetic and `||`: parsed for their shape, never computed.
    fn additive(&mut self) -> Parsed<Ex> {
        let mut left = self.unary()?;
        while ["+", "-", "*", "/", "%", "||", "->"].iter().any(|s| self.sym(s)) {
            self.pos += 1;
            self.unary()?;
            left = Ex::Opaque;
        }
        Ok(left)
    }

    fn unary(&mut self) -> Parsed<Ex> {
        if self.sym("-") || self.sym("+") {
            let minus = self.sym("-");
            self.pos += 1;
            if let Some(Tok::Num(n)) = self.peek() {
                let lit = number(n, minus);
                self.pos += 1;
                return self.collated(lit.map_or(Ex::Opaque, |l| Ex::Val(Operand::Lit(l))));
            }
            self.unary()?;
            return Ok(Ex::Opaque);
        }
        let p = self.primary()?;
        self.collated(p)
    }

    fn collated(&mut self, mut e: Ex) -> Parsed<Ex> {
        while self.eat_kw("COLLATE") {
            match self.peek() {
                Some(Tok::Word(_) | Tok::Quoted(_)) => self.pos += 1,
                _ => return Err(Unread),
            }
            e = Ex::Opaque;
        }
        Ok(e)
    }

    fn primary(&mut self) -> Parsed<Ex> {
        let Some(t) = self.peek().cloned() else { return Err(Unread) };
        self.pos += 1;
        match t {
            Tok::Num(n) => Ok(number(&n, false).map_or(Ex::Opaque, |l| Ex::Val(Operand::Lit(l)))),
            Tok::Str(s) => Ok(Ex::Val(Operand::Lit(Lit::Text(s)))),
            Tok::Blob => Ok(Ex::Opaque),
            Tok::Sym("(") => {
                let inner = self.or()?;
                // a row value `(a, b)` is not read
                if !self.eat_sym(")") {
                    return Err(Unread);
                }
                Ok(inner)
            }
            // a quoted name that is no column is a string in SQLite's legacy mode: not read
            Tok::Quoted(q) => self.column(&q).map(|c| Ex::Val(Operand::Col(c))).ok_or(Unread),
            Tok::Word(w) => {
                if self.sym("(") {
                    // a function call (or CAST): its arguments are skipped
                    let mut depth = 0usize;
                    loop {
                        match self.peek() {
                            Some(Tok::Sym("(")) => depth += 1,
                            Some(Tok::Sym(")")) => depth -= 1,
                            // the columns it reads still count as mentioned (not the names of
                            // functions it calls: `date("d")` does not use a column `date`)
                            Some(Tok::Word(x) | Tok::Quoted(x)) if self.toks.get(self.pos + 1) != Some(&Tok::Sym("(")) => {
                                let x = x.clone();
                                self.column(&x);
                            }
                            Some(_) => {}
                            None => return Err(Unread),
                        }
                        self.pos += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    // `count(*) FILTER (…)`, `f(…) OVER (…)` cannot occur in a CHECK
                    return Ok(Ex::Opaque);
                }
                match w.to_ascii_uppercase().as_str() {
                    "NULL" => Ok(Ex::Val(Operand::Lit(Lit::Null))),
                    "TRUE" => Ok(Ex::Val(Operand::Lit(Lit::Int(1)))),
                    "FALSE" => Ok(Ex::Val(Operand::Lit(Lit::Int(0)))),
                    "CURRENT_DATE" | "CURRENT_TIME" | "CURRENT_TIMESTAMP" => Ok(Ex::Opaque),
                    _ => self.column(&w).map(|c| Ex::Val(Operand::Col(c))).ok_or(Unread),
                }
            }
            _ => Err(Unread),
        }
    }
}

/// `NOT r` (of something unknown: unknown).
fn negate(r: Rule) -> Rule {
    if r == Rule::Unknown { r } else { Rule::Not(Box::new(r)) }
}

/// A numeric literal as SQLite reads it: an integer that fits 64 bits, or a real.
fn number(text: &str, minus: bool) -> Option<Lit> {
    let t = text.replace('_', "");
    if t.len() > 2 && (t.starts_with("0x") || t.starts_with("0X")) {
        return None;
    }
    if t.bytes().all(|b| b.is_ascii_digit()) {
        let v: i128 = t.parse().ok()?;
        let v = if minus { -v } else { v };
        return Some(match i64::try_from(v) {
            Ok(i) => Lit::Int(i),
            Err(_) => Lit::Real(v as f64),
        });
    }
    let v: f64 = t.parse().ok()?;
    v.is_finite().then_some(Lit::Real(if minus { -v } else { v }))
}

/// The CHECK constraints in the SQL of a table (`CREATE TABLE …`), or of one column definition
/// (`name TYPE … CHECK (…)`, as `ALTER TABLE … ADD COLUMN` takes it).
pub fn parse_checks(sql: &str, columns: &[Column]) -> Vec<CheckRule> {
    let toks = tokens(sql);
    let starts_table = matches!(toks.first(), Some(Tok::Word(w)) if w.eq_ignore_ascii_case("create"));
    // the column whose definition each token is part of
    let column_named = |t: Option<&Tok>| match t {
        Some(Tok::Word(w) | Tok::Quoted(w)) => columns.iter().find(|c| c.name.eq_ignore_ascii_case(w)).map(|c| c.name.clone()),
        _ => None,
    };
    let table_constraint = |t: Option<&Tok>| matches!(t, Some(Tok::Word(w)) if ["constraint", "check", "primary", "unique", "foreign"].iter().any(|k| w.eq_ignore_ascii_case(k)));
    let mut owner: Option<String> = if starts_table { None } else { column_named(toks.first()) };
    let mut depth = 0usize;
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Tok::Sym("(") => {
                depth += 1;
                if starts_table && depth == 1 && !table_constraint(toks.get(i + 1)) {
                    owner = column_named(toks.get(i + 1));
                }
            }
            Tok::Sym(")") => depth = depth.saturating_sub(1),
            Tok::Sym(",") if starts_table && depth == 1 => owner = if table_constraint(toks.get(i + 1)) { None } else { column_named(toks.get(i + 1)) },
            _ => {}
        }
        let is_check = matches!(&toks[i], Tok::Word(w) if w.eq_ignore_ascii_case("check")) && toks.get(i + 1) == Some(&Tok::Sym("("));
        if !is_check {
            i += 1;
            continue;
        }
        let start = i + 2;
        let mut level = 1usize;
        let mut end = start;
        while end < toks.len() && level > 0 {
            match toks[end] {
                Tok::Sym("(") => level += 1,
                Tok::Sym(")") => level -= 1,
                _ => {}
            }
            end += 1;
        }
        if level > 0 {
            break;
        }
        let body = &toks[start..end - 1];
        let mut p = Parser { toks: body, pos: 0, columns, seen: Vec::new() };
        let rule = match p.or() {
            Ok(e) if p.pos == body.len() => Parser::rule(e),
            _ => Rule::Unknown,
        };
        // an unread constraint may still mention columns: every name in it that is a column
        let mut cols = p.seen;
        for (k, t) in body.iter().enumerate() {
            if let Tok::Word(w) | Tok::Quoted(w) = t
                && body.get(k + 1) != Some(&Tok::Sym("("))
                && let Some(c) = columns.iter().find(|c| c.name.eq_ignore_ascii_case(w))
                && !cols.contains(&c.name)
            {
                cols.push(c.name.clone());
            }
        }
        out.push(CheckRule { rule, cols, on_column: owner.clone() });
        i = end;
    }
    out
}

// ----- using the rules --------------------------------------------------------------------------

/// Two numbers that are certainly different compare as SQLite compares them. Reals closer than
/// rounding could explain are not ordered: SQLite's own reading of a literal may differ in the
/// last digits.
fn num_order(a: &Lit, b: &Lit) -> Option<Ordering> {
    let real = |l: &Lit| match l {
        Lit::Int(v) => Some(*v as f64),
        Lit::Real(v) => Some(*v),
        _ => None,
    };
    if let (Lit::Int(x), Lit::Int(y)) = (a, b) {
        return Some(x.cmp(y));
    }
    let (x, y) = (real(a)?, real(b)?);
    let margin = x.abs().max(y.abs()) * 1e-9;
    if (x - y).abs() <= margin {
        return None;
    }
    x.partial_cmp(&y)
}

/// How SQLite orders two constants, when that is certain. BINARY compares the bytes of the
/// database's encoding: UTF-8 and UTF-16 order text differently except where it is ASCII, so other
/// different texts are not ordered (`same` still tells them apart).
pub fn order(a: &Lit, b: &Lit) -> Option<Ordering> {
    match (a, b) {
        (Lit::Text(x), Lit::Text(y)) if x == y || (x.is_ascii() && y.is_ascii()) => Some(x.as_bytes().cmp(y.as_bytes())),
        (Lit::Text(_), Lit::Text(_)) => None,
        (Lit::Null, _) | (_, Lit::Null) => None,
        _ => num_order(a, b),
    }
}

/// Whether two constants are equal as SQLite compares them (BINARY for text), when that is certain.
pub fn same(a: &Lit, b: &Lit) -> Option<bool> {
    match (a, b) {
        (Lit::Text(x), Lit::Text(y)) => Some(x == y),
        _ => order(a, b).map(|o| o == Ordering::Equal),
    }
}

impl Rule {
    /// Whether the rule holds for a row: `Some(false)` only when it is certainly false (the row
    /// would be rejected); `None` when it is NULL or cannot be told. `value` gives the columns
    /// whose values are known.
    pub fn eval(&self, value: &dyn Fn(&str) -> Option<Lit>) -> Option<bool> {
        let get = |o: &Operand| match o {
            Operand::Col(c) => value(c),
            Operand::Lit(l) => Some(l.clone()),
        };
        match self {
            Rule::Cmp(a, op, b) => {
                let (a, b) = (get(a)?, get(b)?);
                match op {
                    Cmp::Eq => same(&a, &b),
                    Cmp::Ne => same(&a, &b).map(|e| !e),
                    _ => order(&a, &b).map(|o| op.holds(o)),
                }
            }
            Rule::In(x, items) => {
                let x = get(x)?;
                if x == Lit::Null {
                    return None;
                }
                let mut unsure = false;
                for it in items {
                    match same(&x, it) {
                        Some(true) => return Some(true),
                        Some(false) => {}
                        None => unsure = true,
                    }
                }
                if unsure { None } else { Some(false) }
            }
            Rule::IsNull(c) => value(c).map(|v| v == Lit::Null),
            Rule::And(parts) => {
                let vals: Vec<Option<bool>> = parts.iter().map(|p| p.eval(value)).collect();
                if vals.contains(&Some(false)) {
                    Some(false)
                }
                else if vals.iter().all(|v| *v == Some(true)) {
                    Some(true)
                }
                else {
                    None
                }
            }
            Rule::Or(parts) => {
                let vals: Vec<Option<bool>> = parts.iter().map(|p| p.eval(value)).collect();
                if vals.contains(&Some(true)) {
                    Some(true)
                }
                else if vals.iter().all(|v| *v == Some(false)) {
                    Some(false)
                }
                else {
                    None
                }
            }
            // NOT NULL is NULL, and NOT of something untold is untold
            Rule::Not(r) => r.eval(value).map(|b| !b),
            Rule::Unknown => None,
        }
    }

    /// The integers `col` can hold in a row that passes the rule (when `col` is an integer and
    /// not NULL): `Some((lo, hi))`, or `None` when the rule does not bound it.
    fn bound(&self, col: &str) -> Option<(i64, i64)> {
        let is = |o: &Operand| matches!(o, Operand::Col(c) if c == col);
        let int = |o: &Operand| match o {
            Operand::Lit(Lit::Int(v)) => Some(*v),
            _ => None,
        };
        match self {
            Rule::Cmp(a, op, b) => {
                let (op, k) = if is(a) { (*op, int(b)?) } else if is(b) { (op.flipped(), int(a)?) } else { return None };
                match op {
                    Cmp::Eq => Some((k, k)),
                    Cmp::Lt => Some((i64::MIN, k.checked_sub(1)?)),
                    Cmp::Le => Some((i64::MIN, k)),
                    Cmp::Gt => Some((k.checked_add(1)?, i64::MAX)),
                    Cmp::Ge => Some((k, i64::MAX)),
                    Cmp::Ne => None,
                }
            }
            Rule::In(x, items) if is(x) => {
                let vals: Option<Vec<i64>> = items.iter().map(|l| if let Lit::Int(v) = l { Some(*v) } else { None }).collect();
                let vals = vals?;
                Some((*vals.iter().min()?, *vals.iter().max()?))
            }
            // every part holds or is NULL; a part that bounds the column is never NULL for it
            Rule::And(parts) => parts.iter().filter_map(|p| p.bound(col)).reduce(|a, b| (a.0.max(b.0), a.1.min(b.1))),
            // one part holds (the others may be false or NULL): each must bound the column
            Rule::Or(parts) => {
                let rest: Vec<&Rule> = parts.iter().filter(|p| !matches!(p, Rule::IsNull(c) if c == col)).collect();
                let bounds: Option<Vec<(i64, i64)>> = rest.iter().map(|p| p.bound(col)).collect();
                bounds?.into_iter().reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
            }
            _ => None,
        }
    }

    /// The texts `col` can hold in a row that passes the rule (when it is not NULL).
    fn texts(&self, col: &str) -> Option<Vec<String>> {
        let is = |o: &Operand| matches!(o, Operand::Col(c) if c == col);
        let text = |o: &Operand| match o {
            Operand::Lit(Lit::Text(s)) => Some(s.clone()),
            _ => None,
        };
        match self {
            Rule::Cmp(a, Cmp::Eq, b) => {
                if is(a) {
                    Some(vec![text(b)?])
                }
                else if is(b) {
                    Some(vec![text(a)?])
                }
                else {
                    None
                }
            }
            Rule::In(x, items) if is(x) => items.iter().map(|l| if let Lit::Text(s) = l { Some(s.clone()) } else { None }).collect(),
            Rule::And(parts) => parts.iter().filter_map(|p| p.texts(col)).reduce(|a, b| a.into_iter().filter(|s| b.contains(s)).collect()),
            Rule::Or(parts) => {
                let rest: Vec<&Rule> = parts.iter().filter(|p| !matches!(p, Rule::IsNull(c) if c == col)).collect();
                let sets: Option<Vec<Vec<String>>> = rest.iter().map(|p| p.texts(col)).collect();
                sets?.into_iter().reduce(|mut a, b| {
                    a.extend(b);
                    a
                })
            }
            _ => None,
        }
    }

    fn rename(&mut self, from: &str, to: &str) {
        let op = |o: &mut Operand| {
            if matches!(o, Operand::Col(c) if c == from) {
                *o = Operand::Col(to.to_string());
            }
        };
        match self {
            Rule::Cmp(a, _, b) => {
                op(a);
                op(b);
            }
            Rule::In(x, _) => op(x),
            Rule::IsNull(c) if c == from => *c = to.to_string(),
            Rule::And(parts) | Rule::Or(parts) => parts.iter_mut().for_each(|p| p.rename(from, to)),
            Rule::Not(r) => r.rename(from, to),
            _ => {}
        }
    }
}

/// The range of an integer column that the checks enforce, if they bound it on either side.
pub fn int_range(checks: &[CheckRule], col: &str) -> Option<(i64, i64)> {
    checks.iter().filter_map(|c| c.rule.bound(col)).reduce(|a, b| (a.0.max(b.0), a.1.min(b.1))).filter(|r| *r != (i64::MIN, i64::MAX))
}

/// The set of texts the checks allow in a column, sorted, if they name one.
pub fn text_set(checks: &[CheckRule], col: &str) -> Option<Vec<String>> {
    let mut set = checks.iter().filter_map(|c| c.rule.texts(col)).reduce(|a, b| a.into_iter().filter(|s| b.contains(s)).collect())?;
    set.sort();
    set.dedup();
    Some(set)
}

/// A column was renamed.
pub fn rename(checks: &mut [CheckRule], from: &str, to: &str) {
    for c in checks {
        c.rule.rename(from, to);
        for n in c.cols.iter_mut().filter(|n| *n == from) {
            *n = to.to_string();
        }
        if c.on_column.as_deref() == Some(from) {
            c.on_column = Some(to.to_string());
        }
    }
}

/// What the checks say about each column: the range of an integer column, and the members of a
/// text column that only holds listed values (its type becomes an enum, which the check itself
/// enforces: only text equals a listed text, whatever the column's affinity made of the value).
pub fn apply(columns: &mut [Column], checks: &[CheckRule]) {
    for c in columns.iter_mut() {
        match &c.ty.base {
            Base::I64 | Base::I32 => c.range = int_range(checks, &c.name),
            Base::Str(_) | Base::Enum(_) if c.collation == "BINARY" => {
                // an enum column whose checks allow fewer values holds only those
                let set = text_set(checks, &c.name).map(|s| match c.ty.base.members() {
                    Some(m) => s.into_iter().filter(|v| m.contains(v)).collect(),
                    None => s,
                });
                if let Some(set) = set.filter(|s: &Vec<String>| !s.is_empty() && s.iter().all(|m| !m.contains('\0'))) {
                    c.ty.base = Base::Enum(set);
                    c.type_checked = true;
                    c.length_checked = true;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Ty;

    fn col(name: &str, base: Base) -> Column {
        Column { name: name.into(), ty: Ty::nullable(base), collation: "BINARY".into(), ..Default::default() }
    }

    fn cols() -> Vec<Column> {
        vec![col("n", Base::I64), col("m", Base::I64), col("s", Base::Str(None)), col("p", Base::Decimal), col("d", Base::Date), Column { collation: "NOCASE".into(), ..col("ci", Base::Str(None)) }]
    }

    fn rules(sql: &str) -> Vec<CheckRule> {
        parse_checks(sql, &cols())
    }

    fn one(body: &str) -> Rule {
        let r = rules(&format!("CREATE TABLE t (n INT, CHECK ({body}))"));
        assert_eq!(r.len(), 1, "{body}");
        r[0].rule.clone()
    }

    #[test]
    fn reads_comparisons_lists_and_ranges() {
        assert_eq!(one("n >= 0").to_string(), "n >= 0");
        assert_eq!(one("\"n\" BETWEEN 1 AND 5").to_string(), "n >= 1 AND n <= 5");
        assert_eq!(one("[n] in (1, 2, -3)").to_string(), "n IN (1, 2, -3)");
        assert_eq!(one("s IN ('a', 'it''s')").to_string(), "s IN ('a', 'it''s')");
        assert_eq!(one("n IS NULL OR n > 0 AND n < 9").to_string(), "n IS NULL OR (n > 0 AND n < 9)");
        assert_eq!(one("NOT n = 3").to_string(), "NOT (n = 3)");
        assert_eq!(one("n IS NOT NULL").to_string(), "NOT (n IS NULL)");
        assert_eq!(one("n < m").to_string(), "n < m");
        assert_eq!(one("p >= 0.5").to_string(), "p >= 0.5");
        // comments, and CHECK inside a string or a comment
        let r = rules("CREATE TABLE t (n INT /* CHECK (n > 9) */ CHECK (n > 1), s TEXT DEFAULT 'CHECK (n > 5)' -- CHECK (n > 7)\n)");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].rule.to_string(), "n > 1");
    }

    #[test]
    fn what_it_does_not_read_is_unknown() {
        for body in [
            "length(s) <= 5",
            "typeof(n) = 'integer'",
            "n + 1 > 0",
            "s = 'a' COLLATE NOCASE",
            "ci = 'a'",
            "n = '5'",
            "s > 5",
            "d > '2020-01-01'",
            "n IN (SELECT 1)",
            "n & 1 = 0",
            "s LIKE 'a%'",
            "s NOT GLOB '*.000'",
            "n IS 5",
            "CASE WHEN n > 0 THEN 1 ELSE 0 END",
            "\"nope\" = 'x'",
            "(n, m) = (1, 2)",
            "n = 0x10",
            "instr(CAST(s AS BLOB), x'00') = 0",
        ] {
            assert_eq!(one(body), Rule::Unknown, "{body}");
        }
        // which column each constraint belongs to
        let r = rules("CREATE TABLE t (n INT CHECK (n > 0) CONSTRAINT c CHECK (n < 9), \"m\" INT, CHECK (m > n), CONSTRAINT k CHECK (m > 0))");
        let owners: Vec<Option<&str>> = r.iter().map(|c| c.on_column.as_deref()).collect();
        assert_eq!(owners, vec![Some("n"), Some("n"), None, None]);
        assert_eq!(rules("s TEXT CHECK (s IN ('a'))")[0].on_column.as_deref(), Some("s"));
        // a function named like a column is not a use of it
        let named = vec![col("date", Base::Date), col("d", Base::Date)];
        assert_eq!(parse_checks("CREATE TABLE t (d DATE CHECK (\"d\" IS date(\"d\")))", &named)[0].cols, vec!["d".to_string()]);
        // an unknown part leaves the rest readable
        assert_eq!(one("length(s) > 0 AND n > 0").to_string(), "… AND n > 0");
        // and its columns are still known
        assert_eq!(rules("CREATE TABLE t (s TEXT CHECK (length(\"s\") <= 5))")[0].cols, vec!["s".to_string()]);
    }

    #[test]
    fn ranges() {
        let range = |sql: &str, c: &str| int_range(&rules(sql), c);
        assert_eq!(range("CHECK (n >= 0)", "n"), Some((0, i64::MAX)));
        assert_eq!(range("CHECK (n > 0) CHECK (100 >= n)", "n"), Some((1, 100)));
        assert_eq!(range("CHECK (n BETWEEN 1 AND 5 AND m > 0)", "n"), Some((1, 5)));
        assert_eq!(range("CHECK (n IN (3, 1, 2))", "n"), Some((1, 3)));
        assert_eq!(range("CHECK (n IS NULL OR n BETWEEN 1 AND 5)", "n"), Some((1, 5)));
        assert_eq!(range("CHECK (n = 1 OR n = 7)", "n"), Some((1, 7)));
        // not a bound on n: the other side of an OR may hold instead, a NULL in the list makes
        // the test NULL (which passes), a negation or another column says nothing
        assert_eq!(range("CHECK (n > 0 OR m > 0)", "n"), None);
        assert_eq!(range("CHECK (n IN (1, NULL))", "n"), None);
        assert_eq!(range("CHECK (NOT n < 0)", "n"), None);
        assert_eq!(range("CHECK (m IS NULL OR n > 0)", "n"), None);
        assert_eq!(range("CHECK (n > 0.5)", "n"), None);
        assert_eq!(range("CHECK (n <> 0)", "n"), None);
    }

    #[test]
    fn text_sets() {
        let set = |sql: &str, c: &str| text_set(&rules(sql), c);
        assert_eq!(set("CHECK (s IN ('b', 'a'))", "s"), Some(vec!["a".to_string(), "b".to_string()]));
        assert_eq!(set("CHECK (s = 'a' OR s = 'b' OR s IS NULL)", "s"), Some(vec!["a".to_string(), "b".to_string()]));
        assert_eq!(set("CHECK (s IN ('a', 'b')) CHECK (s IN ('b', 'c'))", "s"), Some(vec!["b".to_string()]));
        assert_eq!(set("CHECK (s IN ('a', 1))", "s"), None);
        assert_eq!(set("CHECK (s IN ('a') OR n > 0)", "s"), None);
        assert_eq!(set("CHECK (ci IN ('a', 'b'))", "ci"), None);
        assert_eq!(set("CHECK (s <> 'a')", "s"), None);
    }

    #[test]
    fn evaluation_is_only_certain_when_it_says_so() {
        let eval = |body: &str, vals: &[(&str, Lit)]| one(body).eval(&|c| vals.iter().find(|(n, _)| *n == c).map(|(_, v)| v.clone()));
        assert_eq!(eval("n >= 0", &[("n", Lit::Int(-1))]), Some(false));
        assert_eq!(eval("n >= 0", &[("n", Lit::Int(0))]), Some(true));
        assert_eq!(eval("n >= 0", &[("n", Lit::Null)]), None);
        assert_eq!(eval("n >= 0", &[]), None);
        assert_eq!(eval("n >= 0 AND m > 0", &[("n", Lit::Int(-1))]), Some(false));
        assert_eq!(eval("n >= 0 OR m > 0", &[("n", Lit::Int(-1))]), None);
        assert_eq!(eval("n >= 0 OR m > 0", &[("n", Lit::Int(-1)), ("m", Lit::Int(0))]), Some(false));
        assert_eq!(eval("n < m", &[("n", Lit::Int(5)), ("m", Lit::Int(5))]), Some(false));
        assert_eq!(eval("s IN ('a', 'b')", &[("s", Lit::Text("c".into()))]), Some(false));
        assert_eq!(eval("s IN ('a', NULL)", &[("s", Lit::Text("c".into()))]), None);
        assert_eq!(eval("n IS NULL OR n > 0", &[("n", Lit::Null)]), Some(true));
        assert_eq!(eval("NOT (n > 0)", &[("n", Lit::Int(1))]), Some(false));
        assert_eq!(eval("NOT (n > 0)", &[("n", Lit::Null)]), None);
        // reals: certain only when clearly apart
        assert_eq!(eval("p >= 0", &[("p", Lit::Real(-0.01))]), Some(false));
        assert_eq!(eval("p >= 0.1", &[("p", Lit::Real(0.1))]), None);
        assert_eq!(eval("p > 0.1", &[("p", Lit::Real(0.1000000000001))]), None);
        assert_eq!(eval("p >= 1", &[("p", Lit::Int(0))]), Some(false));
        // text compares byte by byte
        assert_eq!(eval("s >= 'b'", &[("s", Lit::Text("B".into()))]), Some(false));
        // non-ASCII text orders differently in UTF-16 databases; equality is still certain
        assert_eq!(eval("s < 'b'", &[("s", Lit::Text("Ā".into()))]), None);
        assert_eq!(eval("s IN ('a', 'b')", &[("s", Lit::Text("Ā".into()))]), Some(false));
        assert_eq!(eval("s <> 'Ā'", &[("s", Lit::Text("Ā".into()))]), Some(false));
        assert_eq!(eval("length(s) > 3", &[("s", Lit::Text("a".into()))]), None);
    }
}
