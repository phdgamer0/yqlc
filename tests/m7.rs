//! Milestone 7: scalar subqueries, `let` inside fns, record types, `raw<T>`, `use`, `.like()`
//! with a computed pattern, `i32()` narrowing, joining a query, dropping views, `let rec view`
//! and computed row counts. Statements run on copies of Chinook at every optimizer level.
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use std::path::{Path, PathBuf};
use yqlc::diag::Severity;
use yqlc::{Compiled, FsLoader, Options, compile};

const CHINOOK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite");

fn copy(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m7_{name}_{}.sqlite", std::process::id()));
    std::fs::copy(CHINOOK, &p).unwrap();
    p.display().to_string()
}

fn comp_in(dir: &Path, db: &str, body: &str, opt: u8) -> Compiled {
    let src = format!("#M = sqlite(\"{db}\"); #allow(unused_join, \"not what these tests are about\"); #allow(unused_let_column, \"not what these tests are about\"); #allow(useless_outer_join, \"not what these tests are about\");\n#allow(unenforced_types, \"Chinook matches its types\");\n{body}\n");
    compile(&src, "t.yql", &FsLoader { base_dir: dir.to_path_buf() }, &Options { opt_level: opt, ..Options::default() })
}

fn comp(body: &str) -> Compiled {
    comp_in(Path::new("/"), CHINOOK, body, 1)
}

fn codes(body: &str) -> Vec<String> {
    comp(body).diags.iter().filter(|d| d.severity != Severity::Info).map(|d| d.code_str()).collect()
}

fn statements(c: &Compiled) -> Vec<String> {
    c.outputs[0].sql.split(";\n").map(|s| s.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n")).filter(|s| !s.trim().is_empty()).collect()
}

/// Runs every statement on `db` with `params`; the rows of the last one.
fn exec(db: &str, c: &Compiled, params: &[Value]) -> Result<Vec<Vec<Value>>, String> {
    assert!(c.diags.iter().all(|d| d.severity == Severity::Info), "{:?}", c.diags.iter().map(|d| (d.code_str(), d.message.clone())).collect::<Vec<_>>());
    let conn = Connection::open(db).unwrap();
    let mut last = Vec::new();
    for s in statements(c) {
        let mut st = conn.prepare(&s).map_err(|e| format!("{e}\n{s}"))?;
        let n = st.column_count();
        let used = st.parameter_count();
        last = st.query_map(params_from_iter(params[..used].iter()), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    }
    Ok(last)
}

/// The rows of the last statement; every optimizer level must agree.
fn run(body: &str, params: &[Value]) -> Vec<Vec<Value>> {
    let r0 = exec(CHINOOK, &comp_in(Path::new("/"), CHINOOK, body, 0), params).unwrap();
    for opt in [1, 2] {
        assert_eq!(exec(CHINOOK, &comp_in(Path::new("/"), CHINOOK, body, opt), params).unwrap(), r0, "-O{opt} differs from -O0");
    }
    r0
}

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

fn int(n: i64) -> Value {
    Value::Integer(n)
}

// ----- scalar subqueries -------------------------------------------------------------------------

#[test]
fn scalar_subqueries_return_one_value_per_row() {
    let rows = run(
        "M.Album.where(.AlbumId < 4).order_by(.AlbumId).select((a) => (a.AlbumId, M.Track.where((.AlbumId ?? 0) == a.AlbumId).select(count() as c) as n, M.Artist.where(.ArtistId == a.ArtistId).select(.Name) as artist))!;",
        &[],
    );
    assert_eq!(rows, [vec![int(1), int(10), text("AC/DC")], vec![int(2), int(1), text("Accept")], vec![int(3), int(3), text("Accept")]]);
    // a whole-table aggregate in a filter
    let rows = run("M.Track.where((t) => f64(t.Milliseconds) > (M.Track.all_rows().select(avg(f64(.Milliseconds)) as a) ?? 0.0) * 10.0).select(.TrackId)!;", &[]);
    assert_eq!(rows, [vec![int(2820)], vec![int(3224)]]);
}

#[test]
fn scalar_subquery_types() {
    // no row gives NULL, so a lookup is nullable; an aggregate without grouping always has a row
    assert_eq!(codes("M.Album.where((a) => M.Artist.where(.ArtistId == a.ArtistId).select(.Name) == \"AC/DC\").select(.Title)!;"), ["E0302"]);
    assert!(codes("M.Album.where(.AlbumId == 1).select((a) => (M.Track.where((.AlbumId ?? 0) == a.AlbumId).select(count() as c) + 1 as n))!;").is_empty());
    let c = comp("M.Album.where(.AlbumId == 1).select((a) => (M.Artist.where(.ArtistId == a.ArtistId).select(.Name).first() as n))!;");
    assert!(c.diags.is_empty(), "{:?}", c.diags);
}

#[test]
fn scalar_subqueries_must_return_at_most_one_row() {
    // several rows would silently become the first one
    assert_eq!(codes("M.Album.where(.AlbumId == 1).select((a) => (M.Track.where((.AlbumId ?? 0) == a.AlbumId).select(.Name) as n))!;"), ["E0355"]);
    // a unique key fixed by every column counts; a part of one does not
    assert!(codes("M.Track.where(.TrackId == 1).select((t) => (M.PlaylistTrack.where(.PlaylistId == 1 && .TrackId == t.TrackId).select(.PlaylistId) as p))!;").is_empty());
    assert_eq!(codes("M.Track.where(.TrackId == 1).select((t) => (M.PlaylistTrack.where(.TrackId == t.TrackId).select(.PlaylistId) as p))!;"), ["E0355"]);
    // a join could repeat the row
    assert_eq!(codes("M.Track.where(.TrackId == 1).select((t) => (M.Album.join(M.Artist).where(.Album.AlbumId == (t.AlbumId ?? 0)).select(.Artist.Name) as p))!;"), ["E0355"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select((t) => (M.Album.where(.AlbumId == 1).select(.AlbumId, .Title).first() as p))!;"), ["E0344"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select((t) => (M.Album as p))!;"), ["E0312"]);
}

// ----- let inside fns ----------------------------------------------------------------------------

#[test]
fn let_inside_fns_become_ctes() {
    let body = "fn long(min: i64) {
  let t = M.Track.where(.Milliseconds > min).select(.TrackId, .Name);
  let u = t.where(.TrackId < 10).select(.TrackId);
  u.all_rows().order_by(.TrackId).select(.TrackId)!
}";
    let c = comp_in(Path::new("/"), CHINOOK, body, 0);
    assert!(statements(&c)[0].contains("WITH \"long.t\" AS"), "{}", statements(&c)[0]);
    assert_eq!(exec(CHINOOK, &c, &[int(340000)]).unwrap(), [vec![int(1)], vec![int(2)], vec![int(5)]]);
    // a template used twice in one statement: each use has its own CTE
    let rows = run(
        "fn of(q: Query<M.Album>) {
  let a = q.select(.AlbumId);
  M.Track.all_rows().join(a, (t, x) => (t.AlbumId ?? 0) == x.AlbumId).select(.Track.TrackId)
}
of(M.Album.where(.AlbumId == 2)).union(of(M.Album.where(.AlbumId == 3))).order_by(.TrackId)!;",
        &[],
    );
    assert_eq!(rows, [vec![int(2)], vec![int(3)], vec![int(4)], vec![int(5)]]);
}

#[test]
fn let_inside_fns_errors() {
    // computed once for the statement, so it cannot use the row it is called under
    let c = codes(
        "fn names(q: Query<M.Track>) {
  let a = q.select(.Name);
  a.all_rows().select(.Name).first()
}
M.Album.where(.AlbumId < 3).select((al) => (al.Title, names(M.Track.where((.AlbumId ?? 0) == al.AlbumId)) as n))!;",
    );
    assert_eq!(c, ["E0356"]);
    assert_eq!(codes("fn f() {\n  let view v = M.Track.all_rows().select(.Name);\n  v.all_rows().select(.Name)\n}\nf()!;"), ["E0349"]);
    assert_eq!(codes("fn f() {\n  let Track = M.Album.all_rows().select(.Title);\n  Track.all_rows().select(.Title)\n}\nf()!;"), ["E0341"]);
    assert_eq!(codes("fn f() {\n  let a = M.Album.all_rows().select(.Title);\n  M.Album.all_rows().select(.Title)\n}\nf()!;"), ["unused_let"]);
}

// ----- record types ------------------------------------------------------------------------------

#[test]
fn record_types_match_queries_by_columns() {
    let rows = run(
        "type TrackAlbum = { Name: String<200>, album: String<160> };
fn long_named(q: Query<TrackAlbum>) = q.where(.Name.len() > 60);
long_named(M.Track.all_rows().join(M.Album).select(.Album.Title as album, .Track.Name)).order_by(.Name).select(.album)!;",
        &[],
    );
    assert_eq!(rows.len(), 25);
    let c = comp("type TA = { Name: String<200>, album: String<160> };\n--- one\nfn pair(id: i64) -> TA? = M.Track.join(M.Album).where(.Track.TrackId == id).select(.Track.Name, .Album.Title as album).first()!;");
    assert!(c.diags.is_empty(), "{:?}", c.diags);
    assert!(c.outputs[0].manifest.contains("\"type\": \"TA\""), "{}", c.outputs[0].manifest);
}

#[test]
fn record_type_errors() {
    let head = "type TA = { Name: String<200>, album: String<160> };\nfn f(q: Query<TA>) = q.where(.Name.len() > 50);\n";
    assert_eq!(codes(&format!("{head}f(M.Track.all_rows().select(.Name)).all_cols()!;")), ["E0301"]);
    assert_eq!(codes(&format!("{head}f(M.Track.all_rows().select(.Name, .TrackId as album)).all_cols()!;")), ["E0301"]);
    // the argument is a finished query: it chooses its rows itself
    assert_eq!(codes(&format!("{head}f(M.Track.join(M.Album).select(.Track.Name, .Album.Title as album)).all_cols()!;")), ["E0304"]);
    assert_eq!(codes("type Track = { a: i64 };\nM.Track.where(.TrackId == 1).select(.Name)!;"), ["E0346"]);
    let used = "\nM.Track.where(.TrackId == 1).select(.Name)!;";
    assert_eq!(codes(&format!("type T = {{ a: i64, a: i64 }};{used}")), ["E0205"]);
    assert_eq!(codes(&format!("type T = {{ a: Query<M.Track> }};{used}")), ["E0208"]);
    assert_eq!(codes(&format!("type T = {{ a: i64 }};{used}")), ["unused_type"]);
    assert_eq!(codes("type T = { a: i64 };\nfn g(x: T) = 1;\nM.Track.where(.TrackId == g(1)).select(.Name)!;"), ["E0208"]);
}

// ----- raw<T> ------------------------------------------------------------------------------------

#[test]
fn raw_sql_is_typed_and_checked_at_run_time() {
    let rows = run("#allow(raw_sql, \"GLOB character classes\")\nM.Track.where(raw<bool>(\"{} GLOB '[XY]*'\", .Name)).order_by(.TrackId).select(.TrackId, raw<i64>(\"{} % 7\", .Milliseconds) as r).limit(2)!;", &[]);
    assert_eq!(rows, [vec![int(39), int(6)], vec![int(44), int(5)]]);
    // the result is checked to be the annotated type
    let c = comp("#allow(raw_sql, \"x\")\nM.Track.where(.TrackId == 1).select(raw<i64>(\"'abc'\") as bad)!;");
    assert!(exec(CHINOOK, &c, &[]).unwrap_err().contains("raw SQL returned a value that is not i64"));
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(raw<i64>(\"1\") as x)!;"), ["raw_sql"]);
}

#[test]
fn raw_sql_stays_one_expression() {
    for (sql, why) in [
        ("1); DROP TABLE Track; --", "unbalanced"),
        ("1; select 2", "`;`"),
        ("{} = ?1", "parameter"),
        ("{} = :x", "parameter"),
        ("count(*)", "count"),
        ("(select 1)", "select"),
        ("1 -- x", "comments"),
        ("'abc", "unclosed"),
        ("{", "brace"),
        ("(1", "unbalanced"),
    ] {
        let c = comp(&format!("#allow(raw_sql, \"x\")\nM.Track.where(.TrackId == 1).select(raw<i64>(\"{sql}\", .TrackId) as x)!;"));
        let d = c.diags.iter().find(|d| d.code_str() == "E0357").unwrap_or_else(|| panic!("{sql}: {:?}", c.diags));
        assert!(d.labels[0].msg.contains(why), "{sql}: {}", d.labels[0].msg);
    }
    assert_eq!(codes("fn f(s: String) = M.Track.where(raw<bool>(\"Name = '\" ++ s ++ \"'\")).all_cols();\nf(\"x\")!;"), ["E0357"]);
    assert_eq!(codes("#allow(raw_sql, \"x\")\nM.Track.where(raw<bool>(\"{} > {}\", .TrackId)).all_cols()!;"), ["E0308"]);
    // `{{` and `}}` are braces; quoted text may contain anything
    assert!(codes("#allow(raw_sql, \"x\")\nM.Track.where(.TrackId == 1).select(raw<String>(\"'{{;--?}}'\") as x)!;").is_empty());
}

// ----- use ---------------------------------------------------------------------------------------

fn module_dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m7_use_{name}_{}", std::process::id()));
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

fn compile_main(dir: &Path, main: &str) -> (Compiled, String) {
    std::fs::write(dir.join("main.yql"), main).unwrap();
    (compile(main, "main.yql", &FsLoader { base_dir: dir.to_path_buf() }, &Options::default()), main.to_string())
}

#[test]
fn use_imports_definitions() {
    let dir = module_dir(
        "ok",
        &[
            ("lib/db.yql", &format!("#M = sqlite(\"{CHINOOK}\");\nuse \"./types.yql\";\nalias long = .Milliseconds > 1000000;\n#allow(unenforced_types, \"x\")\nfn names(q: Query<M.Track>) = q.select(.Name);\nfn unused() = 1;\n")),
            ("lib/types.yql", "type OnlyName = { Name: String<200> };\n"),
        ],
    );
    let (c, src) = compile_main(&dir, "use \"./lib/db.yql\";\nuse \"./lib/types.yql\";\n#allow(unenforced_types, \"x\")\nnames(M.Track.where(long)).order_by(.Name).limit(1)!;\n");
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "main.yql", &src, false, false));
    assert_eq!(exec(CHINOOK, &c, &[]).unwrap(), [vec![text("\"?\"")]]);
}

#[test]
fn use_errors_point_into_the_imported_file() {
    let dir = module_dir(
        "bad",
        &[
            ("lib/bad.yql", &format!("#M = sqlite(\"{CHINOOK}\");\nuse \"../main.yql\";\nM.Track.all_rows().all_cols()!;\nfn f() = M.Track.where(.Nme == \"a\").all_cols();\n")),
        ],
    );
    let (c, src) = compile_main(&dir, "use \"./lib/bad.yql\";\nuse \"./lib/missing.yql\";\nf()!;\n");
    let mut got: Vec<String> = c.diags.iter().map(|d| d.code_str()).collect();
    got.sort();
    assert_eq!(got, ["E0202", "E0209", "E0209", "E0210"]);
    let shown = yqlc::render_human(&c, "main.yql", &src, false, false);
    assert!(shown.contains("--> lib/bad.yql:4:25"), "{shown}");
    assert!(shown.contains("`main.yql` imports itself"), "{shown}");
    // for the editor and `yqlc fix`, positions in other files move to the `use`
    let local = c.modules.in_main_file(&c.diags, src.len());
    assert!(local.iter().all(|d| d.labels.iter().all(|l| l.span.end <= src.len())));
    assert!(local.iter().flat_map(|d| &d.helps).all(|h| h.suggestion.as_ref().is_none_or(|s| s.span.end <= src.len())));
}

// ----- .like() with a computed pattern -----------------------------------------------------------

#[test]
fn like_with_a_parameter() {
    let body = "#allow(like_param, \"search box\")\nfn search(p: String) = M.Track.where(.Name.like(p)).order_by(.TrackId).select(.TrackId).limit(2)!;";
    let c = comp(body);
    let q = |p: &str| exec(CHINOOK, &c, &[text(p)]);
    assert_eq!(q("Z%").unwrap(), [vec![int(968)], vec![int(981)]]);
    assert_eq!(q("%100\\%%").unwrap(), [vec![int(2242)]]);
    // case-sensitive, like a literal pattern; GLOB characters are plain text
    assert_eq!(q("z%").unwrap(), Vec::<Vec<Value>>::new());
    assert_eq!(q("%[*]%").unwrap(), Vec::<Vec<Value>>::new());
    assert!(q("bad\\x").unwrap_err().contains("invalid like pattern"));
    assert_eq!(codes("fn s(p: String) = M.Track.where(.Name.like(p)).select(.Name)!;"), ["like_param"]);
    assert!(codes("M.Track.where(.Name.like(\"Z\" ++ \"%\")).select(.Name)!;").is_empty());
}

#[test]
fn like_patterns_agree_with_literals() {
    let pats = ["%a%", "A_e%", "%(Live)%", "\\%%", "%\\_%", "%\\\\%", "[%", "%]", "*%", "?%"];
    for p in pats {
        let lit = run(&format!("M.Track.where(.Name.like(\"{}\")).order_by(.TrackId).select(.TrackId)!;", p.replace('\\', "\\\\")), &[]);
        let dynamic = run(&format!("M.Track.where(.Name.like(\"{}\" ++ \"\")).order_by(.TrackId).select(.TrackId)!;", p.replace('\\', "\\\\")), &[]);
        assert_eq!(lit, dynamic, "{p}");
    }
}

// ----- i32(), joining a query, views, row counts ---------------------------------------------------

#[test]
fn narrowing_to_i32_is_checked() {
    assert_eq!(run("M.Track.where(.TrackId == 1).select(i32(.Milliseconds) as a, i32(true) as b)!;", &[]), [vec![int(343719), int(1)]]);
    let c = comp("M.Track.where(.TrackId == 1).select(i32(.Milliseconds * 10000) as a)!;");
    assert!(exec(CHINOOK, &c, &[]).unwrap_err().contains("outside the range of i32"));
}

#[test]
fn joining_a_query() {
    let rows = run(
        "M.Album.all_rows().join(M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as n), (a, t) => a.AlbumId == t.AlbumId).order_by(.Track.n.desc(), .Album.AlbumId).select(.Album.Title, .Track.n).limit(2)!;",
        &[],
    );
    assert_eq!(rows, [vec![text("Greatest Hits"), int(57)], vec![text("Minha Historia"), int(34)]]);
    // foreign keys belong to tables, so a joined query needs its condition
    assert_eq!(codes("M.Track.all_rows().join(M.Album.where(.ArtistId == 1).select(.AlbumId)).select(.Track.Name)!;"), ["E0503"]);
    assert_eq!(codes("M.Album.all_rows().select((a) => (a.Title, M.Track.all_rows().join(M.Genre.where(.GenreId == a.AlbumId).select(.GenreId), (t, g) => t.GenreId == g.GenreId).select(count() as c) as n))!;"), ["E0356"]);
}

#[test]
fn views_can_be_dropped_and_recursive() {
    let db = copy("views");
    let body = "let rec view chain = M.Employee.where(.ReportsTo.is_null()).select(.EmployeeId, 0 as depth)
  .union_all(M.Employee.all_rows().join(chain, (e, c) => e.ReportsTo == c.EmployeeId).select((e, c) => (e.EmployeeId, c.depth + 1 as depth)))!;
chain.where(.depth == 2).order_by(.EmployeeId).select(.EmployeeId)!;";
    let rows = exec(&db, &comp_in(Path::new("/"), &db, body, 1), &[]).unwrap();
    assert_eq!(rows, [vec![int(3)], vec![int(4)], vec![int(5)], vec![int(7)], vec![int(8)]]);
    // the view is in the database with its types, and can be dropped
    let c = comp_in(Path::new("/"), &db, "M.chain.where(.depth == 0).select(.EmployeeId)!;\nM.chain.drop()!;", 1);
    assert_eq!(exec(&db, &c, &[]).unwrap(), Vec::<Vec<Value>>::new());
    let conn = Connection::open(&db).unwrap();
    let n: i64 = conn.query_row("SELECT count(*) FROM sqlite_schema WHERE type = 'view'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    // a view holds no rows: `.all_rows()` is redundant; truncating it is not possible
    let cv = |body: &str| comp_in(Path::new("/"), &db, &format!("let view v = M.Track.where(.TrackId < 5).select(.Name)!;\n{body}"), 1).diags.iter().map(|d| d.code_str()).collect::<Vec<_>>();
    assert_eq!(cv("M.v.all_rows().drop()!;"), ["E0306"]);
    assert_eq!(cv("M.v.truncate()!;"), ["E0336"]);
    assert_eq!(cv("M.v.drop()!;\nv.all_rows().select(.Name)!;"), ["E0201"]);
}

#[test]
fn computed_row_counts() {
    let c = comp("fn page(n: i64, size: i64) = M.Track.all_rows().order_by(.TrackId).select(.TrackId).limit(size).offset(n * size)!;");
    assert_eq!(exec(CHINOOK, &c, &[int(2), int(2)]).unwrap(), [vec![int(5)], vec![int(6)]]);
    assert_eq!(run("M.Track.all_rows().order_by(.TrackId).select(.TrackId).limit(1 + 1)!;", &[]), [vec![int(1)], vec![int(2)]]);
    assert_eq!(codes("M.Track.all_rows().select(.TrackId).limit(.TrackId)!;"), ["E0320"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(.Name.truncate(.TrackId) as n)!;"), ["E0320"]);
}

// ----- findings of the milestone-7 reviews --------------------------------------------------------

#[test]
fn local_cte_names_never_collide() {
    // the second expansion's `a` must not take the first expansion's `a_2`
    let rows = run(
        "fn f(q: Query<M.Album>, k: i64) {
  let a = q.select(.AlbumId);
  let a_2 = M.Album.where(.AlbumId == k).select(.AlbumId);
  M.Album.where(.AlbumId.in(a.all_rows().select(.AlbumId)) || .AlbumId.in(a_2.all_rows().select(.AlbumId))).select(.AlbumId)
}
f(M.Album.where(.AlbumId == 1), 2).union_all(f(M.Album.where(.AlbumId == 3), 4)).order_by(.AlbumId)!;",
        &[],
    );
    assert_eq!(rows, [vec![int(1)], vec![int(2)], vec![int(3)], vec![int(4)]]);
}

#[test]
fn subqueries_in_insert_values_stay_on_the_database() {
    // two database files (two names for one file are one database)
    let other = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m7_other_{}.sqlite", std::process::id()));
    std::fs::copy(CHINOOK, &other).unwrap();
    let src = format!("#A = sqlite(\"{CHINOOK}\");\n#B = sqlite(\"{}\");\n#allow(unenforced_types, \"x\");\nA.Genre.insert({{ GenreId: B.Genre.all_rows().select(count() as c) + 1000, Name: \"x\" }})!;\nB.Genre.where(.GenreId == 1).select(.Name)!;", other.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert_eq!(c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>(), ["E0204"]);
}

#[test]
fn raw_does_not_fix_a_key() {
    assert_eq!(codes("#allow(raw_sql, \"x\")\nM.Album.where(.AlbumId < 3).select((a) => (M.Track.where(.TrackId == raw<i64>(\"\\\"Track\\\".\\\"TrackId\\\"\")).select(.Name) as n))!;"), ["E0355"]);
}

#[test]
fn nested_subqueries_are_not_outer_references() {
    let rows = run(
        "fn n() {
  let a = M.Album.where((al) => M.Track.where((.AlbumId ?? 0) == al.AlbumId).select(count() as c) > 25).select(.AlbumId);
  a.all_rows().order_by(.AlbumId).select(.AlbumId)
}
n()!;",
        &[],
    );
    assert_eq!(rows, [vec![int(23)], vec![int(73)], vec![int(141)], vec![int(229)]]);
}

#[test]
fn recursive_steps_cannot_read_themselves_through_a_joined_query() {
    assert_eq!(
        codes("let rec chain = M.Employee.where(.ReportsTo.is_null()).select(.EmployeeId, 0 as depth)\n  .union_all(M.Employee.all_rows().join(chain.where(.depth < 5).select(.EmployeeId, .depth), (e, c) => e.ReportsTo == c.EmployeeId).select((e, c) => (e.EmployeeId, c.depth + 1 as depth)));\nchain.all_rows().select(.EmployeeId)!;"),
        ["E0342"]
    );
}

#[test]
fn let_columns_keep_their_collation() {
    let db = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m7_nocase_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&db);
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE CHECK (typeof(name) = 'text' AND instr(CAST(name AS BLOB), x'00') = 0)) STRICT; INSERT INTO p(name) VALUES ('a'), ('A'), ('b');").unwrap();
    drop(conn);
    let db = db.display().to_string();
    let body = "fn f() {
  let base = M.p.all_rows().select(.name);
  let g = base.all_rows().group_by(.name).select(.name, count() as c);
  g.where(.name.starts_with(\"A\")).select(.name, .c)
}
f()!;";
    let r0 = exec(&db, &comp_in(Path::new("/"), &db, body, 0), &[]).unwrap();
    for opt in [1, 2] {
        assert_eq!(exec(&db, &comp_in(Path::new("/"), &db, body, opt), &[]).unwrap(), r0, "-O{opt}");
    }
}

#[test]
fn raw_calls_only_deterministic_scalar_functions() {
    for sql in ["[max]({})", "`sum`({})", "\\\"count\\\"({})", "median({})", "json(jsonb_group_array({}))", "random() + {}", "(VALUES({}),(2))", "{} IN Album", "{} IN json_each('[1]')", "#a + {}"] {
        let c = comp(&format!("#allow(raw_sql, \"x\")\nM.Track.all_rows().select(.Name, raw<i64>(\"{sql}\", .TrackId) as x)!;"));
        assert!(c.diags.iter().any(|d| d.code_str() == "E0357"), "{sql}: {:?}", c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>());
    }
    let rows = run("#allow(raw_sql, \"x\")\nM.Track.where(.TrackId < 3).order_by(.TrackId).select(raw<i64>(\"abs({}) + length(CAST({} AS TEXT))\", 0 - .TrackId, .TrackId) as x)!;", &[]);
    assert_eq!(rows, [vec![int(2)], vec![int(3)]]);
}

#[test]
fn nested_imports_and_file_ends() {
    let dir = module_dir(
        "nested",
        &[("a/b.yql", "use \"c/d.yql\";\n"), ("a/c/d.yql", "#D = sqlite(\"db.sqlite\");\nfn one() = 1;\n"), ("a/c/db.sqlite", ""), ("e.yql", "fn f() = (1\n")],
    );
    std::fs::copy(CHINOOK, dir.join("a/c/db.sqlite")).unwrap();
    let (c, src) = compile_main(&dir, "use \"a/b.yql\";\nD.Genre.where(.GenreId == one()).select(.GenreId)!;\n");
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "main.yql", &src, false, false));
    // an error at the end of a file is reported in that file, not at the start of the next
    let (c, src) = compile_main(&dir, "use \"e.yql\";\nuse \"a/b.yql\";\n");
    let shown = yqlc::render_human(&c, "main.yql", &src, false, false);
    assert!(shown.contains("--> e.yql:"), "{shown}");
}

#[test]
fn use_as_puts_definitions_under_a_name() {
    let lib = format!(
        "#M = sqlite(\"{CHINOOK}\");\nuse \"./inner.yql\" as inner;\nalias long = .Milliseconds > 1000000;\ntype OnlyName = {{ Name: String<200> }};\nlet longest = M.Track.where(long).select(.Name, .Milliseconds);\n#allow(unenforced_types, \"x\")\nfn names(q: Query<M.Track>) = q.select(.Name);\n#allow(unenforced_types, \"x\")\nfn count_long() -> i64 = M.Track.where(long).select(count() as n)!;\nfn twice(x: i64) = inner.double(x);\n"
    );
    let dir = module_dir(
        "as",
        &[
            ("lib/db.yql", lib.as_str()),
            ("lib/inner.yql", "fn double(x: i64) = x * 2;\n"),
        ],
    );
    // the main file has its own `long`, `M` and `names`: no clash with the library's
    let main = "use \"./lib/db.yql\" as lib;\n#M = sqlite(\"../../../test_db/Chinook_Sqlite.sqlite\");\nalias long = .Milliseconds > 10;\nfn names() = 1;\n\
                #allow(unenforced_types, \"x\")\nlib.names(lib.M.Track.where(lib.long)).order_by(.Name).limit(1)!;\n\
                #allow(unenforced_types, \"x\")\nlib.longest.all_rows().order_by(.Name).limit(1).select(.Name)!;\n\
                fn first(q: Query<lib.OnlyName>) -> Query<lib.OnlyName> = q.where(.Name.len() > 0);\n\
                #allow(unenforced_types, \"x\")\nfirst(lib.M.Track.where(.TrackId == lib.twice(1)).select(.Name)).select(.Name)!;\n\
                #allow(unenforced_types, \"x\")\nlib.M.Track.where(.TrackId == lib.inner.double(2)).select(.Name)!;\n";
    let (c, src) = compile_main(&dir, &main.replace("../../../test_db/Chinook_Sqlite.sqlite", CHINOOK));
    let unused: Vec<String> = c.diags.iter().map(|d| d.code_str()).filter(|c| c != "unused_alias" && c != "unused_fn" && c != "unused_db").collect();
    assert!(unused.is_empty(), "{}", yqlc::render_human(&c, "main.yql", &src, false, false));
    let lib_out = c.outputs.iter().find(|o| o.name == "lib.M").expect("the library's database");
    assert!(lib_out.sql.contains("-- name: lib_count_long :one"), "{}", lib_out.sql);
    // a name bound by a lambda hides the namespace
    let (c, _) = compile_main(&dir, "use \"./lib/db.yql\" as lib;\n#allow(unenforced_types, \"x\")\nlib.M.Track.where(lib => lib.TrackId == 1).select(.Name)!;\n");
    assert!(c.diags.iter().all(|d| d.code_str() != "E0203"), "{:?}", c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>());
    // the namespace's name is taken
    let (c, _) = compile_main(&dir, "use \"./lib/db.yql\" as lib;\nalias lib = .TrackId > 1;\n");
    assert!(c.diags.iter().any(|d| d.code_str() == "E0205"));
    // without the name, the definitions are not visible
    let (c, _) = compile_main(&dir, "use \"./lib/db.yql\" as lib;\nlongest.all_rows().select(.Name)!;\n");
    assert!(c.diags.iter().any(|d| d.code_str() == "E0203"));
    // the same file with and without a name, and under two names
    let (c, src) = compile_main(&dir, "use \"./lib/inner.yql\";\nuse \"./lib/inner.yql\" as a;\nuse \"./lib/inner.yql\" as b;\nfn f(x: i64) = double(x) + a.double(x) + b.double(x);\n");
    assert!(c.diags.iter().all(|d| d.severity != yqlc::diag::Severity::Error), "{}", yqlc::render_human(&c, "main.yql", &src, false, false));
    // two exports with one name
    let dir2 = module_dir("as2", &[("l.yql", &format!("#M = sqlite(\"{CHINOOK}\");\nfn f() -> i64 = M.Genre.where(.GenreId == 1).select(count() as n)!;\n"))]);
    let (c, _) = compile_main(&dir2, "use \"./l.yql\" as l;\nfn l_f() -> i64 = l.M.Genre.where(.GenreId == 2).select(count() as n)!;\n");
    assert!(c.diags.iter().any(|d| d.code_str() == "E0205"), "{:?}", c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>());
}

#[test]
fn namespaces_belong_to_their_file() {
    let dir = module_dir(
        "ns2",
        &[
            ("lib/db.yql", &format!("#M = sqlite(\"{CHINOOK}\");\nuse \"./inner.yql\" as inner;\nfn twice(x: i64) = inner.double(x);\n")),
            ("lib/inner.yql", "fn double(x: i64) = x * 2;\n"),
            ("c.yql", "fn only_c(x: i64) = x + 100;\nfn double(x: i64) = x * 3;\n"),
            ("b.yql", "use \"./lib/db.yql\" as lib;\nfn bf(x: i64) = lib.inner.double(x);\n"),
            ("b2.yql", "use \"./c.yql\" as lib;\nfn b2f(x: i64) = lib.only_c(x) + lib.double(x);\n"),
        ],
    );
    let ok = |main: &str| {
        let (c, src) = compile_main(&dir, main);
        assert!(c.diags.iter().all(|d| d.severity != yqlc::diag::Severity::Error), "{}", yqlc::render_human(&c, "main.yql", &src, false, false));
        c
    };
    // the same file in the same namespace twice: nested namespaces still reachable, in both orders
    ok("use \"./b.yql\";\nuse \"./lib/db.yql\" as lib;\nfn g(x: i64) = lib.inner.double(x) + bf(x);\n");
    ok("use \"./lib/db.yql\" as lib;\nuse \"./b.yql\";\nfn g(x: i64) = lib.inner.double(x) + bf(x);\n");
    // another file's `lib` is another library: no clash, and no leak
    ok("use \"./b2.yql\";\nuse \"./lib/db.yql\" as lib;\nfn g(x: i64) = lib.twice(x) + b2f(x);\n");
    let (c, _) = compile_main(&dir, "use \"./b2.yql\";\nuse \"./lib/db.yql\" as lib;\nfn g(x: i64) = lib.only_c(x);\ng(1)!;\n");
    assert!(c.diags.iter().any(|d| d.code_str() == "E0203"));
    // a transaction and a trigger on a database of the namespace
    ok("use \"./lib/db.yql\" as lib;\nlib.M.tx {\n    lib.M.Genre.where(.GenreId == 1).update({ Name: \"x\" })!;\n}\nlet trigger tg = lib.M.Genre.after_insert().run(new => { lib.M.Genre.where(.GenreId == new.GenreId + lib.twice(1)).delete()!; })!;\n");
    // a local alias named like the namespace sees the namespace in its own value
    ok(&format!("use \"./lib/db.yql\" as lib;\n#N = sqlite(\"{CHINOOK}\");\nfn f() -> i64 {{\n    alias lib = lib.twice(2);\n    N.Genre.where(.GenreId == lib).select(count() as n)!\n}}\n"));
}

#[test]
fn namespaced_files_keep_their_diagnostics_and_share_databases() {
    let dir = module_dir(
        "ns3",
        &[
            ("db.yql", &format!("#M = sqlite(\"{CHINOOK}\");\n")),
            ("lib/l.yql", "use \"../db.yql\";\nalias longish = .Milliseconds > 1;\nfn f(longish: i64) = longish;\n#allow(unenforced_types, \"x\")\nfn g() = M.Track.where(longis).select(.Name);\n#allow(unenforced_types, \"x\")\nfn h() = M.Track.where(.TrackId == 1).select(.Name);\n"),
        ],
    );
    let (c, src) = compile_main(&dir, "use \"./db.yql\";\nuse \"./lib/l.yql\" as lib;\n#allow(unenforced_types, \"x\")\nM.Track.all_rows().join(lib.h(), (t, x) => t.Name == x.Name).select((t, x) => (t.TrackId, x.Name as n))!;\nlib.g()!;\n");
    let shown = yqlc::render_human(&c, "main.yql", &src, false, false);
    // a typo in the library: the suggestion is in the library's own names
    assert!(shown.contains("cannot find `longis`") && shown.contains("did you mean `longish`?"), "{shown}");
    // a parameter named like the library's alias hides it
    assert!(c.diags.iter().any(|d| d.code_str() == "shadowed_binding"), "{shown}");
    // `M` and the library's `lib.M` (the same file) are one database: no cross-database error
    assert!(c.diags.iter().all(|d| d.code_str() != "E0204"), "{shown}");
    let (c, src) = compile_main(&dir, "use \"./db.yql\";\nuse \"./lib/l.yql\" as lib2;\n");
    let _ = src;
    assert!(c.diags.iter().all(|d| d.severity != yqlc::diag::Severity::Error));
}

#[test]
fn two_names_for_one_database_are_one_database() {
    let dir = module_dir("samedb", &[("README", "")]);
    let (c, src) = compile_main(&dir, &format!("#A = sqlite(\"{CHINOOK}\");\n#B = sqlite(\"{CHINOOK}\");\n#allow(unenforced_types, \"x\")\nA.Track.where(.TrackId == 1).join(B.Album).select(.Album.Title)!;\n"));
    assert!(c.diags.iter().all(|d| d.severity != yqlc::diag::Severity::Error), "{}", yqlc::render_human(&c, "main.yql", &src, false, false));
    assert_eq!(c.outputs.len(), 1);
}
