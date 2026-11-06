//! Compiles every YQL example in docs/BOOK.md, like rustdoc's doctests.
//!
//! - a ```` ```yql ```` block must compile without any diagnostic;
//! - a ```` ```yql error=E0304 ```` block must report that code (error or lint name).
//!
//! Blocks without their own `#Music = …` directive get one for the Chinook database.
use std::path::PathBuf;
use yqlc::{FsLoader, Options, compile, render_human};

struct Example {
    line: usize,
    expect: Option<String>,
    code: String,
}

fn examples() -> Vec<Example> {
    let book = include_str!("../docs/BOOK.md");
    let mut out = Vec::new();
    let mut lines = book.lines().enumerate();
    while let Some((n, line)) = lines.next() {
        let Some(info) = line.strip_prefix("```yql") else { continue };
        let expect = info.trim().strip_prefix("error=").map(str::to_string);
        let mut code = String::new();
        for (_, l) in lines.by_ref() {
            if l.starts_with("```") {
                break;
            }
            code.push_str(l);
            code.push('\n');
        }
        out.push(Example { line: n + 1, expect, code });
    }
    out
}

#[test]
fn book_examples_compile() {
    let db = concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite");
    let all = examples();
    assert!(all.len() > 30, "found only {} examples", all.len());
    let mut failures = Vec::new();
    for ex in &all {
        let src = if ex.code.lines().any(|l| l.starts_with("#Music =")) { ex.code.clone() } else { {
            // the book's convention (see "Conventions"), unless the block is about that lint
            let allow = if ex.code.contains("unchecked_date_format") || ex.expect.as_deref() == Some("unchecked_date_format") { "" } else { "#allow(unchecked_date_format, \"Chinook dates are canonical\");\n" };
            format!("#Music = sqlite(\"{db}\");\n{allow}{}", ex.code)
        } };
        let c = compile(&src, "book.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
        // `info` diagnostics (row-impact counts) are informational and never fail the build
        let codes: Vec<String> = c.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect();
        let ok = match &ex.expect {
            None => codes.is_empty(),
            Some(code) => codes.contains(code),
        };
        if !ok {
            failures.push(format!("docs/BOOK.md:{} expected {:?}, got {codes:?}\n{}", ex.line, ex.expect, render_human(&c, "book.yql", &src, false, false)));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
