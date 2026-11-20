//! Milestone 2: joins, fns with parameters, aggregates and grouping. Results are compared with
//! hand-written SQL on the Chinook database.
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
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
    comp(body, 1).0.diags.iter().map(|d| d.code_str()).collect()
}

/// SQL statements keyed by `-- name:` (exported fns) or `statement N`.
fn statements(body: &str, opt: u8) -> Vec<(String, String)> {
    let (c, src) = comp(body, opt);
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let mut out = Vec::new();
    let mut key = String::new();
    for line in c.outputs[0].sql.lines() {
        if let Some(n) = line.strip_prefix("-- name: ") {
            key = n.split(' ').next().unwrap().to_string();
        }
        else if let Some(n) = line.strip_prefix("-- statement ") {
            key = format!("statement {n}");
        }
        else if line.starts_with("SELECT") {
            out.push((key.clone(), line.to_string()));
        }
    }
    out
}

fn query(sql: &str, params: &[Value]) -> Vec<Vec<Value>> {
    let conn = Connection::open(chinook()).unwrap();
    let mut st = conn.prepare(sql).unwrap_or_else(|e| panic!("bad SQL: {e}\n{sql}"));
    let n = st.column_count();
    st.query_map(params_from_iter(params.iter()), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Runs the only statement of `body` at every optimizer level; all must agree.
fn run(body: &str) -> Vec<Vec<Value>> {
    run_with(body, &[])
}

fn run_with(body: &str, params: &[Value]) -> Vec<Vec<Value>> {
    let mut results = Vec::new();
    for opt in [0, 1, 2] {
        let st = statements(body, opt);
        assert_eq!(st.len(), 1, "{st:?}");
        results.push(query(&st[0].1, params));
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[1], results[2]);
    results.pop().unwrap()
}

// ----- joins ---------------------------------------------------------------------------------

#[test]
fn inner_join_infers_the_foreign_key() {
    let got = run("M.Track.join(M.Album).where(.Track.TrackId < 20).order_by(.Track.TrackId).select(.Track.Name, .Album.Title as album)!;");
    let want = query("SELECT t.Name, a.Title FROM Track t JOIN Album a ON a.AlbumId = t.AlbumId WHERE t.TrackId < 20 ORDER BY t.TrackId", &[]);
    assert_eq!(got, want);
    assert!(!got.is_empty());
}

#[test]
fn lambdas_name_the_tables() {
    let got = run("M.Track.join(M.Album).join(M.Artist).where((t, al, ar) => (ar.Name ?? \"\") == \"AC/DC\").order_by((t, al, ar) => t.TrackId).select((t, al, ar) => (t.Name, al.Title as album))!;");
    let want = query("SELECT t.Name, al.Title FROM Track t JOIN Album al ON al.AlbumId = t.AlbumId JOIN Artist ar ON ar.ArtistId = al.ArtistId WHERE ar.Name = 'AC/DC' ORDER BY t.TrackId", &[]);
    assert_eq!(got, want);
    assert!(!got.is_empty());
}

#[test]
fn left_join_makes_the_right_side_nullable() {
    // a genre may be missing, so its name is `String?`
    assert_eq!(codes("M.Track.left_join(M.Genre).where(.Genre.Name == \"Rock\").select(.Track.Name)!;"), ["E0302"]);
    let got = run("M.Track.all_rows().left_join(M.Genre).order_by(.Track.TrackId).select(.Track.Name, (.Genre.Name ?? \"none\") as genre).limit(5)!;");
    let want = query("SELECT t.Name, COALESCE(g.Name, 'none') FROM Track t LEFT JOIN Genre g ON g.GenreId = t.GenreId ORDER BY t.TrackId LIMIT 5", &[]);
    assert_eq!(got, want);
}

#[test]
fn right_join_makes_the_left_side_nullable() {
    assert_eq!(codes("M.Track.all_rows().right_join(M.Genre).select(.Track.Name.len() as n)!;"), ["E0302"]);
}

#[test]
fn self_join_needs_an_explicit_condition() {
    assert_eq!(codes("M.Employee.all_rows().join(M.Employee).select((e, m) => (e.LastName, m.LastName as boss))!;"), ["E0503"]);
    let got = run("M.Employee.all_rows().left_join(M.Employee, (e, m) => e.ReportsTo == m.EmployeeId).order_by((e, m) => e.EmployeeId).select((e, m) => (e.LastName, m.LastName as boss))!;");
    let want = query("SELECT e.LastName, m.LastName FROM Employee e LEFT JOIN Employee m ON e.ReportsTo = m.EmployeeId ORDER BY e.EmployeeId", &[]);
    assert_eq!(got, want);
    // the same table twice cannot be told apart by name
    assert_eq!(codes("M.Employee.all_rows().join(M.Employee, (e, m) => e.ReportsTo == m.EmployeeId).select(.Employee.LastName)!;"), ["E0323"]);
}

#[test]
fn join_condition_rules() {
    // nullable keys may be compared with == directly inside a join condition...
    assert!(codes("M.Track.all_rows().join(M.Album, (t, a) => t.AlbumId == a.AlbumId).select(.Track.Name)!;").is_empty());
    // ...but only bare columns, and only there
    assert_eq!(codes("M.Track.all_rows().join(M.Album, (t, a) => t.AlbumId + 0 == a.AlbumId).select(.Track.Name)!;"), ["E0302"]);
    assert_eq!(codes("M.Track.where(.AlbumId == 1).select(.Name)!;"), ["E0302"]);
    // wrong number of lambda parameters
    assert_eq!(codes("M.Track.all_rows().join(M.Album, t => t.AlbumId == 1).select(.Track.Name)!;"), ["E0329"]);
    // joins come first, except that a filter may come before an inner, left or cross join
    assert!(codes("M.Track.where(.TrackId == 1).join(M.Album).select(.Track.Name)!;").is_empty());
    assert_eq!(codes("M.Track.where(.TrackId == 1).right_join(M.Album).select(.Album.Title)!;"), ["E0310"]);
    assert_eq!(codes("M.Track.all_rows().select(.Name).join(M.Album).select(.Track.Name)!;"), ["E0310"]);
    // `.Col` is ambiguous across tables; the fix names the table
    let (c, _) = comp("M.Track.all_rows().join(M.Album).select(.Title)!;", 1);
    assert_eq!(c.diags[0].code_str(), "E0323");
    assert_eq!(c.diags[0].helps[0].suggestion.as_ref().unwrap().replacement, ".Album.Title");
    // cross joins are denied unless allowed with a reason
    assert_eq!(codes("M.Genre.all_rows().cross_join(M.MediaType).select(.Genre.Name)!;"), ["cross_join"]);
    assert!(codes("#allow(cross_join, \"tiny tables\")\nM.Genre.all_rows().cross_join(M.MediaType).select(.Genre.Name)!;").is_empty());
}

#[test]
fn all_cols_on_a_join_needs_distinct_names() {
    assert_eq!(codes("M.Track.all_rows().join(M.Album).all_cols()!;"), ["E0315"]);
    assert!(codes("M.Album.all_rows().join(M.Artist).select(.Album.Title, .Artist.Name)!;").is_empty());
}

// ----- grouping ------------------------------------------------------------------------------

#[test]
fn group_by_with_having_and_ordering() {
    let got = run("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as n, sum(.Milliseconds) as total).where(.n > 20).order_by(count().desc(), .AlbumId)!;");
    let want = query("SELECT AlbumId, COUNT(*), SUM(Milliseconds) FROM Track GROUP BY AlbumId HAVING COUNT(*) > 20 ORDER BY COUNT(*) DESC, AlbumId", &[]);
    assert_eq!(got, want);
    assert!(!got.is_empty());
}

#[test]
fn grouping_over_a_join() {
    let got = run("M.Track.join(M.Genre).where(.Track.Milliseconds > 0).group_by(.Genre.Name).select(.Genre.Name, avg(.Track.Milliseconds) as avg_ms).order_by(.Genre.Name)!;");
    let want = query("SELECT g.Name, AVG(t.Milliseconds) FROM Track t JOIN Genre g ON g.GenreId = t.GenreId WHERE t.Milliseconds > 0 GROUP BY g.Name ORDER BY g.Name NULLS LAST", &[]);
    assert_eq!(got, want);
}

#[test]
fn whole_table_aggregates() {
    let got = run("M.Track.all_rows().select(count() as n, max(.Milliseconds) as longest, min(.Name) as first_name)!;");
    assert_eq!(got, query("SELECT COUNT(*), MAX(Milliseconds), MIN(Name) FROM Track", &[]));
    // over an empty set `sum` is NULL, so it is nullable without `.group_by`
    assert_eq!(codes("M.Track.where(.TrackId < 0).select(sum(.Milliseconds) + 1 as s)!;"), ["E0302"]);
    let got = run("M.Track.where(.TrackId < 0).select((sum(.Milliseconds) ?? 0) as s, count() as n)!;");
    assert_eq!(got, vec![vec![Value::Integer(0), Value::Integer(0)]]);
}

#[test]
fn grouping_rules() {
    assert_eq!(codes("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, .Name)!;"), ["E0307"]);
    assert_eq!(codes("M.Track.all_rows().select(.Name, count() as n)!;"), ["E0307"]);
    assert_eq!(codes("M.Track.where(count() > 1).select(.Name)!;"), ["E0325"]);
    assert_eq!(codes("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, max(count()) as x)!;"), ["E0325"]);
    assert_eq!(codes("M.Track.all_rows().order_by(count()).select(.Name)!;"), ["E0325"]);
    assert_eq!(codes("M.Track.all_rows().group_by(.AlbumId).all_cols()!;"), ["E0307"]);
    assert_eq!(codes("M.Track.all_rows().select(.AlbumId).group_by(.AlbumId)!;"), ["E0310"]);
    // the output name `Name` would hide the table column `Name`
    assert_eq!(codes("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as Name).where(.Name > 1)!;"), ["E0324"]);
    // grouping by an expression: the same expression may be selected
    assert!(codes("M.Track.all_rows().group_by(.Milliseconds // 60000).select(.Milliseconds // 60000 as minutes, count() as n)!;").is_empty());
    assert_eq!(codes("M.Track.all_rows().select(count(.Composer) as n)!;"), ["count_nullable"]);
}

// ----- fns -----------------------------------------------------------------------------------

#[test]
fn exported_fn_binds_parameters() {
    let body = "--- Tracks of an album.\nfn album_tracks(album: i64, n: i64) = M.Track.where((.AlbumId ?? 0) == album).order_by(.TrackId).limit(n).select(.TrackId, .Name)!;";
    let st = statements(body, 1);
    assert_eq!(st[0].0, "album_tracks");
    let got = query(&st[0].1, &[Value::Integer(1), Value::Integer(3)]);
    assert_eq!(got, query("SELECT TrackId, Name FROM Track WHERE AlbumId = 1 ORDER BY TrackId LIMIT 3", &[]));
    // a negative limit must not mean "no limit"
    assert!(query(&st[0].1, &[Value::Integer(1), Value::Integer(-1)]).is_empty());
}

#[test]
fn parameters_used_twice_are_bound_once() {
    let body = "--- Tracks between bounds.\nfn around(id: i64) = M.Track.where(.TrackId >= id - 1 && .TrackId <= id + 1).order_by(.TrackId).select(.TrackId)!;";
    let got = run_with(body, &[Value::Integer(10)]);
    assert_eq!(got, vec![vec![Value::Integer(9)], vec![Value::Integer(10)], vec![Value::Integer(11)]]);
}

#[test]
fn string_parameters_are_never_patterns() {
    let body = "--- Search.\nfn search(q: String<50>) = M.Track.where(.Name.contains(q)).order_by(.TrackId).select(.Name)!;";
    let st = statements(body, 1);
    for needle in ["Night", "%", "_", "'", "\""] {
        let got: Vec<String> = query(&st[0].1, &[Value::Text(needle.into())])
            .into_iter()
            .map(|r| match &r[0] {
                Value::Text(s) => s.clone(),
                _ => unreachable!(),
            })
            .collect();
        let all: Vec<String> = query("SELECT Name FROM Track ORDER BY TrackId", &[])
            .into_iter()
            .filter_map(|r| match &r[0] {
                Value::Text(s) if s.contains(needle) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(got, all, "{needle}");
    }
}

#[test]
fn template_fns_are_inlined() {
    let body = "fn long(ms: i64) = .Milliseconds > ms;\nfn gmail(q: Query<Customer>) = q.where(.Email.ends_with(\"@gmail.com\"));\nM.Track.where(long(600000)).select(.Name)!;\ngmail(M.Customer).order_by(.CustomerId).select(.Email)!;";
    let st = statements(body, 1);
    assert_eq!(query(&st[0].1, &[]), query("SELECT Name FROM Track WHERE Milliseconds > 600000", &[]));
    assert_eq!(query(&st[1].1, &[]), query("SELECT Email FROM Customer WHERE Email LIKE '%@gmail.com' ORDER BY CustomerId", &[]));
}

#[test]
fn fn_rules() {
    // arguments are strictly typed
    assert_eq!(codes("fn long(ms: i64) = .Milliseconds > ms;\nM.Track.where(long(1.5)).select(.Name)!;"), ["E0301"]);
    assert_eq!(codes("fn gmail(q: Query<Customer>) = q.where(.Email.ends_with(\"x\"));\ngmail(M.Track).select(.Name)!;"), ["E0301"]);
    assert_eq!(codes("fn long(ms: i64) = .Milliseconds > ms;\nM.Track.where(long(1, 2)).select(.Name)!;"), ["E0308"]);
    // an exported fn is a statement, not a function to call
    assert_eq!(codes("--- x\nfn one(id: i64) = M.Track.where(.TrackId == id).select(.Name)!;\nM.Track.where(one(1)).select(.Name)!;"), ["E0326"]);
    // parameters of exported fns are values
    assert_eq!(codes("--- x\nfn f(q: Query<Track>) = q.where(.TrackId == 1).select(.Name)!;"), ["E0328"]);
    // declared result types are checked
    assert_eq!(codes("--- x\nfn f(id: i64) -> Track = M.Track.where(.TrackId == id).all_cols().first()!;"), ["E0327"]);
    assert_eq!(codes("--- x\nfn f(id: i64) -> Album? = M.Track.where(.TrackId == id).all_cols().first()!;"), ["E0327"]);
    assert!(codes("--- x\nfn f(id: i64) -> Track? = M.Track.where(.TrackId == id).all_cols().first()!;").is_empty());
    assert!(codes("--- x\nfn f(id: i64) -> String<200>? = M.Track.where(.TrackId == id).select(.Name).first()!;").is_empty());
    assert_eq!(codes("fn f(x: i64) -> bool = .TrackId + x;\nM.Track.where(f(1)).select(.Name)!;"), ["E0327"]);
    // unknown types, unused things
    assert!(codes("fn f(x: Integer) = .TrackId > 1;").contains(&"E0208".to_string()));
    assert_eq!(codes("fn f(x: i64) = .TrackId > 1;\nM.Genre.where(.GenreId == 1).select(.Name)!;"), ["unused_fn"]);
    assert_eq!(codes("fn f(x: i64) = .TrackId > 1;\nM.Track.where(f(2)).select(.Name)!;"), ["unused_param"]);
    // String<N> parameters cannot be checked by SQLite: it matters where their text can end up
    assert_eq!(codes("--- x\nfn f(n: String<5>) = M.Track.where(.Name == n).select(.Name)!;"), Vec::<String>::new());
    // (they are checked when the statement runs, tests/guards.rs)
    assert_eq!(codes("--- x\nfn f(n: String<5>) = M.Track.where(.TrackId == 1).select(.Name, n as tag)!;"), Vec::<String>::new());
    assert_eq!(codes("--- x\nfn f(n: String<5>) = M.Genre.insert({ GenreId: 900, Name: n })!;"), Vec::<String>::new());
    // nullable parameters must be handled
    assert_eq!(codes("--- x\nfn f(n: String?) = M.Track.where(.Name == n).select(.Name)!;"), ["E0302"]);
    assert!(codes("--- x\nfn f(n: String?) = M.Track.where(.Name == (n ?? \"\")).select(.Name)!;").is_empty());
    // fns cannot call themselves (they are only visible after their definition)
    assert_eq!(codes("fn f(x: i64) = f(x);\nM.Track.where(f(1)).select(.Name)!;"), ["E0203"]);
}

#[test]
fn local_aliases_follow_definition_order() {
    assert_eq!(codes("--- x\nfn f(x: i64) {\n  alias a = b;\n  alias b = .TrackId > x;\n  M.Track.where(a).select(.Name)!\n}"), ["E0203"]);
    assert!(codes("--- x\nfn f(x: i64) {\n  alias b = .TrackId > x;\n  alias a = b;\n  M.Track.where(a).select(.Name)!\n}").is_empty());
}

#[test]
fn template_fns_are_hygienic() {
    // the fn body cannot see the caller's lambda parameters or locals
    assert_eq!(codes("fn f(x: i64) = t.TrackId > x;\nM.Track.where(t => f(1)).select(.Name)!;"), ["E0203"]);
}

#[test]
fn missing_doc_is_pedantic() {
    let src = format!("#M = sqlite(\"{}\");\nfn f(id: i64) = M.Track.where(.TrackId == id).select(.Name)!;\n", chinook());
    let quiet = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert!(quiet.diags.is_empty());
    let loud = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { pedantic: true, ..Options::default() });
    // (Chinook enforces no column types, so pedantic also notes the runtime check of `.Name`)
    assert_eq!(loud.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>(), ["missing_doc", "unenforced_types"]);
}

#[test]
fn manifest_describes_exports() {
    let (c, _) = comp("--- One track.\nfn t(id: i64) -> Track? = M.Track.where(.TrackId == id).all_cols().first()!;", 1);
    let m = &c.outputs[0].manifest;
    assert!(m.starts_with("{\n  \"yqlc\": "), "the manifest is indented, with keys in order:\n{m}");
    let v: serde_json::Value = serde_json::from_str(m).unwrap();
    let q = &v["queries"][0];
    assert_eq!((q["name"].as_str(), q["kind"].as_str(), q["doc"].as_str()), (Some("t"), Some("one"), Some("One track.")));
    assert_eq!(q["params"][0]["placeholder"], "?1");
    let composer = q["columns"].as_array().unwrap().iter().find(|c| c["name"] == "Composer").unwrap();
    assert_eq!(*composer, serde_json::json!({ "name": "Composer", "type": "String<220>", "nullable": true, "max_len": 220 }));
}

// ----- findings of the milestone-2 reviews ---------------------------------------------------

fn temp_db(name: &str, ddl: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m2_{name}.sqlite"));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(ddl).unwrap();
    p.display().to_string()
}

fn compile_on(db: &str, body: &str) -> (Compiled, String) {
    let src = format!("#K = sqlite(\"{db}\");\n{body}\n");
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    (c, src)
}

#[test]
fn foreign_keys_match_names_case_insensitively() {
    let db = temp_db("fkcase", "CREATE TABLE Person(id INTEGER PRIMARY KEY, name TEXT NOT NULL); CREATE TABLE Pet(id INTEGER PRIMARY KEY, owner INTEGER NOT NULL REFERENCES person(ID)); INSERT INTO Person VALUES (1, 'ann'); INSERT INTO Pet VALUES (7, 1);");
    let (c, src) = compile_on(&db, "K.Pet.all_rows().join(K.Person).select(.Pet.id, .Person.name)!;");
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let sql = c.outputs[0].sql.lines().find(|l| l.starts_with("SELECT")).unwrap().to_string();
    let conn = Connection::open(&db).unwrap();
    let n: i64 = conn.query_row(&format!("SELECT count(*) FROM ({})", sql.trim_end_matches(';')), [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}

#[test]
fn foreign_key_to_a_missing_column_is_an_error_not_a_silent_drop() {
    let db = temp_db("fkmissing", "CREATE TABLE A(id INTEGER PRIMARY KEY); CREATE TABLE B(id INTEGER PRIMARY KEY, a INTEGER NOT NULL REFERENCES A(nope));");
    let (c, _) = compile_on(&db, "K.B.all_rows().join(K.A).select(.B.id)!;");
    assert!(c.errors() > 0);
    assert!(c.outputs.is_empty());
}

#[test]
fn self_join_aliases_never_collide() {
    let db = temp_db("alias", "CREATE TABLE X(xid INTEGER PRIMARY KEY); CREATE TABLE x_2(xid INTEGER PRIMARY KEY, q INTEGER NOT NULL); INSERT INTO X VALUES (1); INSERT INTO x_2 VALUES (5, 1);");
    let (c, src) = compile_on(&db, "K.X.all_rows().join(K.X, (a, b) => a.xid == b.xid).join(K.x_2, (a, b, c) => c.q == a.xid).select((a, b, c) => (a.xid, b.xid as bx, c.xid as cx))!;");
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let sql = c.outputs[0].sql.lines().find(|l| l.starts_with("SELECT")).unwrap().to_string();
    let conn = Connection::open(&db).unwrap();
    let row: (i64, i64, i64) = conn.query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!(row, (1, 1, 5));
}

#[test]
fn join_key_exception_only_at_the_top_level() {
    // the exception must not leak into negations, nested comparisons or null checks
    for cond in ["!(e.ReportsTo == m.EmployeeId)", "(e.ReportsTo == m.EmployeeId) == false", "(e.ReportsTo == m.EmployeeId) || e.EmployeeId == 1", "(e.ReportsTo == m.EmployeeId).is_null()"] {
        let c = codes(&format!("M.Employee.all_rows().join(M.Employee, (e, m) => {cond}).select((e, m) => (e.LastName, m.LastName as other))!;"));
        assert!(c.contains(&"E0302".to_string()), "{cond}: {c:?}");
    }
    // conjunctions of key comparisons are fine
    assert!(codes("M.Employee.all_rows().join(M.Employee, (e, m) => e.ReportsTo == m.EmployeeId && (m.ReportsTo == e.ReportsTo)).select((e, m) => (e.LastName, m.LastName as boss))!;").is_empty());
}

#[test]
fn aggregate_outputs_cannot_be_nested() {
    assert_eq!(codes("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, sum(.Milliseconds) as total).where(max(.total) > 5)!;"), ["E0325"]);
}

#[test]
fn aggregating_after_a_limit_is_rejected() {
    for q in [".limit(5).select(count() as n)", ".offset(5).select(sum(.Milliseconds) as s)", ".distinct().select(count() as n)", ".first().select(count() as n)"] {
        assert_eq!(codes(&format!("M.Track.all_rows(){q}!;")), ["E0310"], "{q}");
    }
    // a plain projection after a limit is fine
    assert!(codes("M.Track.all_rows().order_by(.TrackId).limit(5).select(.Name)!;").is_empty());
}

#[test]
fn template_parameters_have_their_declared_type() {
    assert_eq!(codes("fn bad(x: i64?) = .Milliseconds > x + 1;\nM.Track.where(bad(.Milliseconds)).select(.Name)!;"), ["E0302"]);
    // `?? 0` on a nullable parameter is not useless, whatever the caller passes
    assert!(codes("fn or_zero(x: i64?) = .Milliseconds > (x ?? 0);\nM.Track.where(or_zero(.Milliseconds)).select(.Name)!;").is_empty());
    // `null` fits a nullable parameter
    let got = run("fn opt(x: i64?) = (.Bytes ?? 0) == (x ?? 0);\nM.Track.where(opt(null)).select(.TrackId)!;");
    assert_eq!(got, query("SELECT TrackId FROM Track WHERE COALESCE(Bytes, 0) = 0", &[]));
}

#[test]
fn exponential_inlining_is_cut_off() {
    let mut body = String::from("fn f0(x: i64) = x + 1;\n");
    // 25 levels stay under the nesting limit but would expand to 2^25 nodes
    for i in 1..25 {
        body.push_str(&format!("fn f{i}(x: i64) = f{}(x) + f{}(x);\n", i - 1, i - 1));
    }
    body.push_str("M.Track.where(.Milliseconds > f24(.TrackId)).select(.Name)!;");
    let start = std::time::Instant::now();
    assert!(codes(&body).contains(&"E0330".to_string()));
    assert!(start.elapsed().as_secs() < 10, "took {:?}", start.elapsed());
    let mut body = String::from("alias a0 = .TrackId;\n");
    for i in 1..25 {
        body.push_str(&format!("alias a{i} = a{} + a{};\n", i - 1, i - 1));
    }
    body.push_str("M.Track.where(a24 > 0).select(.Name)!;");
    assert_eq!(codes(&body), ["E0330"]);
}

#[test]
fn long_template_chains_compile_quickly() {
    let mut body = format!("fn g0(x: i64) = x{};\n", " + 1".repeat(120));
    for i in 1..40 {
        body.push_str(&format!("fn g{i}(x: i64) = g{}(x);\n", i - 1));
    }
    body.push_str("M.Track.where(.Milliseconds > g39(.TrackId)).select(.Name)!;");
    let start = std::time::Instant::now();
    let _ = codes(&body);
    assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
}

#[test]
fn nullable_result_columns_can_be_annotated() {
    assert!(codes("--- x\nfn composers(id: i64) -> String<220>? = M.Track.where(.TrackId > id).select(.Composer)!;").is_empty());
    assert!(codes("--- x\nfn composer(id: i64) -> String<220>? = M.Track.where(.TrackId == id).select(.Composer).first()!;").is_empty());
    assert!(codes("--- x\nfn names(id: i64) -> String<200> = M.Track.where(.TrackId > id).select(.Name)!;").is_empty());
    assert_eq!(codes("--- x\nfn names(id: i64) -> String<200>? = M.Track.where(.TrackId > id).select(.Name)!;"), ["E0327"]);
}

#[test]
fn template_lints_follow_the_template_attributes() {
    assert!(codes("#allow(unused_param, \"kept for symmetry\")\nfn f(x: i64, y: i64) = .Milliseconds > x;\nM.Track.where(f(1, 2)).select(.Name)!;").is_empty());
}

#[test]
fn fixes_inside_shared_bodies_are_not_machine_applicable() {
    let (c, _) = comp("fn tracks() = M.Track.all_rows();\ntracks().select(.Name)!;\ntracks().where(.TrackId == 1).select(.Name)!;", 1);
    let d = c.diags.iter().find(|d| d.code_str() == "E0306").unwrap();
    assert!(d.helps.iter().filter_map(|h| h.suggestion.as_ref()).all(|s| s.applicability != yqlc::diag::Applicability::MachineApplicable));
}

#[test]
fn diagnostics_from_the_reviews() {
    // a single parenthesized column keeps its name
    // (the parentheses group nothing; the lint says so, the name is kept)
    assert_eq!(codes("M.Track.all_rows().join(M.Genre).select((t, g) => (t.Name))!;"), ["unused_parens"]);
    assert!(codes("M.Track.all_rows().join(M.Genre).select((t, g) => t.Name)!;").is_empty());
    // recursion is called recursion
    let (c, _) = comp("fn f(x: i64) = f(x) + 1;\nM.Track.where(.TrackId > f(1)).select(.Name)!;", 1);
    assert!(c.diags[0].message.contains("cannot call itself"), "{}", c.diags[0].message);
    // an unknown table in `.X.Col` is not reported as an ambiguous column
    let (c, _) = comp("M.Track.all_rows().join(M.Album).select(.Nope.Name)!;", 1);
    assert_eq!(c.diags[0].code_str(), "E0201");
    // the type in the message is not followed by ` =`
    let (c, _) = comp("fn f(x: i64) -> String<2> = .TrackId > x;\nM.Track.where(f(1)).select(.Name)!;", 1);
    assert!(c.diags.iter().all(|d| !d.message.contains(" =`")), "{:?}", c.diags[0].message);
    // a misplaced where reports the order problem only, not a misleading redundant marker
    assert_eq!(codes("M.Track.all_rows().select(count() as n).where(.n > 1)!;"), ["E0310"]);
    // join suggestions name distinct lambda parameters
    let (c, _) = comp("M.Employee.all_rows().join(M.Employee).select(.Employee.LastName)!;", 1);
    let help = &c.diags[0].helps[0].msg;
    assert!(help.contains("(e, e2)"), "{help}");
    // DISTINCT with an unselected ordering key
    assert_eq!(codes("M.Track.all_rows().distinct().order_by(.TrackId).select(.Name)!;"), ["E0331"]);
    // output names that differ only in case collide in SQLite
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(.Name, .Composer as NAME)!;"), ["E0315"]);
}
