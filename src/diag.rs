use std::fmt::Write as _;
use std::ops::Range;

pub type Span = Range<usize>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Information that never fails the build (e.g. row-impact counts).
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applicability {
    MachineApplicable,
    MaybeIncorrect,
    HasPlaceholders,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub span: Span,
    pub msg: String,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub span: Span,
    pub replacement: String,
    pub applicability: Applicability,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Help {
    pub msg: String,
    pub suggestion: Option<Suggestion>,
}

/// Lints known to the compiler. Every lint named in docs/SPEC.md §13.3 is listed so that
/// `#allow(..)` attributes are validated even for lints that are not implemented yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lint {
    NonSargable,
    LeadingWildcard,
    UnindexedFilter,
    UnindexedJoin,
    LargeOffset,
    SelectWithoutLimit,
    FloatEquality,
    FloatMoney,
    DistinctAfterJoin,
    OrderByInSubquery,
    CountNullable,
    Tautology,
    Contradiction,
    LikeParam,
    UselessDefault,
    UselessNullCheck,
    UselessOuterJoin,
    UnusedJoin,
    UnusedLetColumn,
    InexactDecimal,
    AsciiCaseMapping,
    PlaintextSecret,
    UpdatePk,
    CrossJoin,
    DropInScript,
    DeleteWithoutReturningInTx,
    RawSql,
    UnusedAlias,
    UnusedLet,
    UnusedParam,
    UnusedType,
    UnusedDb,
    UnusedFn,
    Impact,
    ShadowedBinding,
    ShadowedBuiltin,
    UnenforcedTypes,
    MagicNumber,
    MissingDoc,
    LongChain,
    MixedLogic,
    UnusedParens,
    SelfAssignment,
    RedundantQuery,
    ImplicitOrder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Allow,
    Warn,
    Deny,
    /// Off unless `#pedantic;` / `--pedantic` is given.
    Pedantic,
}

pub const ALL_LINTS: &[Lint] = &[
    Lint::NonSargable,
    Lint::LeadingWildcard,
    Lint::UnindexedFilter,
    Lint::UnindexedJoin,
    Lint::LargeOffset,
    Lint::SelectWithoutLimit,
    Lint::FloatEquality,
    Lint::FloatMoney,
    Lint::DistinctAfterJoin,
    Lint::OrderByInSubquery,
    Lint::CountNullable,
    Lint::Tautology,
    Lint::Contradiction,
    Lint::LikeParam,
    Lint::UselessDefault,
    Lint::UselessNullCheck,
    Lint::UselessOuterJoin,
    Lint::UnusedJoin,
    Lint::UnusedLetColumn,
    Lint::InexactDecimal,
    Lint::AsciiCaseMapping,
    Lint::PlaintextSecret,
    Lint::UpdatePk,
    Lint::CrossJoin,
    Lint::DropInScript,
    Lint::DeleteWithoutReturningInTx,
    Lint::RawSql,
    Lint::UnusedAlias,
    Lint::UnusedLet,
    Lint::UnusedParam,
    Lint::UnusedType,
    Lint::UnusedDb,
    Lint::UnusedFn,
    Lint::Impact,
    Lint::ShadowedBinding,
    Lint::ShadowedBuiltin,
    Lint::UnenforcedTypes,
    Lint::MagicNumber,
    Lint::MissingDoc,
    Lint::LongChain,
    Lint::MixedLogic,
    Lint::UnusedParens,
    Lint::SelfAssignment,
    Lint::RedundantQuery,
    Lint::ImplicitOrder,
];

impl Lint {
    pub fn name(self) -> &'static str {
        match self {
            Lint::NonSargable => "non_sargable",
            Lint::LeadingWildcard => "leading_wildcard",
            Lint::UnindexedFilter => "unindexed_filter",
            Lint::UnindexedJoin => "unindexed_join",
            Lint::LargeOffset => "large_offset",
            Lint::SelectWithoutLimit => "select_without_limit",
            Lint::FloatEquality => "float_equality",
            Lint::FloatMoney => "float_money",
            Lint::DistinctAfterJoin => "distinct_after_join",
            Lint::OrderByInSubquery => "order_by_in_subquery",
            Lint::CountNullable => "count_nullable",
            Lint::Tautology => "tautology",
            Lint::Contradiction => "contradiction",
            Lint::LikeParam => "like_param",
            Lint::UselessDefault => "useless_default",
            Lint::UselessNullCheck => "useless_null_check",
            Lint::UselessOuterJoin => "useless_outer_join",
            Lint::UnusedJoin => "unused_join",
            Lint::UnusedLetColumn => "unused_let_column",
            Lint::InexactDecimal => "inexact_decimal",
            Lint::AsciiCaseMapping => "ascii_case_mapping",
            Lint::PlaintextSecret => "plaintext_secret",
            Lint::UpdatePk => "update_pk",
            Lint::CrossJoin => "cross_join",
            Lint::DropInScript => "drop_in_script",
            Lint::DeleteWithoutReturningInTx => "delete_without_returning_in_tx",
            Lint::RawSql => "raw_sql",
            Lint::UnusedAlias => "unused_alias",
            Lint::UnusedLet => "unused_let",
            Lint::UnusedParam => "unused_param",
            Lint::UnusedType => "unused_type",
            Lint::UnusedDb => "unused_db",
            Lint::UnusedFn => "unused_fn",
            Lint::Impact => "impact",
            Lint::ShadowedBinding => "shadowed_binding",
            Lint::ShadowedBuiltin => "shadowed_builtin",
            Lint::UnenforcedTypes => "unenforced_types",
            Lint::MagicNumber => "magic_number",
            Lint::MissingDoc => "missing_doc",
            Lint::LongChain => "long_chain",
            Lint::MixedLogic => "mixed_logic",
            Lint::UnusedParens => "unused_parens",
            Lint::SelfAssignment => "self_assignment",
            Lint::RedundantQuery => "redundant_query",
            Lint::ImplicitOrder => "implicit_order",
        }
    }

    /// What the lint fires on (docs/SPEC.md §13.3), for `yqlc explain <lint>`.
    pub fn description(self) -> &'static str {
        match self {
            Lint::NonSargable => "a function or expression on an indexed column in `where` (`.Name.lower() == x`), which prevents the index from being used",
            Lint::LeadingWildcard => "LIKE patterns starting with `%`, including `.contains()` / `.ends_with()`, which cannot use an index",
            Lint::UnindexedFilter => "`where` on a column with no index",
            Lint::UnindexedJoin => "a join key with no index on either side",
            Lint::LargeOffset => "`.offset(n)` with a literal n > 1000; keyset pagination (`.where(.Id > last)`) is faster",
            Lint::SelectWithoutLimit => "an `.all_rows()` select without `.limit` on a large table",
            Lint::FloatEquality => "`==` / `!=` on `f64` values, which are rarely exactly equal; compare with a tolerance or use `Decimal`",
            Lint::FloatMoney => "`f64` columns or casts named like `price`, `amount`, `total`, `cost` or `balance`; use `Decimal`",
            Lint::DistinctAfterJoin => "`.distinct()` on a joined query, which often hides a wrong join",
            Lint::OrderByInSubquery => "`order_by` without `limit` in a subquery or `let`, where the ordering is ignored",
            Lint::CountNullable => "`count(.x)` on a nullable column, which silently skips NULLs; use `count()` to count rows",
            Lint::Tautology => "a condition that is always true, like `.TrackId == .TrackId`",
            Lint::Contradiction => "a condition that is always false (e.g. `.x > 5 && .x < 3`), so the statement matches no rows",
            Lint::LikeParam => "`.like(param)`, where the caller controls the wildcards",
            Lint::UselessDefault => "`x ?? d` where `x` is never NULL",
            Lint::UselessNullCheck => "`.is_null()` / `.is_some()` on a value that is never NULL",
            Lint::UselessOuterJoin => "an outer join that keeps no row without a match: a NOT NULL foreign key guarantees one, or a filter drops the others",
            Lint::UnusedJoin => "a joined table that nothing reads outside its join condition",
            Lint::UnusedLetColumn => "a column of a `let` that no statement reads",
            Lint::InexactDecimal => "`Decimal` arithmetic involving a column on SQLite, which computes it in floating point (0.1 + 0.2 = 0.30000000000000004); constant arithmetic is computed exactly by yqlc",
            Lint::AsciiCaseMapping => "`.lower()` / `.upper()` on SQLite, which only change ASCII letters (`\"É\".lower()` stays `É`)",
            Lint::PlaintextSecret => "writing a literal or parameter into a column named like `password`, `secret`, `token` or `api_key`; store a hash instead",
            Lint::UpdatePk => "an `update` that sets a primary key column",
            Lint::CrossJoin => "any `cross_join`, which multiplies the row counts of both sides; allow it with a reason",
            Lint::DropInScript => "`drop` / `drop_column` / `truncate` outside a `tx {}` block",
            Lint::DeleteWithoutReturningInTx => "a `delete` inside `tx {}` without `.returning`, so nothing records what was removed",
            Lint::RawSql => "any `raw<T>(...)`, which the compiler cannot check",
            Lint::UnusedAlias => "an alias that is never used",
            Lint::UnusedLet => "a `let` that is never used",
            Lint::UnusedParam => "a fn parameter that is never used",
            Lint::UnusedType => "a `type` declaration that is never used",
            Lint::UnusedDb => "a database directive that no statement uses",
            Lint::UnusedFn => "a template fn (one that is not fired) that is never called",
            Lint::Impact => "a statement whose row-impact count is above a `#warn` / `#deny` threshold",
            Lint::ShadowedBinding => "an alias, let or parameter that shadows another name in scope",
            Lint::ShadowedBuiltin => "an fn named like a built-in function (`days`, `round`, `count` …): every call by that name then runs the fn instead",
            Lint::UnenforcedTypes => "(pedantic) a read of a column whose type, format or length nothing in the database enforces; it is checked at run time. `#allow(unenforced_types, \"<why>\")` turns those checks off for trusted data",
            Lint::MagicNumber => "numeric literals other than 0 and 1 in `where`; name them with an `alias`",
            Lint::MissingDoc => "an exported fn without a `---` doc comment",
            Lint::LongChain => "a method chain longer than 8 calls; split it with `let` or `alias`",
            Lint::MixedLogic => "`&&` and `||` mixed without parentheses",
            Lint::UnusedParens => "parentheses that group nothing: around a whole argument, value or condition, around a single name, column or literal, or doubled",
            Lint::SelfAssignment => "an update that sets a column to itself (`{ Name: .Name }`), which changes nothing",
            Lint::RedundantQuery => "a condition repeated in the same filter, or a statement of the script repeated with nothing written in between, so it does the same again",
            Lint::ImplicitOrder => "`.limit` / `.first` without `.order_by`, so the result is nondeterministic",
        }
    }

    pub fn from_name(s: &str) -> Option<Lint> {
        ALL_LINTS.iter().copied().find(|l| l.name() == s)
    }

    /// The level under `--strict` / `#strict;` (docs/SPEC.md §14.3): the pedantic lints are on,
    /// and the lints that point at wrong results, slow queries or unsafe data handling are errors
    /// that `--allow-warnings` does not relax. `#allow` / `#warn` attributes still decide.
    pub fn strict_level(self) -> Level {
        match self {
            Lint::NonSargable
            | Lint::LeadingWildcard
            | Lint::UnindexedFilter
            | Lint::UnindexedJoin
            | Lint::LargeOffset
            | Lint::SelectWithoutLimit
            | Lint::ImplicitOrder
            | Lint::FloatEquality
            | Lint::FloatMoney
            | Lint::DistinctAfterJoin
            | Lint::OrderByInSubquery
            | Lint::CountNullable
            | Lint::Tautology
            | Lint::Contradiction
            | Lint::LikeParam
            | Lint::UselessOuterJoin
            | Lint::UnusedJoin
            | Lint::InexactDecimal
            | Lint::AsciiCaseMapping
            | Lint::UpdatePk
            | Lint::DropInScript
            | Lint::DeleteWithoutReturningInTx
            | Lint::RawSql
            | Lint::SelfAssignment
            | Lint::RedundantQuery => Level::Deny,
            l => match l.default_level() {
                Level::Pedantic => Level::Warn,
                other => other,
            },
        }
    }

    pub fn default_level(self) -> Level {
        match self {
            Lint::PlaintextSecret | Lint::CrossJoin | Lint::ShadowedBuiltin => Level::Deny,
            Lint::MagicNumber | Lint::MissingDoc | Lint::LongChain | Lint::MixedLogic | Lint::ImplicitOrder | Lint::UnenforcedTypes => Level::Pedantic,
            _ => Level::Warn,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Error(&'static str),
    Lint(Lint),
    /// A named check that is not a lint, e.g. `impact`.
    Named(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: Code,
    pub message: String,
    pub labels: Vec<Label>,
    pub notes: Vec<String>,
    pub helps: Vec<Help>,
    /// Index of the top-level item that produced this diagnostic (for item-scoped lint attributes).
    pub item: Option<usize>,
}

impl Diagnostic {
    /// Moves every position by `by` bytes (for a file placed after others in one source).
    pub fn shift(&mut self, by: usize) {
        for l in &mut self.labels {
            l.span = l.span.start + by..l.span.end + by;
        }
        for h in &mut self.helps {
            if let Some(s) = &mut h.suggestion {
                s.span = s.span.start + by..s.span.end + by;
            }
        }
    }

    pub fn error(code: &'static str, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, code: Code::Error(code), message: message.into(), labels: Vec::new(), notes: Vec::new(), helps: Vec::new(), item: None }
    }

    /// A diagnostic for a named check that is not a lint (e.g. `impact`), at a given severity.
    pub fn named(severity: Severity, name: &'static str, message: impl Into<String>) -> Self {
        Self { severity, code: Code::Named(name), message: message.into(), labels: Vec::new(), notes: Vec::new(), helps: Vec::new(), item: None }
    }

    pub fn lint(lint: Lint, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, code: Code::Lint(lint), message: message.into(), labels: Vec::new(), notes: Vec::new(), helps: Vec::new(), item: None }
    }

    pub fn primary(mut self, span: Span, msg: impl Into<String>) -> Self {
        self.labels.push(Label { span, msg: msg.into(), primary: true });
        self
    }

    pub fn secondary(mut self, span: Span, msg: impl Into<String>) -> Self {
        self.labels.push(Label { span, msg: msg.into(), primary: false });
        self
    }

    pub fn note(mut self, msg: impl Into<String>) -> Self {
        self.notes.push(msg.into());
        self
    }

    pub fn help(mut self, msg: impl Into<String>) -> Self {
        self.helps.push(Help { msg: msg.into(), suggestion: None });
        self
    }

    pub fn suggest(mut self, msg: impl Into<String>, span: Span, replacement: impl Into<String>, applicability: Applicability) -> Self {
        self.helps.push(Help { msg: msg.into(), suggestion: Some(Suggestion { span, replacement: replacement.into(), applicability }) });
        self
    }

    pub fn primary_span(&self) -> Option<Span> {
        self.labels.iter().find(|l| l.primary).or(self.labels.first()).map(|l| l.span.clone())
    }

    pub fn code_str(&self) -> String {
        match self.code {
            Code::Error(c) => c.to_string(),
            Code::Lint(l) => l.name().to_string(),
            Code::Named(n) => n.to_string(),
        }
    }
}

/// Maps byte offsets to 1-based line/column numbers.
pub struct SourceMap<'a> {
    pub name: &'a str,
    pub src: &'a str,
    line_starts: Vec<usize>,
    /// Files imported with `use`, appended after the main file: (start offset, name).
    files: Vec<(usize, String)>,
}

impl<'a> SourceMap<'a> {
    pub fn new(name: &'a str, src: &'a str) -> Self {
        // a byte order mark is not part of the first line's text (the lexer skips it too)
        let mut line_starts = vec![if src.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 }];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        Self { name, src, line_starts, files: Vec::new() }
    }

    /// Marks `src[start..]` (up to the next file) as the text of another file.
    pub fn add_file(&mut self, start: usize, name: &str) {
        self.files.push((start, name.to_string()));
    }

    /// The file containing `offset`: its name and the index of its first line.
    pub fn file_at(&self, offset: usize) -> (&str, usize) {
        match self.files.iter().rev().find(|(s, _)| *s <= offset) {
            Some((s, n)) => (n.as_str(), self.line_index(*s)),
            None => (self.name, 0),
        }
    }

    /// The 1-based number of a 0-based line within its own file.
    pub fn line_number(&self, line: usize) -> usize {
        line - self.file_at(self.line_starts[line]).1 + 1
    }

    /// 0-based line index containing `offset`.
    pub fn line_index(&self, offset: usize) -> usize {
        match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        }
    }

    /// Text of a 0-based line without its trailing newline.
    pub fn line_text(&self, line: usize) -> &'a str {
        let start = self.line_starts[line];
        let end = self.line_starts.get(line + 1).copied().unwrap_or(self.src.len());
        self.src[start..end].trim_end_matches(['\n', '\r'])
    }

    /// 1-based (line, column) where the column counts characters.
    pub fn line_col(&self, offset: usize) -> (usize, usize) {
        let offset = offset.min(self.src.len());
        let line = self.line_index(offset);
        let start = self.line_starts[line];
        (self.line_number(line), self.src[start..offset.max(start)].chars().count() + 1)
    }

    fn col0(&self, line: usize, offset: usize) -> usize {
        let start = self.line_starts[line];
        let text = self.line_text(line);
        let rel = offset.saturating_sub(start).min(text.len());
        display_width(&text[..rel])
    }
}

/// Width of a source prefix as rendered (tabs expand to 4 columns).
fn char_width(c: char) -> usize {
    use unicode_width::UnicodeWidthChar;
    match c {
        '\t' => 4,
        c if c.is_control() => 1,
        c => c.width().unwrap_or(0),
    }
}

/// Width of a source prefix as rendered: tabs expand to 4 columns and wide (e.g. CJK)
/// characters take 2, so carets line up.
fn display_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// Text that is safe to print on a terminal: tabs become spaces and control characters (which
/// could be terminal escape sequences from the source or a database) become U+FFFD.
fn printable(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\t' => out.push_str("    "),
            '\n' => out.push('\n'),
            c if c.is_control() => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

struct Style {
    on: bool,
}

impl Style {
    fn paint(&self, code: &str, s: &str) -> String {
        if self.on { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
    }
}

/// Renders a diagnostic in rustc style (see docs/SPEC.md §14.1).
pub fn render(d: &Diagnostic, sm: &SourceMap, color: bool) -> String {
    let st = Style { on: color };
    let mut out = String::new();
    let (word, wcolor) = match d.severity {
        Severity::Error => ("error", "1;31"),
        Severity::Warning => ("warning", "1;33"),
        Severity::Info => ("info", "1;36"),
    };
    let head = format!("{word}[{}]", d.code_str());
    let _ = writeln!(out, "{}{}", st.paint(wcolor, &head), st.paint("1", &format!(": {}", printable(&d.message))));

    // Lines that need to be shown, and the gutter width.
    let mut lines: Vec<usize> = d.labels.iter().map(|l| sm.line_index(l.span.start.min(sm.src.len()))).collect();
    for h in &d.helps {
        if let Some(s) = &h.suggestion {
            lines.push(sm.line_index(s.span.start.min(sm.src.len())));
        }
    }
    let max_line = lines.iter().map(|l| sm.line_number(*l)).max().unwrap_or(1);
    let gw = max_line.to_string().len();
    let pad = " ".repeat(gw);
    let bar = st.paint("1;34", "|");

    if let Some(p) = d.primary_span() {
        let (l, c) = sm.line_col(p.start);
        let _ = writeln!(out, "{pad}{} {}:{l}:{c}", st.paint("1;34", "-->"), sm.file_at(p.start).0);
    }
    if !d.labels.is_empty() {
        let _ = writeln!(out, "{pad} {bar}");
        let mut shown: Vec<usize> = d.labels.iter().map(|l| sm.line_index(l.span.start.min(sm.src.len()))).collect();
        // the lines of the primary label's file first, then those of other files
        let main_file = d.primary_span().map(|p| sm.file_at(p.start).0);
        shown.sort_by_key(|l| (Some(sm.file_at(sm.line_starts[*l]).0) != main_file, *l));
        shown.dedup();
        let mut prev: Option<usize> = None;
        // labels in another file than the one named by `-->` get their own `:::` header
        let mut file = d.primary_span().map(|p| sm.file_at(p.start).0);
        for &line in &shown {
            let here = sm.file_at(sm.line_starts[line]).0;
            if file != Some(here) {
                let first = d.labels.iter().filter(|l| sm.line_index(l.span.start.min(sm.src.len())) == line).map(|l| l.span.start).min().unwrap_or(sm.line_starts[line]);
                let (l, c) = sm.line_col(first);
                let _ = writeln!(out, "{pad}{} {here}:{l}:{c}", st.paint("1;34", ":::"));
                file = Some(here);
                prev = None;
            }
            if let Some(p) = prev
                && line > p + 1 {
                    let _ = writeln!(out, "{}", st.paint("1;34", "..."));
                }
            prev = Some(line);
            let text = sm.line_text(line);
            let _ = writeln!(out, "{} {bar} {}", st.paint("1;34", &format!("{:>gw$}", sm.line_number(line))), printable(text));
            // Primary labels first, then secondary, each on its own underline row.
            let mut on_line: Vec<&Label> = d.labels.iter().filter(|l| sm.line_index(l.span.start.min(sm.src.len())) == line).collect();
            on_line.sort_by_key(|l| (!l.primary, l.span.start));
            for l in on_line {
                let start = sm.col0(line, l.span.start);
                let end_off = l.span.end.min(sm.line_starts.get(line + 1).copied().unwrap_or(sm.src.len()));
                let end = sm.col0(line, end_off).max(start + 1);
                let (ch, col) = if l.primary { ('^', wcolor) } else { ('-', "1;34") };
                let marks = ch.to_string().repeat(end - start);
                let msg = if l.msg.is_empty() { String::new() } else { format!(" {}", printable(&l.msg)) };
                let _ = writeln!(out, "{pad} {bar} {}{}", " ".repeat(start), st.paint(col, &format!("{marks}{msg}")));
            }
        }
    }
    let has_tail = !d.notes.is_empty() || !d.helps.is_empty();
    if has_tail && !d.labels.is_empty() {
        let _ = writeln!(out, "{pad} {bar}");
    }
    for n in &d.notes {
        let _ = writeln!(out, "{pad} {} {}: {}", st.paint("1;34", "="), st.paint("1", "note"), printable(n));
    }
    for h in &d.helps {
        match &h.suggestion {
            Some(s) => {
                let _ = writeln!(out, "{pad} {} {}: {}", st.paint("1;34", "="), st.paint("1", "help"), printable(&h.msg));
                render_suggestion(&mut out, s, sm, &st, gw);
            }
            None => {
                let _ = writeln!(out, "{pad} {} {}: {}", st.paint("1;34", "="), st.paint("1", "help"), printable(&h.msg));
            }
        }
    }
    out
}

/// Shows the line with the suggestion applied, marking inserted text with `+` and removed text with `-`.
fn render_suggestion(out: &mut String, s: &Suggestion, sm: &SourceMap, st: &Style, gw: usize) {
    let start = s.span.start.min(sm.src.len());
    let end = s.span.end.min(sm.src.len());
    let line = sm.line_index(start);
    let line_start = sm.line_starts[line];
    let text = sm.line_text(line);
    let line_end = line_start + text.len();
    if end > line_end || s.replacement.contains('\n') {
        // Multi-line edits are shown as plain replacement text.
        let _ = writeln!(out, "{} {} {}", " ".repeat(gw), st.paint("1;34", "|"), printable(&s.replacement));
        return;
    }
    let new_line = format!("{}{}{}", &text[..start - line_start], s.replacement, &text[end - line_start..]);
    let bar = st.paint("1;34", "|");
    let pad = " ".repeat(gw);
    let _ = writeln!(out, "{pad} {bar}");
    let _ = writeln!(out, "{} {bar} {}", st.paint("1;34", &format!("{:>gw$}", sm.line_number(line))), printable(&new_line));
    let col = display_width(&text[..start - line_start]);
    if s.replacement.is_empty() {
        let removed = display_width(&text[start - line_start..end - line_start]).max(1);
        let _ = writeln!(out, "{pad} {bar} {}{}", " ".repeat(col), st.paint("1;31", &"-".repeat(removed)));
    }
    else {
        // `+` marks pure insertions, `~` marks text that replaces something
        let mark = if start == end { "+" } else { "~" };
        let added = display_width(&s.replacement).max(1);
        let _ = writeln!(out, "{pad} {bar} {}{}", " ".repeat(col), st.paint("1;32", &mark.repeat(added)));
    }
}

/// Edit distance where a swap of two adjacent characters counts as one edit (optimal string
/// alignment), used for did-you-mean suggestions.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// Best did-you-mean candidate: an exact case-insensitive match wins, otherwise the closest name
/// within a third of the length.
pub fn did_you_mean<'a, I: IntoIterator<Item = &'a str>>(name: &str, candidates: I) -> Option<&'a str> {
    let lower = name.to_lowercase();
    let mut best: Option<(usize, &'a str)> = None;
    for c in candidates {
        if c.to_lowercase() == lower {
            return Some(c);
        }
        let d = edit_distance(&lower, &c.to_lowercase());
        // very short names only get case-insensitive suggestions
        let limit = name.chars().count().max(c.chars().count()) / 3;
        if d <= limit && best.is_none_or(|(bd, bc)| d < bd || (d == bd && c < bc)) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_is_one_based_and_counts_chars() {
        let sm = SourceMap::new("t.yql", "ab\ncé x");
        assert_eq!(sm.line_col(0), (1, 1));
        assert_eq!(sm.line_col(3), (2, 1));
        // 'x' is after "cé " which is 4 bytes but 3 chars
        assert_eq!(sm.line_col(7), (2, 4));
    }

    #[test]
    fn renders_rustc_style() {
        let src = "DB.Users.delete()!;\n";
        let sm = SourceMap::new("app.yql", src);
        let d = Diagnostic::error("E0304", "delete without a filter needs .all_rows()")
            .primary(0..17, "this deletes every row")
            .note("a note")
            .suggest("say so:", 8..8, ".all_rows()", Applicability::MachineApplicable);
        let r = render(&d, &sm, false);
        let expected = "error[E0304]: delete without a filter needs .all_rows()
 --> app.yql:1:1
  |
1 | DB.Users.delete()!;
  | ^^^^^^^^^^^^^^^^^ this deletes every row
  |
  = note: a note
  = help: say so:
  |
1 | DB.Users.all_rows().delete()!;
  |         +++++++++++
";
        assert_eq!(r, expected);
    }

    #[test]
    fn renders_wide_chars_bom_and_control_chars() {
        let src = "\u{feff}x = \"日本\x1b[31m\" + y\n";
        let sm = SourceMap::new("t.yql", src);
        let y = src.find('y').unwrap();
        assert_eq!(sm.line_col(y), (1, 17));
        let d = Diagnostic::error("E0001", "m\x1b").primary(y..y + 1, "here");
        let r = render(&d, &sm, false);
        assert!(!r.contains('\x1b'), "{r}");
        assert!(!r.contains('\u{feff}'));
        // the caret sits under `y`, counting the wide characters as two columns
        let line = r.lines().find(|l| l.contains("x = ")).unwrap();
        let caret = r.lines().find(|l| l.contains('^')).unwrap();
        assert_eq!(caret.find('^').unwrap(), line.find('y').map(|b| line[..b].chars().map(super::char_width).sum::<usize>()).unwrap());
    }

    #[test]
    fn did_you_mean_prefers_case_match() {
        assert_eq!(did_you_mean("trackid", ["TrackId", "Name"]), Some("TrackId"));
        assert_eq!(did_you_mean("Nmae", ["TrackId", "Name"]), Some("Name"));
        assert_eq!(did_you_mean("zzzz", ["TrackId", "Name"]), None);
        assert_eq!(did_you_mean("é", ["a", "b"]), None);
        assert_eq!(did_you_mean("A", ["a", "b"]), Some("a"));
    }

    #[test]
    fn lint_names_round_trip() {
        for l in ALL_LINTS {
            assert_eq!(Lint::from_name(l.name()), Some(*l));
        }
    }
}
