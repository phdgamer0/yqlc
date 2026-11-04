//! `yqlc fix`: applies the machine-applicable suggestions of a compile to the source text.
use crate::diag::{Applicability, Diagnostic, Span};

/// One applied suggestion: where it was (in the text it was applied to) and its help message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub span: Span,
    pub msg: String,
}

/// Applies the first machine-applicable suggestion of every diagnostic. Suggestions that overlap
/// an earlier one (or insert at the same place) are left for the next round, after a re-check.
pub fn apply(src: &str, diags: &[Diagnostic]) -> (String, Vec<Applied>) {
    let mut edits: Vec<(Span, &str, &str)> = diags
        .iter()
        .filter_map(|d| d.helps.iter().find_map(|h| h.suggestion.as_ref().filter(|s| s.applicability == Applicability::MachineApplicable).map(|s| (s.span.clone(), s.replacement.as_str(), h.msg.as_str()))))
        .filter(|(sp, _, _)| sp.start <= sp.end && sp.end <= src.len() && src.is_char_boundary(sp.start) && src.is_char_boundary(sp.end))
        .collect();
    edits.sort_by_key(|(sp, _, _)| (sp.start, sp.end));
    let mut chosen: Vec<(Span, &str, &str)> = Vec::new();
    for e in edits {
        if let Some((last, _, _)) = chosen.last()
            && (e.0.start < last.end || e.0.start == last.start)
        {
            continue;
        }
        chosen.push(e);
    }
    let mut out = String::with_capacity(src.len());
    let mut applied = Vec::new();
    let mut at = 0;
    for (sp, rep, msg) in chosen {
        out.push_str(&src[at..sp.start]);
        out.push_str(rep);
        at = sp.end;
        applied.push(Applied { span: sp, msg: msg.to_string() });
    }
    out.push_str(&src[at..]);
    (out, applied)
}

/// A line diff of two texts (`-` / `+` lines with line numbers of the old text), for `--dry-run`.
pub fn diff(old: &str, new: &str) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..].iter().rev().zip(b[pre..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (a_mid, b_mid) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    // longest common subsequence of the changed middle part
    let (n, m) = (a_mid.len(), b_mid.len());
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a_mid[i] == b_mid[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let mut out = String::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a_mid[i] == b_mid[j] {
            i += 1;
            j += 1;
        }
        else if i < n && (j == m || lcs[i + 1][j] >= lcs[i][j + 1]) {
            out.push_str(&format!("{:>5} - {}\n", pre + i + 1, a_mid[i]));
            i += 1;
        }
        else {
            out.push_str(&format!("{:>5} + {}\n", "", b_mid[j]));
            j += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::Diagnostic;

    fn d(span: Span, rep: &str, app: Applicability) -> Diagnostic {
        Diagnostic::error("E0101", "x").primary(span.clone(), "x").suggest("fix", span, rep, app)
    }

    #[test]
    fn applies_non_overlapping_machine_fixes() {
        let src = "abc def ghi";
        let diags = [d(4..7, "DEF", Applicability::MachineApplicable), d(0..3, "ABC", Applicability::MachineApplicable), d(8..11, "GHI", Applicability::MaybeIncorrect), d(5..6, "!", Applicability::MachineApplicable)];
        let (out, applied) = apply(src, &diags);
        assert_eq!(out, "ABC DEF ghi");
        assert_eq!(applied.len(), 2);
    }

    #[test]
    fn same_point_inserts_are_applied_once() {
        let diags = [d(1..1, ";", Applicability::MachineApplicable), d(1..1, ";", Applicability::MachineApplicable)];
        assert_eq!(apply("ab", &diags).0, "a;b");
    }

    #[test]
    fn diff_shows_changed_lines() {
        assert_eq!(diff("a\nb\nc\n", "a\nB\nc\n"), "    2 - b\n      + B\n");
        assert_eq!(diff("a\n", "a\n"), "");
    }
}
