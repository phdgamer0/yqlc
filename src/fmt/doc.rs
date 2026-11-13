//! A small pretty printer (in the style of Wadler's and Prettier's): a document of text, line
//! breaks and groups. A group is printed on one line when it fits in the width, and otherwise
//! with every one of its own line breaks taken.
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone)]
pub enum Doc {
    Text(String),
    /// A space, or a line break when the group breaks.
    Line,
    /// Nothing, or a line break when the group breaks.
    Soft,
    /// A line break, always (none if the line is still empty). Every group around it breaks.
    Hard,
    /// A line break and one empty line (kept from the source between statements).
    Blank,
    /// Text printed only when the group breaks (a trailing comma).
    IfBreak(String),
    Group { items: Vec<Doc>, hard: bool },
    /// The items, indented one level more after each line break.
    Nest(Vec<Doc>),
    /// Like `Nest`, but only when the enclosing group breaks (a chain: its last block is indented
    /// from the line it starts on).
    BreakNest(Vec<Doc>),
    /// The end of a group that may span lines without breaking the group (a block at the end of
    /// a chain): its line breaks do not count, and its own groups decide for themselves.
    Tail(Box<Doc>),
    Concat(Vec<Doc>),
}

pub fn text(s: impl Into<String>) -> Doc {
    Doc::Text(s.into())
}

pub fn group(items: Vec<Doc>) -> Doc {
    let hard = items.iter().any(has_hard);
    Doc::Group { items, hard }
}

pub fn nest(items: Vec<Doc>) -> Doc {
    Doc::Nest(items)
}

pub fn concat(items: Vec<Doc>) -> Doc {
    Doc::Concat(items)
}

fn has_hard(d: &Doc) -> bool {
    match d {
        Doc::Hard | Doc::Blank => true,
        Doc::Group { hard, .. } => *hard,
        Doc::Nest(items) | Doc::BreakNest(items) | Doc::Concat(items) => items.iter().any(has_hard),
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Flat,
    Break,
}

/// Prints `doc` in `width` columns, indenting by `indent` spaces per level.
pub fn print(doc: &Doc, width: usize, indent: usize) -> String {
    let mut out = String::new();
    // the line is empty so far: indentation is written before its first text
    let mut at_start = true;
    let mut pending_indent = 0usize;
    let mut blank_written = false;
    let mut pos = 0usize;
    let mut stack: Vec<(usize, Mode, &Doc)> = vec![(0, Mode::Break, doc)];
    while let Some((ind, mode, d)) = stack.pop() {
        let shown = match d {
            Doc::Text(s) => Some(s),
            Doc::IfBreak(s) if mode == Mode::Break => Some(s),
            _ => None,
        };
        if let Some(s) = shown {
            if s.is_empty() {
                continue;
            }
            if at_start {
                out.push_str(&" ".repeat(pending_indent));
                pos = pending_indent;
                at_start = false;
                blank_written = false;
            }
            out.push_str(s);
            pos += s.width();
            continue;
        }
        match d {
            Doc::Text(_) | Doc::IfBreak(_) => {}
            Doc::Line | Doc::Soft if mode == Mode::Flat => {
                if matches!(d, Doc::Line) && !at_start {
                    out.push(' ');
                    pos += 1;
                }
            }
            Doc::Line | Doc::Soft | Doc::Hard => {
                if !at_start {
                    newline(&mut out);
                    at_start = true;
                }
                pending_indent = ind;
                pos = ind;
            }
            Doc::Blank => {
                if !at_start {
                    newline(&mut out);
                    at_start = true;
                }
                // one empty line, never two, and none at the very start
                if !blank_written && !out.is_empty() {
                    out.push('\n');
                    blank_written = true;
                }
                pending_indent = ind;
                pos = ind;
            }
            Doc::Group { items, hard } => {
                let m = if mode == Mode::Flat {
                    Mode::Flat
                }
                else if *hard {
                    Mode::Break
                }
                else {
                    let start = if at_start { pending_indent } else { pos };
                    if fits(items, &stack, width.saturating_sub(start) as isize) { Mode::Flat } else { Mode::Break }
                };
                for it in items.iter().rev() {
                    stack.push((ind, m, it));
                }
            }
            Doc::Nest(items) => {
                for it in items.iter().rev() {
                    stack.push((ind + indent, mode, it));
                }
            }
            Doc::BreakNest(items) => {
                let i = if mode == Mode::Break { ind + indent } else { ind };
                for it in items.iter().rev() {
                    stack.push((i, mode, it));
                }
            }
            Doc::Tail(d) => stack.push((ind, Mode::Break, d)),
            Doc::Concat(items) => {
                for it in items.iter().rev() {
                    stack.push((ind, mode, it));
                }
            }
        }
    }
    // no trailing spaces on any line
    let mut clean: String = out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    if !clean.is_empty() {
        clean.push('\n');
    }
    clean
}

fn newline(out: &mut String) {
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('\n');
}

/// Whether `items`, flat, and what follows them up to the next possible line break, fit in
/// `left` columns.
fn fits(items: &[Doc], rest: &[(usize, Mode, &Doc)], mut left: isize) -> bool {
    let mut work: Vec<(Mode, &Doc)> = items.iter().rev().map(|d| (Mode::Flat, d)).collect();
    let mut rest_i = rest.len();
    loop {
        let Some((mode, d)) = work.pop() else {
            // continue with what comes after the group, in its own mode
            if rest_i == 0 {
                return true;
            }
            rest_i -= 1;
            let (_, m, d) = rest[rest_i];
            work.push((m, d));
            continue;
        };
        match d {
            Doc::Text(s) => {
                left -= s.width() as isize;
                if left < 0 {
                    return false;
                }
            }
            Doc::IfBreak(s) => {
                if mode == Mode::Break {
                    left -= s.width() as isize;
                }
            }
            Doc::Line if mode == Mode::Flat => left -= 1,
            Doc::Soft if mode == Mode::Flat => {}
            Doc::Line | Doc::Soft | Doc::Hard | Doc::Blank => return true,
            Doc::Group { items, hard } => {
                // a group after this one breaks if it must
                let m = if mode == Mode::Break && *hard { Mode::Break } else { mode };
                work.extend(items.iter().rev().map(|d| (m, d)));
            }
            Doc::Nest(items) | Doc::BreakNest(items) | Doc::Concat(items) => work.extend(items.iter().rev().map(|d| (mode, d))),
            // what follows the start of a tail is on another line
            Doc::Tail(d) => work.push((Mode::Break, d)),
        }
        if left < 0 {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_break_only_when_they_do_not_fit() {
        let call = |n: usize| group(vec![text("f("), nest(vec![Doc::Soft, text("a".repeat(n)), text(","), Doc::Line, text("b"), Doc::IfBreak(",".into())]), Doc::Soft, text(")")]);
        assert_eq!(print(&call(3), 20, 4), "f(aaa, b)\n");
        assert_eq!(print(&call(30), 20, 4), "f(\n    aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa,\n    b,\n)\n");
        // a hard line breaks every group around it, and blank lines are never doubled
        let d = concat(vec![group(vec![text("x"), Doc::Line, text("-- c"), Doc::Hard, text("y")]), Doc::Blank, Doc::Blank, text("z")]);
        assert_eq!(print(&d, 80, 4), "x\n-- c\ny\n\nz\n");
    }
}
