//! Milestone 9: the last gaps of the SQLite dialect. `let rec` inside fn bodies, named arguments
//! in fn calls, methods of values on a query used as a value, ordering by output columns, and
//! real messages where "not supported yet" used to be.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::PathBuf;
use yqlc::{Compiled, FsLoader, Options, compile};

const CHINOOK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite");

fn comp(body: &str, opt: u8) -> Compiled {
    let src = format!("#M = sqlite(\"{CHINOOK}\"); #allow(unenforced_types, \"Chinook matches its types\");\n{body}\n");
    compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { opt_level: opt, ..Options::default() })
}

fn codes(body: &str) -> Vec<String> {
    comp(body, 1).diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect()
}

fn has(body: &str, code: &str) {
    let got = codes(body);
    assert!(got.iter().any(|c| c == code), "expected {code} for:\n{body}\ngot {got:?}");
}

/// Rows of the last statement, which must be the same at every optimizer level.
fn rows(body: &str, params: &[Value]) -> Vec<Vec<Value>> {
    let conn = Connection::open(CHINOOK).unwrap();
    let mut all: Vec<Vec<Vec<Value>>> = Vec::new();
    for opt in 0..=2 {
        let c = comp(body, opt);
        assert!(c.diags.iter().all(|d| d.severity == yqlc::diag::Severity::Info), "{}", yqlc::render_human(&c, "t.yql", body, false, false));
        let sql: String = c.outputs[0].sql.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n");
        let sql = sql.trim().trim_end_matches(';').rsplit(";\n").next().unwrap().trim().to_string();
        let mut st = conn.prepare(&sql).unwrap_or_else(|e| panic!("{e}\n{sql}"));
        let n = st.column_count();
        all.push(st.query_map(rusqlite::params_from_iter(params), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap_or_else(|e| panic!("{e}\n{sql}")));
    }
    assert_eq!(all[0], all[1], "-O0 and -O1 differ: {body}");
    assert_eq!(all[1], all[2], "-O1 and -O2 differ: {body}");
    all.pop().unwrap()
}

fn ints(rows: &[Vec<Value>]) -> Vec<i64> {
    rows.iter().map(|r| if let Value::Integer(i) = r[0] { i } else { panic!("{r:?}") }).collect()
}

fn texts(rows: &[Vec<Value>]) -> Vec<String> {
    rows.iter().map(|r| if let Value::Text(s) = &r[0] { s.clone() } else { panic!("{r:?}") }).collect()
}

const REPORTS: &str = "--- Everyone below a manager.
fn reports(boss: i64) {
  let rec under = M.Employee.where(.EmployeeId == boss).select(.EmployeeId, .LastName, 0 as depth)
    .union_all(M.Employee.all_rows().join(under, (e, u) => (e.ReportsTo ?? 0) == u.EmployeeId).select((e, u) => (e.EmployeeId, e.LastName, u.depth + 1 as depth)));
  under.where(.depth > 0).order_by(.depth, .EmployeeId).select(.LastName, .depth)!
}";

#[test]
fn let_rec_inside_fns() {
    // Adams (1) manages Edwards (2) and Mitchell (6); Edwards manages 3, 4, 5; Mitchell 7, 8
    assert_eq!(texts(&rows(REPORTS, &[Value::Integer(2)])), ["Peacock", "Park", "Johnson"]);
    assert_eq!(rows(REPORTS, &[Value::Integer(1)]).len(), 7);
    let c = comp(REPORTS, 1);
    assert!(c.outputs[0].sql.contains("WITH RECURSIVE \"reports.under\" AS ("), "{}", c.outputs[0].sql);
    // in a template: each call gets its own recursive CTE
    let chain = "fn chain(q: Query<M.Employee>) {
  let rec up = q.select(.EmployeeId, .ReportsTo)
    .union_all(M.Employee.all_rows().join(up, (e, u) => e.EmployeeId == (u.ReportsTo ?? 0)).select((e, u) => (e.EmployeeId, e.ReportsTo)));
  up.all_rows().select(.EmployeeId)
}
chain(M.Employee.where(.EmployeeId == 8)).union(chain(M.Employee.where(.EmployeeId == 3))).order_by(.EmployeeId)!;";
    assert_eq!(ints(&rows(chain, &[])), [1, 2, 3, 6, 8]);
    assert!(comp(chain, 0).outputs[0].sql.contains("\"chain.up#2\""));
}

#[test]
fn let_rec_inside_fns_errors() {
    let f = |rec: &str| format!("--- x\nfn f(boss: i64) {{\n  let rec r = {rec};\n  r.all_rows().select(.EmployeeId)!\n}}");
    let base = "M.Employee.where(.EmployeeId == boss).select(.EmployeeId)";
    // not `base.union_all(step)`
    has(&f(base), "E0342");
    // the step does not read the `let rec`, or reads it in a subquery
    has(&f(&format!("{base}.union_all(M.Employee.where(.EmployeeId > 5).select(.EmployeeId))")), "E0342");
    has(&f(&format!("{base}.union_all(M.Employee.where(e => r.where(x => x.EmployeeId == (e.ReportsTo ?? 0)).exists()).select(.EmployeeId))")), "E0342");
    // the step's columns must fit the base's
    has(&f(&format!("{base}.union_all(M.Employee.all_rows().join(r, (e, x) => (e.ReportsTo ?? 0) == x.EmployeeId).select((e, x) => e.LastName))")), "E0301");
    has(&f(&format!("{base}.union_all(M.Employee.all_rows().join(r, (e, x) => (e.ReportsTo ?? 0) == x.EmployeeId).select((e, x) => (e.EmployeeId, e.LastName)))")), "E0342");
    // the step cannot aggregate
    has(&f(&format!("{base}.union_all(M.Employee.all_rows().join(r, (e, x) => (e.ReportsTo ?? 0) == x.EmployeeId).select((e, x) => max(e.EmployeeId) as EmployeeId))")), "E0342");
    // computed once per statement: it cannot read the caller's row
    has(
        "fn boss_of(id: i64) {\n  let rec up = M.Employee.where(.EmployeeId == id).select(.EmployeeId, .ReportsTo).union_all(M.Employee.all_rows().join(up, (e, u) => e.EmployeeId == (u.ReportsTo ?? 0)).select((e, u) => (e.EmployeeId, e.ReportsTo)));\n  up.where(.ReportsTo.is_null()).select(.EmployeeId).first()\n}\nM.Employee.all_rows().select(e => (e.LastName, boss_of(e.EmployeeId) ?? 0 as top))!;",
        "E0356",
    );
    // a failed `let rec` is reported once
    assert_eq!(codes(&f(base)), ["E0342"]);
}

#[test]
fn the_recursive_join_is_not_an_unused_join() {
    // only the join condition reads `up`: that is the recursion
    let top = "let rec up = M.Employee.where(.EmployeeId == 8).select(.EmployeeId, .ReportsTo).union_all(M.Employee.all_rows().join(up, (e, u) => e.EmployeeId == (u.ReportsTo ?? 0)).select((e, u) => (e.EmployeeId, e.ReportsTo)));\nup.all_rows().order_by(.EmployeeId).select(.EmployeeId)!;";
    assert_eq!(ints(&rows(top, &[])), [1, 6, 8]);
}

const BETWEEN: &str = "fn between_ids(q: Query<M.Track>, lo: i64, hi: i64) = q.where(.TrackId >= lo && .TrackId <= hi);";

#[test]
fn named_arguments_in_fn_calls() {
    let run = |call: &str| ints(&rows(&format!("{BETWEEN}\n{call}.order_by(.TrackId).select(.TrackId)!;"), &[]));
    assert_eq!(run("between_ids(M.Track, 2, 4)"), [2, 3, 4]);
    assert_eq!(run("between_ids(M.Track, hi: 4, lo: 2)"), [2, 3, 4]);
    assert_eq!(run("between_ids(q: M.Track, lo: 5, hi: 5)"), [5]);
    assert_eq!(run("between_ids(M.Track, 7, hi: 8)"), [7, 8]);
    // a parameter used as a named argument's value keeps working inside other fns
    let nested = format!("{BETWEEN}\nfn first_n(n: i64) = between_ids(M.Track, hi: n, lo: 1);\nfirst_n(n: 3).order_by(.TrackId).select(.TrackId)!;");
    assert_eq!(ints(&rows(&nested, &[])), [1, 2, 3]);
}

#[test]
fn named_argument_errors() {
    let call = |c: &str| format!("{BETWEEN}\n{c}.select(.TrackId)!;");
    for c in [
        "between_ids(M.Track, lo: 1, 2)",    // positional after named
        "between_ids(M.Track, 1, low: 2)",   // unknown name
        "between_ids(M.Track, 1, lo: 2)",    // given twice
        "between_ids(M.Track, hi: 2)",       // one missing
        "between_ids(M.Track, 1, 2, hi: 3)", // given twice
    ] {
        assert_eq!(codes(&call(c)), ["E0308"], "{c}");
    }
    // the unknown name gets a suggestion, the missing one is named
    let c = comp(&call("between_ids(M.Track, 1, low: 2)"), 1);
    assert!(c.diags[0].helps.iter().any(|h| h.msg.contains("did you mean `lo`")), "{:?}", c.diags[0]);
    let c = comp(&call("between_ids(M.Track, hi: 2)"), 1);
    assert!(c.diags[0].notes.iter().any(|n| n == "missing: `lo`"), "{:?}", c.diags[0]);
    // names are for calls of fns and `.over(...)` only
    has("M.Track.where(cond: .TrackId == 1).select(.Name)!;", "E0308");
    has("M.Track.where(.TrackId == abs(x: 1)).select(.Name)!;", "E0308");
    has("M.Track.where(.TrackId == 1).select(raw<i64>(sql: \"1\") as one)!;", "E0308");
    assert_eq!(codes("M.Track.where(.TrackId < 4).select(.TrackId, row_number().over(order_by: .TrackId) as rn)!;"), Vec::<String>::new());
}

#[test]
fn methods_of_values_on_a_query() {
    // albums 1-3 all have a track over five minutes
    let some = "M.Album.where(a => a.AlbumId < 4 && M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId && t.Milliseconds > 300000).order_by(.TrackId).select(.Name).first().is_some()).order_by(.AlbumId).select(.AlbumId)!;";
    assert_eq!(ints(&rows(some, &[])), [1, 2, 3]);
    let null = "M.Album.where(a => a.AlbumId < 4 && M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId && t.Milliseconds > 400000).order_by(.TrackId).select(.Name).first().is_null() == false).order_by(.AlbumId).select(.AlbumId)!;";
    assert_eq!(ints(&rows(null, &[])), Vec::<i64>::new());
    // an aggregate without grouping is one row, and `count()` is never NULL
    let len = "M.Album.where(.AlbumId == 1).select(a => (M.Artist.where(.ArtistId == a.ArtistId).select(.Name).first() ?? \"\").len() as n)!;";
    assert_eq!(ints(&rows(len, &[])), [5]);
    // the rules of a query used as a value apply: at most one row, one column
    has("M.Album.where(a => M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).select(.Name).is_some()).select(.AlbumId)!;", "E0355");
    has("M.Album.where(a => M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).select(.Name, .TrackId).first().is_some()).select(.AlbumId)!;", "E0344");
    // a query method stays a query method
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(.Name).first()!;"), Vec::<String>::new());
}

#[test]
fn order_by_can_name_output_columns() {
    let secs = "M.Track.where(.TrackId < 6).select(.Name, .Milliseconds // 1000 as secs).order_by(.secs.desc(), .Name)!;";
    assert_eq!(texts(&rows(secs, &[])), ["Princess of the Dawn", "For Those About To Rock (We Salute You)", "Balls to the Wall", "Restless and Wild", "Fast As a Shark"]);
    let grouped = "M.Track.where(.TrackId < 50).group_by(.AlbumId).select(.AlbumId, count() as n).order_by(.n.desc(), .AlbumId).limit(2)!;";
    assert_eq!(ints(&rows(grouped, &[])), [5, 6]);
    // over several tables a bare name can only be an output column
    let joined = "M.Track.join(M.Album).where(.Track.TrackId < 4).select(.Track.Name, .Album.Title as album).order_by(.album, .Name)!;";
    assert_eq!(texts(&rows(joined, &[])), ["Balls to the Wall", "For Those About To Rock (We Salute You)", "Fast As a Shark"]);
    // so a template that returns a record over a join is ordered by the record's fields
    let rec = "type Line = { Name: String<200>, Title: String<160> };\nfn lines(a: i64) -> Query<Line> = M.Track.join(M.Album).where(.Album.ArtistId == a).select(.Track.Name, .Album.Title);\nlines(1).order_by(.Title, .Name).limit(2)!;";
    assert_eq!(texts(&rows(rec, &[])), ["Breaking The Rules", "C.O.D."]);
    // a name that is both a table column and a different output column is ambiguous: the reader
    // of the result sees the output, the table's column is something else
    has("M.Track.where(.TrackId < 4).select(.Name, 0 - .TrackId as TrackId).order_by(.TrackId)!;", "E0324");
    has("type R = { Name: String<200>, Bytes: i64 };\nfn f() -> Query<R> = M.Track.where(.TrackId < 6).select(.Name, .Milliseconds as Bytes);\nf().order_by(.Bytes)!;", "E0324");
    // the same column selected under its own name is not
    let same = "M.Track.where(.TrackId < 4).select(.Name, .TrackId).order_by(.TrackId.desc())!;";
    assert_eq!(texts(&rows(same, &[])), ["Fast As a Shark", "Balls to the Wall", "For Those About To Rock (We Salute You)"]);
    // ordering before the `.select` means the table's column
    let before = "M.Track.where(.TrackId < 4).order_by(.TrackId.desc()).select(.Name, 0 - .TrackId as TrackId)!;";
    assert_eq!(texts(&rows(before, &[])), ["Fast As a Shark", "Balls to the Wall", "For Those About To Rock (We Salute You)"]);
    // after grouping, a table column that is not a key cannot be meant
    let agg = "M.Track.where(.TrackId < 50).group_by(.AlbumId).select(.AlbumId, count() as Milliseconds).order_by(.Milliseconds.desc(), .AlbumId).limit(2)!;";
    assert_eq!(ints(&rows(agg, &[])), [5, 6]);
    // a name that is neither is still an error, and ambiguity over tables still is
    has("M.Track.where(.TrackId < 4).select(.Name).order_by(.nope)!;", "E0202");
    has("M.Track.join(M.Album).where(.Track.TrackId < 4).select(.Track.Name).order_by(.Title)!;", "E0323");
}

#[test]
fn only_the_other_dialects_are_not_supported() {
    // mistakes that used to say "not supported yet" get a real message
    for (src, code) in [("#strict on;", "E0101"), ("tx { M.Track.where(.TrackId == 1).delete()!; }", "E0101"), ("create table X { id: i64 @pk }!;", "E0101"), ("rec x = 1;", "E0101")] {
        has(src, code);
        assert!(!codes(src).contains(&"E0110".to_string()), "{src}");
    }
    let c = comp("#pedantik;", 1);
    assert!(c.diags.iter().any(|d| d.helps.iter().any(|h| h.msg.contains("did you mean `#pedantic`"))), "{:?}", c.diags);
    has("M.Track.where(.TrackId == 1).select(raw(\"1\") as one)!;", "E0357");
    // the designed dialects are what remains
    let src = "#P = postgres(\"host=x\");\n";
    let c = compile(src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert_eq!(c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>(), ["E0110"]);
}

#[test]
fn a_local_let_cannot_capture_the_callers_row() {
    // `id` is a column of the caller's `Employee` row; the `let` reads `Employee` too. The value
    // must not turn into a column of the `let`'s own table (every row would get the same count).
    let body = "fn f(id: i64) {\n  let x = M.Employee.where((.ReportsTo ?? 0) == id).select(.EmployeeId);\n  x.all_rows().select(count() as n)\n}\nM.Employee.all_rows().select(e => (e.LastName, f(e.EmployeeId) as n))!;";
    assert_eq!(codes(body), ["E0356"]);
    // with an alias instead, the query is substituted per row and is correct
    let ok = "fn f(id: i64) {\n  alias x = M.Employee.where((.ReportsTo ?? 0) == id);\n  x.select(count() as n)\n}\nM.Employee.where(.EmployeeId < 3).order_by(.EmployeeId).select(e => (f(e.EmployeeId) as n, e.LastName))!;";
    assert_eq!(ints(&rows(ok, &[])), [2, 3]);
}

#[test]
fn a_local_let_rec_works_under_a_row() {
    // nothing in the recursive query depends on the caller's row: 8 reports to 6, 6 to 1
    let body = "fn r(k: i64) {
  let rec up = M.Employee.where(.EmployeeId == 8).select(.EmployeeId, .ReportsTo)
    .union_all(M.Employee.all_rows().join(up, (e, u) => e.EmployeeId == (u.ReportsTo ?? 0)).select((e, u) => (e.EmployeeId, e.ReportsTo)));
  up.where(.EmployeeId == k).select(count() as n)
}
M.Employee.all_rows().order_by(.EmployeeId).select(e => (r(e.EmployeeId) as n, e.EmployeeId))!;";
    assert_eq!(ints(&rows(body, &[])), [1, 0, 0, 0, 0, 1, 0, 1]);
    // a step that reads the caller's row is a correlated `let`, and says so
    let corr = "fn r(k: i64) {
  let rec up = M.Employee.where(.EmployeeId == 8).select(.EmployeeId, .ReportsTo)
    .union_all(M.Employee.join(up, (e, u) => e.EmployeeId == (u.ReportsTo ?? 0)).where((e, u) => e.EmployeeId != k).select((e, u) => (e.EmployeeId, e.ReportsTo)));
  up.all_rows().select(count() as n)
}
M.Employee.all_rows().order_by(.EmployeeId).select(e => (r(e.EmployeeId) as n, e.EmployeeId))!;";
    assert_eq!(codes(corr), ["E0356"]);
}

// ----- `yqlc fix` and the lints of milestone 8 ---------------------------------------------------

/// Applies machine-applicable fixes until nothing changes, like `yqlc fix`.
fn fixed(body: &str) -> String {
    let mut body = body.to_string();
    for _ in 0..10 {
        let prefix = format!("#M = sqlite(\"{CHINOOK}\"); #allow(unenforced_types, \"Chinook matches its types\");\n");
        let src = format!("{prefix}{body}\n");
        let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
        let (new, applied) = yqlc::fix::apply(&src, &c.diags);
        if applied.is_empty() {
            break;
        }
        body = new[prefix.len()..].trim_end().to_string();
    }
    body
}

/// The replacement a diagnostic of `code` suggests, and whether `yqlc fix` would apply it.
fn suggestion(body: &str, code: &str) -> (String, bool) {
    let c = comp(body, 1);
    let d = c.diags.iter().find(|d| d.code_str() == code).unwrap_or_else(|| panic!("no {code} for {body}: {:?}", c.diags));
    let s = d.helps.iter().find_map(|h| h.suggestion.as_ref()).unwrap_or_else(|| panic!("{code} has no suggestion"));
    (s.replacement.clone(), s.applicability == yqlc::diag::Applicability::MachineApplicable)
}

#[test]
fn fixes_that_keep_the_meaning_are_applied() {
    // parentheses around what already binds tighter
    assert_eq!(
        fixed("#pedantic;\n#allow(magic_number, \"t\")\nM.Track.where(.TrackId > 2 && .TrackId < 9 || .TrackId == 20 && .Milliseconds > 0).select(.Name)!;"),
        "#pedantic;\n#allow(magic_number, \"t\")\nM.Track.where((.TrackId > 2 && .TrackId < 9) || (.TrackId == 20 && .Milliseconds > 0)).select(.Name)!;"
    );
    // an ordering that SQL does not keep
    assert_eq!(
        fixed("let l = M.Track.where(.TrackId < 9).order_by(.Name).select(.TrackId, .Name);\nl.all_rows().order_by(.TrackId).select(.Name, .TrackId)!;"),
        "let l = M.Track.where(.TrackId < 9).select(.TrackId, .Name);\nl.all_rows().order_by(.TrackId).select(.Name, .TrackId)!;"
    );
}

#[test]
fn fixes_that_may_change_the_meaning_are_only_offered() {
    // the columns become non-nullable, and the rows are the same only while the foreign key holds
    let outer = "M.InvoiceLine.left_join(M.Invoice).where(.InvoiceLine.InvoiceLineId < 3).select(.InvoiceLine.InvoiceLineId, .Invoice.Total ?? 0d as total)!;";
    assert_eq!(suggestion(outer, "useless_outer_join"), ("join".to_string(), false));
    assert_eq!(fixed(outer), outer);
    let filtered = "M.Album.left_join(M.Track).where((.Track.TrackId ?? 0) == 5).select(.Album.Title)!;";
    assert_eq!(suggestion(filtered, "useless_outer_join"), ("join".to_string(), false));
    // removing a join can change which rows come back
    let unused = "M.Track.join(M.Album).where(.Track.TrackId < 3).select(.Track.Name)!;";
    assert_eq!(suggestion(unused, "unused_join"), (String::new(), false));
    assert_eq!(fixed(unused), unused);
    // a column's type is the schema's decision
    assert_eq!(suggestion("M.create table Prices { id: i64 @pk, unit_price: f64 }!;", "float_money"), ("Decimal".to_string(), false));
}
