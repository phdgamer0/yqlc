//! Milestone 4: `if` / `match`, subqueries (`.in(query)`, `.exists()`), set operations, and
//! `let` / `let rec` (CTEs). Results are compared with hand-written SQL on Chinook.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::PathBuf;
use yqlc::{Compiled, FsLoader, Options, compile};

fn chinook() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite").to_string()
}

fn comp(body: &str, opt: u8) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\"); #allow(unused_join, \"not what these tests are about\"); #allow(unused_let_column, \"not what these tests are about\"); #allow(useless_outer_join, \"not what these tests are about\");\n#allow(unenforced_types, \"Chinook's data is trusted in these tests\");\n{body}\n", chinook());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { opt_level: opt, ..Options::default() });
    (c, src)
}

fn codes(body: &str) -> Vec<String> {
    comp(body, 1).0.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect()
}

fn query(sql: &str) -> Vec<Vec<Value>> {
    let conn = Connection::open(chinook()).unwrap();
    let mut st = conn.prepare(sql).unwrap_or_else(|e| panic!("bad SQL: {e}\n{sql}"));
    let n = st.column_count();
    st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Runs the last statement of `body` at every optimizer level; all must agree.
fn run(body: &str) -> Vec<Vec<Value>> {
    let mut results = Vec::new();
    for opt in [0, 1, 2] {
        let (c, src) = comp(body, opt);
        let bad: Vec<_> = c.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).collect();
        assert!(bad.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
        let sql = c.outputs[0].sql.lines().rfind(|l| !l.starts_with("--") && !l.is_empty()).unwrap().to_string();
        results.push(query(&sql));
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[1], results[2]);
    results.pop().unwrap()
}

// ----- if / match ----------------------------------------------------------------------------

#[test]
fn if_expressions() {
    let got = run("M.Track.where(.TrackId < 20).order_by(.TrackId).select(.TrackId, if .Milliseconds > 300000 { \"long\" } else if .Milliseconds > 200000 { \"mid\" } else { \"short\" } as len)!;");
    let want = query("SELECT TrackId, CASE WHEN Milliseconds > 300000 THEN 'long' WHEN Milliseconds > 200000 THEN 'mid' ELSE 'short' END FROM Track WHERE TrackId < 20 ORDER BY TrackId");
    assert_eq!(got, want);
}

#[test]
fn match_expressions() {
    let got = run("M.Track.where(.TrackId < 30).order_by(.TrackId).select(.TrackId, match .MediaTypeId { 1 => \"MPEG\", 2 => \"AAC\", _ => \"Other\" } as kind)!;");
    let want = query("SELECT TrackId, CASE MediaTypeId WHEN 1 THEN 'MPEG' WHEN 2 THEN 'AAC' ELSE 'Other' END FROM Track WHERE TrackId < 30 ORDER BY TrackId");
    assert_eq!(got, want);
    // `true` and `false` cover a bool, so no `_` is needed
    assert!(codes("M.Track.where(.TrackId == 1).select(match .Milliseconds > 1 { true => 1, false => 0 } as x)!;").is_empty());
}

#[test]
fn branch_types() {
    // `null` takes the type of the other branches and makes the result nullable
    assert_eq!(codes("M.Track.where(.TrackId == 1).select((if .Milliseconds > 1 { .Name } else { null }).len() as n)!;"), ["E0302"]);
    assert!(codes("M.Track.where(.TrackId == 1).select(((if .Milliseconds > 1 { .Name } else { null }) ?? \"\").len() as n)!;").is_empty());
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(if .Milliseconds > 1 { 1 } else { \"x\" } as v)!;"), ["E0301"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(if .Milliseconds > 1 { null } else { null } as v)!;"), ["E0302"]);
    // string lengths: the longest branch wins
    assert!(codes("M.Genre.insert({ GenreId: 77, Name: if true { \"ab\" } else { \"abc\" } })!;").is_empty());
}

#[test]
fn if_and_match_rules() {
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(if .Milliseconds > 1 { 1 } as v)!;"), ["E0101"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(if .Composer.len() > 1 { 1 } else { 0 } as v)!;"), ["E0302"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(match .MediaTypeId { 1 => \"a\" } as v)!;"), ["E0340"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(match .MediaTypeId { 1 => \"a\", 1 => \"b\", _ => \"c\" } as v)!;"), ["E0339"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(match .MediaTypeId { _ => \"a\", 1 => \"b\" } as v)!;"), ["E0339"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(match .MediaTypeId { .GenreId ?? 0 => \"a\", _ => \"b\" } as v)!;"), ["E0312"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(match .GenreId { 1 => \"a\", _ => \"b\" } as v)!;"), ["E0302"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(match .MediaTypeId { \"1\" => \"a\", _ => \"b\" } as v)!;"), ["E0301"]);
}

// ----- subqueries ----------------------------------------------------------------------------

#[test]
fn correlated_exists() {
    let got = run("M.Album.where(a => M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId && t.Milliseconds > 600000).exists()).order_by(.AlbumId).select(.Title)!;");
    let want = query("SELECT Title FROM Album a WHERE EXISTS (SELECT 1 FROM Track t WHERE t.AlbumId = a.AlbumId AND t.Milliseconds > 600000) ORDER BY AlbumId");
    assert_eq!(got, want);
    assert!(!got.is_empty());
}

#[test]
fn same_table_in_a_subquery_gets_its_own_alias() {
    // tracks longer than every other track of their album
    let got = run("M.Track.where(t => !M.Track.where(u => (u.AlbumId ?? 0) == (t.AlbumId ?? 0) && u.Milliseconds > t.Milliseconds).exists()).order_by(.TrackId).select(.TrackId)!;");
    let want = query("SELECT TrackId FROM Track t WHERE NOT EXISTS (SELECT 1 FROM Track u WHERE COALESCE(u.AlbumId, 0) = COALESCE(t.AlbumId, 0) AND u.Milliseconds > t.Milliseconds) ORDER BY TrackId");
    assert_eq!(got, want);
}

#[test]
fn in_subquery() {
    let got = run("M.Track.where(.GenreId.is_some() && (.GenreId ?? 0).in(M.Genre.where((.Name ?? \"\") == \"Jazz\").select(.GenreId))).order_by(.TrackId).select(.TrackId)!;");
    let want = query("SELECT TrackId FROM Track WHERE GenreId IN (SELECT GenreId FROM Genre WHERE Name = 'Jazz') ORDER BY TrackId");
    assert_eq!(got, want);
    assert!(!got.is_empty());
}

#[test]
fn not_in_with_nullable_values_is_not_a_trap() {
    // In SQL, `x NOT IN (… NULL …)` is never true. YQL ignores NULLs in the subquery, so `!x.in(q)`
    // means "x is none of the values".
    let got = run("M.Genre.where(!.GenreId.in(M.Track.where(.TrackId < 100).select(.GenreId))).order_by(.GenreId).select(.GenreId)!;");
    let want = query("SELECT GenreId FROM Genre WHERE GenreId NOT IN (SELECT GenreId FROM Track WHERE TrackId < 100 AND GenreId IS NOT NULL) ORDER BY GenreId");
    assert_eq!(got, want);
    assert!(!got.is_empty());
}

#[test]
fn subquery_rules() {
    assert_eq!(codes("M.Track.where(.TrackId.in(M.Album.where(.ArtistId == 1).select(.AlbumId, .Title))).select(.Name)!;"), ["E0344"]);
    assert_eq!(codes("M.Track.where(.TrackId.in(M.Album.where(.ArtistId == 1).select(.Title))).select(.Name)!;"), ["E0301"]);
    // subqueries follow the same safety rules
    assert_eq!(codes("M.Track.where(.TrackId.in(M.Album.select(.AlbumId))).select(.Name)!;"), ["E0304"]);
    // an exists that does not depend on the row filters nothing per row
    assert_eq!(codes("M.Track.where(M.Album.where(.ArtistId == 1).exists()).select(.Name)!;"), ["E0320"]);
    // alias bodies cannot see the lambda parameters of the query that uses them
    assert_eq!(codes("alias long_album = M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).exists();\nM.Album.where(a => long_album).select(.Title)!;"), ["E0203"]);
}

// ----- set operations ------------------------------------------------------------------------

#[test]
fn set_operations() {
    let got = run("M.Genre.where(.GenreId < 4).select(.Name).union(M.MediaType.where(.MediaTypeId < 3).select(.Name)).order_by(.Name)!;");
    assert_eq!(got, query("SELECT Name FROM Genre WHERE GenreId < 4 UNION SELECT Name FROM MediaType WHERE MediaTypeId < 3 ORDER BY Name"));
    let got = run("M.Track.where(.TrackId < 10).select(.AlbumId).union_all(M.Track.where(.TrackId < 5).select(.AlbumId)).order_by(.AlbumId).limit(5)!;");
    assert_eq!(got, query("SELECT AlbumId FROM Track WHERE TrackId < 10 UNION ALL SELECT AlbumId FROM Track WHERE TrackId < 5 ORDER BY AlbumId LIMIT 5"));
    let got = run("M.Track.where(.TrackId < 100).select(.GenreId).except(M.Track.where(.TrackId < 10).select(.GenreId)).order_by(.GenreId)!;");
    assert_eq!(got, query("SELECT GenreId FROM Track WHERE TrackId < 100 EXCEPT SELECT GenreId FROM Track WHERE TrackId < 10 ORDER BY GenreId"));
    let got = run("M.Track.where(.TrackId < 100).select(.GenreId).intersect(M.Track.where(.TrackId > 50).select(.GenreId)).order_by(.GenreId)!;");
    assert_eq!(got, query("SELECT GenreId FROM Track WHERE TrackId < 100 INTERSECT SELECT GenreId FROM Track WHERE TrackId > 50 ORDER BY GenreId"));
}

#[test]
fn set_operation_rules() {
    assert_eq!(codes("M.Genre.where(.GenreId < 4).select(.Name, .GenreId).union(M.MediaType.where(.MediaTypeId < 3).select(.Name)).order_by(.Name)!;"), ["E0301"]);
    assert_eq!(codes("M.Genre.where(.GenreId < 4).select(.GenreId).union(M.MediaType.where(.MediaTypeId < 3).select(.Name))!;"), ["E0301"]);
    assert_eq!(codes("M.Genre.where(.GenreId < 4).select(.Name).limit(2).union(M.MediaType.where(.MediaTypeId < 3).select(.Name))!;"), ["E0310"]);
    assert_eq!(codes("M.Genre.where(.GenreId < 4).select(.Name).union(M.MediaType.where(.MediaTypeId < 3).select(.Name).order_by(.Name))!;"), ["E0310"]);
    assert_eq!(codes("M.Genre.where(.GenreId < 4).select(.Name).union(M.MediaType.where(.MediaTypeId < 3).select(.Name)).where(.Name == \"x\")!;"), ["E0332"]);
    assert_eq!(codes("M.Genre.where(.GenreId < 4).select(.Name).union(M.MediaType.where(.MediaTypeId < 3).select(.Name).union(M.Genre.where(.GenreId == 9).select(.Name)))!;"), ["E0343"]);
    // each side follows the safety rules
    assert_eq!(codes("M.Genre.select(.Name).union(M.MediaType.where(.MediaTypeId < 3).select(.Name))!;"), ["E0304"]);
    // nullability and lengths are combined
    let (c, _) = comp("--- x\nfn f() -> String<120>? = M.Genre.where(.GenreId < 4).select(.Name).union(M.MediaType.where(.MediaTypeId < 3).select(.Name))!;", 1);
    assert!(c.diags.is_empty(), "{:?}", c.diags);
}

// ----- let -----------------------------------------------------------------------------------

#[test]
fn let_is_a_cte() {
    let got = run("let long = M.Track.where(.Milliseconds > 600000);\nlong.all_rows().order_by(.TrackId).select(.Name)!;");
    assert_eq!(got, query("SELECT Name FROM Track WHERE Milliseconds > 600000 ORDER BY TrackId"));
    let body = "let long = M.Track.where(.Milliseconds > 600000).select(.TrackId, .Name);\nlong.where(.TrackId > 100).select(.Name)!;";
    let (c, _) = comp(body, 0);
    assert!(c.outputs[0].sql.contains("WITH \"long\" AS"), "{}", c.outputs[0].sql);
    // read once: -O1 merges it into the query
    let (c, _) = comp(body, 1);
    assert!(c.outputs[0].sql.contains("WHERE (\"Track\".\"Milliseconds\" > 600000) AND (\"Track\".\"TrackId\" > 100)"), "{}", c.outputs[0].sql);
}

#[test]
fn lets_can_build_on_each_other_and_be_joined() {
    let got = run("let long = M.Track.where(.Milliseconds > 600000).select(.TrackId, .AlbumId);\nlet albums = long.all_rows().group_by(.AlbumId).select(.AlbumId, count() as n);\nalbums.all_rows().join(M.Album, (x, a) => x.AlbumId == a.AlbumId).order_by(.albums.n.desc(), .Album.Title).select(.Album.Title, .albums.n)!;");
    let want = query("SELECT a.Title, x.n FROM (SELECT AlbumId, count(*) n FROM Track WHERE Milliseconds > 600000 GROUP BY AlbumId) x JOIN Album a ON x.AlbumId = a.AlbumId ORDER BY x.n DESC, a.Title");
    assert_eq!(got, want);
}

#[test]
fn recursive_let() {
    let got = run("let rec chain = M.Employee.where(.ReportsTo.is_null()).select(.EmployeeId, 0 as depth)\n  .union_all(M.Employee.all_rows().join(chain, (e, c) => e.ReportsTo == c.EmployeeId).select((e, c) => (e.EmployeeId, c.depth + 1 as depth)));\nchain.all_rows().order_by(.EmployeeId).all_cols()!;");
    let want = query("WITH RECURSIVE c(id, d) AS (SELECT EmployeeId, 0 FROM Employee WHERE ReportsTo IS NULL UNION ALL SELECT e.EmployeeId, c.d + 1 FROM Employee e JOIN c ON e.ReportsTo = c.id) SELECT id, d FROM c ORDER BY id");
    assert_eq!(got, want);
    assert_eq!(got.len(), 8);
}

#[test]
fn let_rules() {
    assert_eq!(codes("let all = M.Track;\nall.all_rows().select(.Name)!;"), ["E0304"]);
    assert_eq!(codes("let Track = M.Track.where(.TrackId < 5);\nTrack.all_rows().select(.Name)!;"), ["E0341"]);
    assert_eq!(codes("let x = M.Track.where(.TrackId < 5);\nM.Genre.where(.GenreId == 1).select(.Name)!;"), ["unused_let"]);
    assert_eq!(codes("x.all_rows().select(.Name)!;\nlet x = M.Track.where(.TrackId < 5);"), ["E0203"]);
    assert_eq!(codes("let x = M.Track.where(.TrackId < 5);\nx.where(.TrackId == 1).delete()!;"), ["E0336"]);
    assert_eq!(codes("let x = .TrackId > 1;\nM.Genre.where(.GenreId == 1).select(.Name)!;"), ["E0312"]);
    assert_eq!(codes("let x = M.Track.where(.TrackId < 5).delete();"), ["E0312"]);
    assert_eq!(codes("let x = M.Track.where(.TrackId < 5)!;"), ["E0102"]);
    // a failed `let` does not cause follow-on errors where it is used
    assert_eq!(codes("let x = M.Track;\nx.all_rows().select(.Name)!;"), ["E0304"]);
    // recursion rules
    assert_eq!(codes("let rec c = M.Employee.where(.ReportsTo.is_null()).select(.EmployeeId);\nc.all_rows().all_cols()!;"), ["E0342"]);
    assert_eq!(codes("let rec c = M.Employee.where(.ReportsTo.is_null()).select(.EmployeeId).union_all(M.Employee.where(.EmployeeId == 1).select(.EmployeeId));\nc.all_rows().all_cols()!;"), ["E0342"]);
    assert_eq!(
        codes("let rec c = M.Employee.where(.ReportsTo.is_null()).select(.EmployeeId).union_all(M.Employee.all_rows().join(c, (e, x) => e.ReportsTo == x.EmployeeId).select((e, x) => (e.EmployeeId, 1 as extra)));\nc.all_rows().all_cols()!;"),
        ["E0342"]
    );
}

#[test]
fn writes_can_filter_through_lets() {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m4_w_{}.sqlite", std::process::id()));
    std::fs::copy(chinook(), &p).unwrap();
    let src = format!("#M = sqlite(\"{}\");\nlet old = M.InvoiceLine.where(.InvoiceLineId < 5).select(.InvoiceLineId);\nM.InvoiceLine.where(.InvoiceLineId.in(old.all_rows().select(.InvoiceLineId))).delete()!;\n", p.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    let info: Vec<_> = c.diags.iter().filter(|d| d.code_str() == "impact").map(|d| d.message.clone()).collect();
    assert_eq!(info, vec!["this delete affects 4 rows of `InvoiceLine`".to_string()], "{:?}", c.diags);
    let sql: String = c.outputs[0].sql.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n");
    let conn = Connection::open(&p).unwrap();
    conn.execute_batch(&sql).unwrap();
    let n: i64 = conn.query_row("SELECT count(*) FROM InvoiceLine WHERE InvoiceLineId < 5", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
}

// ----- findings of the milestone-4 review ----------------------------------------------------

#[test]
fn self_referencing_let_is_an_error_not_a_silent_drop() {
    let (c, _) = comp("let n = M.Genre.where(.GenreId == 1 && n.where(.i > 0).exists()).select(1 as i);\nn.all_rows().all_cols()!;", 1);
    assert!(c.errors() > 0, "{:?}", c.diags);
    assert!(c.outputs.is_empty());
    let (c, _) = comp("let n = n.where(.i > 1).select(1 as i);\nn.all_rows().all_cols()!;", 1);
    assert!(c.errors() > 0, "{:?}", c.diags);
}

#[test]
fn subqueries_cannot_cross_databases() {
    let other = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m4_other_{}.sqlite", std::process::id()));
    std::fs::copy(chinook(), &other).unwrap();
    for body in [
        "let x = M.Track.where(.TrackId < 10).select(.TrackId);\nN.Track.where(.TrackId.in(x.all_rows().select(.TrackId))).select(.Name)!;",
        "N.Album.where(a => M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).exists()).select(.Title)!;",
    ] {
        let src = format!("#M = sqlite(\"{}\");\n#N = sqlite(\"{}\");\n{body}\n", chinook(), other.display());
        let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
        assert!(c.diags.iter().any(|d| d.code_str() == "E0204"), "{body}: {:?}", c.diags);
    }
}

#[test]
fn exists_over_set_operations_and_aggregates_keeps_its_meaning() {
    let got = run("M.Album.where(a => a.AlbumId < 3 && M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).select(.Name).except(M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId + 1).select(.Name)).exists()).select(.Title)!;");
    assert_eq!(got.len(), 2);
    let got = run("M.Album.where(a => a.AlbumId < 3 && M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId && t.Milliseconds > 100000000).select(count() as n).exists()).select(.Title)!;");
    assert_eq!(got.len(), 2, "a one-row aggregate always exists");
    // no projection needed, even over a join or a group
    assert!(codes("M.Artist.where(r => r.ArtistId < 4 && M.Album.join(M.Track, (a, t) => a.AlbumId == (t.AlbumId ?? 0)).where((a, t) => a.ArtistId == r.ArtistId).exists()).select(.Name)!;").is_empty());
    assert!(codes("M.Album.where(a => M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).group_by(.GenreId).where(count() > 5).exists()).select(.Title)!;").is_empty());
}

#[test]
fn grouping_applies_inside_correlated_subqueries() {
    assert_eq!(codes("M.Track.all_rows().group_by(.AlbumId).select(t => (t.AlbumId, M.Genre.where(g => g.GenreId == (t.GenreId ?? 0)).exists() as e))!;"), ["E0307"]);
    assert_eq!(codes("M.Track.all_rows().group_by(.AlbumId).where(t => M.Genre.where(g => g.GenreId == t.TrackId).exists()).select(.AlbumId)!;"), ["E0307"]);
    assert!(codes("M.Track.all_rows().group_by(.AlbumId).select(t => (t.AlbumId, M.Album.where(a => (t.AlbumId ?? 0) == a.AlbumId).exists() as e))!;").is_empty());
}

#[test]
fn recursive_step_reads_itself_directly() {
    assert_eq!(codes("let rec c = M.Employee.where(.ReportsTo.is_null()).select(.EmployeeId)\n  .union_all(M.Employee.where(e => (e.ReportsTo ?? 0).in(c.all_rows().select(.EmployeeId))).select(.EmployeeId));\nc.all_rows().all_cols()!;"), ["E0342"]);
}

#[test]
fn set_operation_ordering_is_by_output_columns() {
    assert_eq!(codes("M.Genre.where(.GenreId < 4).select((.Name ?? \"\") as n).union(M.MediaType.where(.MediaTypeId < 3).select((.Name ?? \"\") as m)).order_by(.n.len())!;"), ["E0332"]);
    let (c, _) = comp("M.Genre.where(.GenreId < 4).select((.Name ?? \"\") as n).union(M.MediaType.where(.MediaTypeId < 3).select((.Name ?? \"\") as m)).order_by(.m)!;", 1);
    assert_eq!(c.diags[0].message, "no output column `m`");
}

#[test]
fn match_reachability_on_equal_values() {
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(match .UnitPrice { 0.99d => 1, 0.990d => 2, _ => 0 } as x)!;"), ["E0339"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(match .Milliseconds > 5 { true => 1, false => 2, _ => 3 } as x)!;"), ["E0339"]);
}

#[test]
fn query_parameters_get_their_own_alias_inside_correlated_subqueries() {
    let got = run("fn longer(q: Query<Track>) = M.Track.where(t => !q.where(u => u.Milliseconds > t.Milliseconds).exists());\nlonger(M.Track.where((.AlbumId ?? 0) == 1)).order_by(.TrackId).select(.TrackId)!;");
    let want = query("SELECT TrackId FROM Track t WHERE NOT EXISTS (SELECT 1 FROM Track u WHERE COALESCE(u.AlbumId, 0) = 1 AND u.Milliseconds > t.Milliseconds) ORDER BY TrackId");
    assert_eq!(got, want);
}

#[test]
fn aggregates_of_outer_columns_are_rejected() {
    assert_eq!(codes("M.Album.where(.AlbumId < 4).select(a => (a.AlbumId, a.AlbumId.in(M.Track.where(.TrackId < 3).select(max(a.AlbumId) as m)) as e))!;"), ["E0345"]);
}

#[test]
fn fn_local_aliases_cannot_see_enclosing_lambdas() {
    let c = codes("--- x\nfn f(n: i64) {\n  alias c = (a.AlbumId + n) == 5;\n  M.Album.where(a => M.Genre.where(g => c && g.GenreId == 1).exists()).select(.Title)!\n}");
    assert!(c.contains(&"E0203".to_string()), "{c:?}");
}

#[test]
fn exists_with_distinct_and_offset() {
    let got = run("M.Album.where(a => M.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId).select(.MediaTypeId).distinct().offset(1).exists()).order_by(.AlbumId).select(.AlbumId)!;");
    let want = query("SELECT AlbumId FROM Album a WHERE (SELECT count(DISTINCT MediaTypeId) FROM Track t WHERE t.AlbumId = a.AlbumId) > 1 ORDER BY AlbumId");
    assert_eq!(got, want);
}

#[test]
fn parameters_in_set_operation_parts_skip_the_count() {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m4_p_{}.sqlite", std::process::id()));
    std::fs::copy(chinook(), &p).unwrap();
    let src = format!("#M = sqlite(\"{}\");\n--- x\nfn f(x: i64) = M.Genre.insert(M.MediaType.where(.MediaTypeId == 1).select(.MediaTypeId + 100 as GenreId, .Name).union(M.MediaType.where(.MediaTypeId == x).select(.MediaTypeId + 200 as GenreId, .Name)))!;\n", p.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert!(c.diags.iter().all(|d| d.code_str() != "impact"), "{:?}", c.diags);
}
