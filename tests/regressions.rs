//! One test per bug found in review, so none of them can come back.
use rusqlite::Connection;
use rusqlite::types::Value;
use std::path::PathBuf;
use yqlc::{Compiled, FsLoader, Options, compile};

fn chinook() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite").to_string()
}

fn comp(body: &str) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\");\n#allow(unenforced_types, \"Chinook's data is trusted in these tests\");\n{body}\n", chinook());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    (c, src)
}

fn codes(body: &str) -> Vec<String> {
    comp(body).0.diags.iter().map(|d| d.code_str()).collect()
}

fn sql(body: &str) -> String {
    let (c, src) = comp(body);
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    c.outputs[0].sql.lines().filter(|l| !l.starts_with("--") && !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn rows(body: &str) -> Vec<Vec<Value>> {
    let q = sql(body);
    let conn = Connection::open(chinook()).unwrap();
    let mut st = conn.prepare(&q).unwrap();
    let n = st.column_count();
    st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap()
}

/// The replacement text of the first suggestion with the given message prefix.
fn fix(body: &str, msg: &str) -> String {
    let (c, _) = comp(body);
    c.diags.iter().flat_map(|d| d.helps.iter()).find(|h| h.msg.starts_with(msg)).and_then(|h| h.suggestion.clone()).map(|s| s.replacement).unwrap_or_else(|| panic!("no fix `{msg}`"))
}

#[test]
fn constant_order_keys_are_rejected() {
    // `ORDER BY 1` would silently mean "the first output column"
    assert_eq!(codes("M.Track.where(.TrackId < 5).order_by(1).select(.Name)!;"), ["E0320"]);
    assert_eq!(codes("M.Track.where(.TrackId < 5).order_by(1 + 1).select(.Name)!;"), ["E0320"]);
    assert_eq!(codes("M.Track.where(.TrackId < 5).order_by(-1).select(.Name)!;"), ["E0320"]);
}

#[test]
fn always_true_filters_cannot_bypass_all_rows() {
    assert_eq!(codes("M.Track.where(true).all_cols()!;"), ["E0320"]);
    assert_eq!(codes("alias yes = true;\nM.Track.where(yes).all_cols()!;"), ["E0320"]);
    for cond in [".TrackId > 0 || true", ".TrackId == .TrackId", ".Name.ends_with(\"\")", ".Name.contains(\"\")", ".Name.like(\"%\")", ".TrackId > 5 || !(.TrackId > 5)", ".TrackId.is_some()"] {
        let c = codes(&format!("M.Track.where({cond}).select(.Name)!;"));
        assert!(c.contains(&"E0321".to_string()), "{cond}: {c:?}");
    }
    // a contradiction is suspicious but not unsafe
    assert_eq!(codes("M.Track.where(.TrackId != .TrackId).select(.Name)!;"), ["contradiction"]);
}

#[test]
fn long_chains_are_limited_instead_of_crashing() {
    let long = vec![".TrackId"; 2000].join(" + ");
    assert!(codes(&format!("M.Track.where({long} > 0).select(.Name)!;")).contains(&"E0101".to_string()));
    let methods = ".lower()".repeat(5000);
    assert!(codes(&format!("M.Track.where(.Name{methods} == \"x\").select(.Name)!;")).contains(&"E0101".to_string()));
    let limits = ".limit(1)".repeat(100_000);
    assert!(codes(&format!("M.Track.all_rows(){limits}.select(.Name)!;")).contains(&"E0101".to_string()));
}

#[test]
fn deepest_allowed_expression_compiles_on_a_normal_stack() {
    // the CLI runs on a 256 MB stack; make sure the limit also fits an 8 MB main-thread stack
    let h = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let n = yqlc::parser::MAX_DEPTH - 10;
            let long = vec![".TrackId"; n].join(" + ");
            sql(&format!("#allow(non_sargable, \"t\")\nM.Track.where({long} > 0).select(.Name)!;"))
        })
        .unwrap();
    assert!(h.join().unwrap().contains("WHERE"));
}

#[test]
fn nested_floor_division_stays_small_and_correct() {
    let q = format!("M.Track.where(.TrackId == 1).select((0 - .Milliseconds){} as x)!;", " // 2".repeat(16));
    let s = sql(&q);
    assert!(s.len() < 5000, "SQL grew to {} bytes", s.len());
    let got = rows(&q);
    let ms: i64 = 343719;
    let mut want = -ms;
    for _ in 0..16 {
        want = want.div_euclid(2);
    }
    assert_eq!(got[0][0], Value::Integer(want));
}

#[test]
fn nested_constant_overflow_is_caught() {
    for e in ["9223372036854775807 - 1 + 2", "- -9223372036854775808", "-(-9223372036854775807 - 1)", "(2147483647i32 - 1i32) + 2i32", "abs(-9223372036854775808)"] {
        assert_eq!(codes(&format!("M.Track.where(.TrackId == 1).select({e} as x)!;")), ["E0313"], "{e}");
    }
    // i64::MIN % -1 is 0, not an overflow
    assert_eq!(rows("M.Track.where(.TrackId == 1).select(-9223372036854775808 % -1 as x)!;")[0][0], Value::Integer(0));
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(.Milliseconds / (1 - 1) as x)!;"), ["E0317"]);
}

#[test]
fn suggestions_keep_precedence() {
    assert_eq!(fix("M.Track.where(!(.TrackId > 5) == null).select(.Name)!;", "to check"), "(!(.TrackId > 5)).is_null()");
    assert_eq!(fix("M.Track.where(i64(.TrackId + 1) * 2 > 5).select(.Name)!;", "remove the conversion"), "(.TrackId + 1)");
    assert_eq!(fix("M.Track.where(.UnitPrice > - 5).select(.Name)!;", "write the literal"), "-5d");
    assert_eq!(fix("M.Track.where(.UnitPrice > 0.99).select(.Name)!;", "write the literal"), "0.99d");
}

#[test]
fn alias_of_a_table_gets_the_fix_at_the_use_site() {
    let (c, src) = comp("alias t = M.Track;\nt.where(.TrackId == 1).all_cols()!;\nt.select(.Name)!;");
    let d = c.diags.iter().find(|d| d.code_str() == "E0304").unwrap();
    let span = d.primary_span().unwrap();
    assert_eq!(&src[span], "t");
    // an alias that already applies methods gets no machine-applicable fix
    let (c, _) = comp("alias t = M.Track.order_by(.Name);\nt.select(.Name)!;");
    let d = c.diags.iter().find(|d| d.code_str() == "E0304").unwrap();
    assert!(d.helps.iter().all(|h| h.suggestion.as_ref().is_none_or(|s| s.applicability != yqlc::diag::Applicability::MachineApplicable)));
}

#[test]
fn lint_attributes_scope_correctly() {
    // a lint inside an alias body follows the alias' attributes
    assert!(codes("#allow(useless_null_check, \"known\")\nalias a = .TrackId.is_some() && .TrackId > 1;\nM.Track.where(a).select(.Name)!;").is_empty());
    // an item attribute directly before a file-wide one has nothing to apply to
    assert_eq!(codes("#allow(useless_null_check, \"r\")\n#warn(float_equality);\nM.Track.where(.TrackId == 1).select(.Name)!;"), ["E0703"]);
    // a broken attribute does not swallow the next statement
    let c = codes("#allow(float_equality, \"a\", \"b\")\nM.Track.select(.Name)!;");
    assert!(c.contains(&"E0101".to_string()) && c.contains(&"E0304".to_string()), "{c:?}");
}

#[test]
fn division_before_a_comment_is_not_floor_division() {
    assert!(sql("M.Track.where(.TrackId == 1).select(.Milliseconds / /* to seconds */ 1000 as s)!;").contains("/ 1000"));
}

#[test]
fn datetime_literals_are_canonical() {
    let a = rows("M.Invoice.where(.InvoiceDate == datetime\"2021-01-01T00:00:00.000\").select(.InvoiceId)!;");
    let b = rows("M.Invoice.where(.InvoiceDate == datetime\"2021-01-01T00:00:00\").select(.InvoiceId)!;");
    assert_eq!(a, b);
}

#[test]
fn no_follow_on_errors() {
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(String(1e20) as s)!;"), ["E0003"]);
    assert_eq!(codes("type x = M.Track;\nx.select(.Name)!;"), ["E0101"]);
    assert_eq!(codes("alias a = b;\nalias b = .TrackId > 1;\nM.Track.where(a).select(.Name)!;"), ["E0203"]);
}

#[test]
fn unsupported_syntax_says_so() {
    assert!(codes("M.Track.all_rows().select(row_number(order_by: .Name) as n)!;").contains(&"E0308".to_string()));
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(.Name.truncate(.TrackId) as n)!;"), ["E0320"]);
}

#[test]
fn did_you_mean_is_not_reckless() {
    let (c, _) = comp("M.Genre.where(.GenreId == 1).select(.é)!;");
    assert!(c.diags[0].helps.iter().all(|h| h.suggestion.is_none()), "{:?}", c.diags[0]);
    let (c, _) = comp("M.Genre.where(.GenreId == 1).select(.Nmae)!;");
    let s = c.diags[0].helps[0].suggestion.as_ref().unwrap();
    assert_eq!(s.applicability, yqlc::diag::Applicability::MaybeIncorrect);
}

#[test]
fn trim_strips_all_ascii_whitespace() {
    let got = rows("M.Genre.where(.GenreId == 1).select(\"\\t\\n x \\r\".trim() as t)!;");
    assert_eq!(got[0][0], Value::Text("x".into()));
}

#[test]
fn file_names_cannot_inject_sql() {
    let src = format!("#M = sqlite(\"{}\");\nM.Genre.where(.GenreId == 1).select(.Name)!;\n", chinook());
    let c = compile(&src, "inj\nDROP TABLE T;\n.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert!(c.outputs[0].sql.lines().all(|l| l.starts_with("--") || l.is_empty() || l.starts_with("SELECT")), "{}", c.outputs[0].sql);
}

#[test]
fn output_cannot_overwrite_inputs() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("overwrite");
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("t.db");
    Connection::open(&db).unwrap().execute_batch("CREATE TABLE IF NOT EXISTS T (id INTEGER PRIMARY KEY);").unwrap();
    let input = dir.join("x.yql");
    std::fs::write(&input, "#D = sqlite(\"t.db\");\nD.T.where(.id == 1).all_cols()!;\n").unwrap();
    let src = std::fs::read_to_string(&input).unwrap();
    let c = compile(&src, "x.yql", &FsLoader { base_dir: dir.clone() }, &Options::default());
    assert!(c.diags.is_empty());
    for target in [&db, &input] {
        let t: Vec<PathBuf> = yqlc::output_paths(Some(target), &c.outputs).unwrap().into_iter().map(|(p, _)| p).collect();
        assert!(yqlc::check_output_targets(&t, &input, &dir, &c.outputs).is_err(), "{}", target.display());
    }
    let ok: Vec<PathBuf> = yqlc::output_paths(Some(&dir.join("out.sql")), &c.outputs).unwrap().into_iter().map(|(p, _)| p).collect();
    assert!(yqlc::check_output_targets(&ok, &input, &dir, &c.outputs).is_ok());
}

#[test]
fn generated_columns_are_usable() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let db = dir.join("gen.sqlite");
    let _ = std::fs::remove_file(&db);
    Connection::open(&db).unwrap().execute_batch("CREATE TABLE G (a INTEGER NOT NULL, b INTEGER GENERATED ALWAYS AS (a * 2)); INSERT INTO G (a) VALUES (3);").unwrap();
    let src = format!("#D = sqlite(\"{}\");\nD.G.where((.b ?? 0) == 6).select(.a)!;\n", db.display());
    let c = compile(&src, "g.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert!(c.diags.is_empty(), "{:?}", c.diags);
}

#[test]
fn constant_decimals_are_exact() {
    // SQLite would say 0.1 + 0.2 != 0.3; yqlc computes constants exactly at every -O level
    assert_eq!(rows("M.Genre.where(.GenreId == 1).select(0.1d + 0.2d == 0.3d as eq, 0.99d * 3d as p)!;")[0], vec![Value::Integer(1), Value::Real(2.97)]);
    assert!(sql("M.Genre.where(.GenreId == 1).select(-(0.1d + 0.2d) as x)!;").contains("-0.3"));
}

#[test]
fn decimal_arithmetic_on_columns_warns_once() {
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(.UnitPrice * 3d + .UnitPrice as p)!;"), ["inexact_decimal"]);
    assert!(codes("#allow(inexact_decimal, \"rounded for display\")\nM.Track.where(.TrackId == 1).select(.UnitPrice * 3d as p)!;").is_empty());
    // comparing a column with a literal involves no arithmetic
    assert!(codes("M.Track.where(.UnitPrice == 0.99d).select(.Name)!;").is_empty());
}

#[test]
fn case_mapping_on_sqlite_warns_unless_ascii_literal() {
    assert_eq!(codes("M.Track.where(.Name.lower() == \"x\").select(.Name)!;"), ["ascii_case_mapping"]);
    assert_eq!(codes("M.Track.where(.Name == \"É\".upper()).select(.Name)!;"), ["ascii_case_mapping"]);
    assert!(codes("M.Track.where(.Name == \"abc\".upper()).select(.Name)!;").is_empty());
}

// --- spec/compiler mismatches found while rewriting the book ---

#[test]
fn constant_decimal_division_is_exact_when_it_ends() {
    assert_eq!(sql("M.Track.where(.TrackId == 1).select(1d / 4d as a, 0.9d / 0.3d as b)!;"), "SELECT 0.25 AS \"a\", 3 AS \"b\" FROM \"Track\" WHERE \"Track\".\"TrackId\" = 1;");
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(1d / 3d as a)!;"), vec!["inexact_decimal"]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(1d / 0d as a)!;"), vec!["E0317"]);
}

#[test]
fn pedantic_directive_enables_pedantic_lints() {
    let f = "fn t(id: i64) = M.Track.where(.TrackId == id).select(.Name)!;";
    assert!(codes(f).is_empty());
    assert_eq!(codes(&format!("#pedantic;\n{f}")), vec!["missing_doc"]);
    assert!(codes(&format!("#pedantic;\n#allow(missing_doc, \"internal\");\n{f}")).is_empty());
}

#[test]
fn exported_fns_are_never_impact_counted() {
    let (c, _) = comp("fn wipe() = M.Genre.where(.GenreId > 1000).delete()!;");
    assert!(c.diags.is_empty(), "{:?}", c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>());
}

#[test]
fn insert_of_one_record_returns_exactly_one_row() {
    let f = |ret: &str, tail: &str| codes(&format!("fn add(id: i64) -> {ret} = M.Genre.insert({{ GenreId: id, Name: \"x\" }}){tail}.returning(.GenreId)!;"));
    assert!(f("i64", "").is_empty());
    assert_eq!(f("i64?", ""), vec!["E0327"]);
    assert!(f("i64?", ".on_conflict(.GenreId).ignore()").is_empty());
    assert_eq!(f("i64", ".on_conflict(.GenreId).ignore()"), vec!["E0327"]);
}

#[test]
fn table_name_as_a_type_suggests_query() {
    assert_eq!(fix("fn f(q: Query<Track>) -> Track = q.where(.TrackId > 1);\nf(M.Track).select(.Name)!;", "write `Query<Track>`"), "Query<Track>");
    // the definition's error is enough; no "unused" on top
    assert_eq!(codes("fn x(q: M.Track) = q;"), vec!["E0208"]);
}

#[test]
fn coalesce_precedence_gets_parentheses() {
    assert_eq!(fix("M.Track.where(.Composer ?? \"x\" == \"y\").select(.Name)!;", "add parentheses"), "(.Composer ?? \"x\") == \"y\"");
}

#[test]
fn blank_allow_reason_is_replaced() {
    assert_eq!(fix("#allow(cross_join, \"  \")\nM.Genre.all_rows().cross_join(M.MediaType).select(.Genre.GenreId)!;", "add a reason"), ", \"<why this is fine>\"");
    let (c, src) = comp("#allow(cross_join, \"  \")\nM.Genre.all_rows().cross_join(M.MediaType).select(.Genre.GenreId)!;");
    let s = c.diags.iter().flat_map(|d| &d.helps).find_map(|h| h.suggestion.clone()).unwrap();
    assert_eq!(&src[s.span], ", \"  \"");
}

#[test]
fn numeric_mismatch_converts_the_non_literal_side() {
    assert_eq!(fix("M.Track.where(.Milliseconds + 1.5 > 5.0).select(.Name)!;", "convert explicitly"), "f64(.Milliseconds)");
    assert_eq!(fix("M.Track.where(.Milliseconds + 1.0 > 5).select(.Name)!;", "write the literal"), "1");
}

#[test]
fn uuid_literals_are_lowercased() {
    assert!(sql("M.Track.where(.TrackId == 1).select(uuid\"0F8FAD5B-D9CB-469F-A165-70867728950E\" as u)!;").contains("'0f8fad5b-d9cb-469f-a165-70867728950e'"));
}

#[test]
fn truncate_errors_talk_about_lengths() {
    let (c, _) = comp("M.Track.where(.TrackId == 1).select(.Name.truncate(-1) as n)!;");
    assert_eq!(c.diags[0].message, "lengths cannot be negative");
}

#[test]
fn whole_table_aggregate_is_one_row() {
    let label = |body: &str| comp(body).0.outputs[0].sql.lines().find(|l| l.starts_with("-- name:")).unwrap().to_string();
    assert_eq!(label("fn s(c: i64) = M.Invoice.where(.CustomerId == c).select(count() as n)!;"), "-- name: s :one");
    assert!(codes("fn s(c: i64) -> i64 = M.Invoice.where(.CustomerId == c).select(count() as n)!;").is_empty());
    assert_eq!(codes("fn s(c: i64) -> i64? = M.Invoice.where(.CustomerId == c).select(count() as n)!;"), vec!["E0327"]);
    assert_eq!(label("fn s(c: i64) = M.Invoice.where(.CustomerId == c).group_by(.BillingCity).select(count() as n)!;"), "-- name: s :many");
}

// ----- M10 review: CHECK constraints, enums and ranges -------------------------------------------

/// A database with only the given schema, and the SQL of `body` compiled against it.
fn on_custom(schema: &str, body: &str) -> (PathBuf, Compiled, String) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("reg10_{}_{}.sqlite", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(schema).unwrap();
    let src = format!("#Db = sqlite(\"{}\");\n#allow(unenforced_types, \"trusted\");\n{body}\n", p.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    (p, c, src)
}

fn custom_codes(schema: &str, body: &str) -> Vec<String> {
    let (p, c, _) = on_custom(schema, body);
    let _ = std::fs::remove_file(p);
    c.diags.iter().filter(|d| d.severity != yqlc::diag::Severity::Info).map(|d| d.code_str()).collect()
}

/// Statements of a compiled file (a statement may span lines).
fn stmts_of(c: &Compiled) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for l in c.outputs[0].sql.lines() {
        if l.starts_with("--") || l.is_empty() {
            continue;
        }
        cur.push_str(l);
        cur.push('\n');
        if l.ends_with(';') {
            out.push(std::mem::take(&mut cur));
        }
    }
    out
}

#[test]
fn before_triggers_trust_no_check_on_new() {
    // SQLite has not checked `new` before the row is stored: no range, and its values are guarded
    let schema = "CREATE TABLE T (id INTEGER PRIMARY KEY, qty INTEGER NOT NULL CHECK (typeof(qty) = 'integer') CHECK (qty BETWEEN 0 AND 1000));
                  CREATE TABLE Log (v INTEGER NOT NULL CHECK (typeof(v) = 'integer'));";
    let (p, c, src) = on_custom(schema, "let trigger tr = Db.T.before_insert().run(new => { Db.Log.insert({ v: new.qty * 1000000000000000 })!; })!;");
    assert!(c.diags.iter().all(|d| d.severity == yqlc::diag::Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let conn = Connection::open(&p).unwrap();
    for s in stmts_of(&c) {
        conn.execute_batch(&s).unwrap();
    }
    let e = conn.execute_batch("INSERT OR IGNORE INTO T (qty) VALUES (100000)").unwrap_err();
    assert!(e.to_string().contains("yqlc: integer overflow"), "{e}");
    assert_eq!(conn.query_row("SELECT count(*) FROM Log", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    // after the row is stored, the checks have passed and the range holds
    let (p2, c2, _) = on_custom(schema, "let trigger tr = Db.T.after_insert().run(new => { Db.Log.insert({ v: new.qty * 1000 })!; })!;");
    assert!(!c2.outputs[0].sql.contains("integer overflow"));
    let _ = (std::fs::remove_file(p), std::fs::remove_file(p2));
}

#[test]
fn abs_of_an_i32_is_checked_to_stay_an_i32() {
    let (p, c, _) = on_custom("CREATE TABLE I (id INTEGER PRIMARY KEY);", "fn f(a: i32, b: i32) = Db.I.all_rows().select(abs(a) - abs(b) as d, abs(a) as x)!;");
    let q = stmts_of(&c).pop().unwrap();
    let conn = Connection::open(&p).unwrap();
    conn.execute_batch("INSERT INTO I VALUES (1)").unwrap();
    let r = conn.query_row(&q, [-2147483648i64, 0], |r| r.get::<_, i64>(0));
    assert!(r.unwrap_err().to_string().contains("yqlc: integer overflow (i32)"));
    let _ = std::fs::remove_file(p);
}

#[test]
fn enum_conversion_compares_as_binary() {
    let schema = "CREATE TABLE U (id INTEGER PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE CHECK (typeof(name) = 'text'));";
    let (p, c, src) = on_custom(schema, "type S = enum(\"open\", \"closed\");\nDb.U.all_rows().select(S(.name) as s, match S(.name) ?? \"closed\" { \"open\" => 1, \"closed\" => 2 } as k)!;");
    assert!(c.diags.iter().all(|d| d.severity == yqlc::diag::Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let conn = Connection::open(&p).unwrap();
    conn.execute_batch("INSERT INTO U VALUES (1, 'OPEN'), (2, 'open')").unwrap();
    let q = stmts_of(&c).pop().unwrap();
    let got: Vec<(Option<String>, i64)> = conn.prepare(&q).unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    assert_eq!(got, [(None, 2), (Some("open".into()), 1)]);
    let _ = std::fs::remove_file(p);
}

#[test]
fn merged_text_types_keep_enums_honest() {
    let schema = "CREATE TABLE V (id INTEGER PRIMARY KEY, st TEXT NOT NULL CHECK (st IN ('open', 'closed')), name TEXT NOT NULL CHECK (typeof(name) = 'text'));
                  CREATE TABLE W (id INTEGER PRIMARY KEY, st TEXT NOT NULL CHECK (st IN ('open', 'closed')));";
    // the default of lag, the arguments of greatest / least, and the parts of a union are all values
    for body in [
        "Db.W.insert(Db.V.all_rows().select(.id, lag(.st, 1, \"bogus\").over(order_by: .id) as st))!;",
        "Db.W.insert(Db.V.all_rows().select(.id + 10 as id, greatest(.st, \"zzz\") as st))!;",
        "Db.W.insert(Db.V.all_rows().select(.id + 10 as id, least(\"aaa\", .st) as st))!;",
        "Db.W.insert(Db.V.all_rows().select(.id, .st).union(Db.V.all_rows().select(.id + 100 as id, .name as st)))!;",
    ] {
        assert_eq!(custom_codes(schema, body), ["E0301"], "{body}");
    }
    assert!(custom_codes(schema, "Db.W.insert(Db.V.all_rows().select(.id + 10 as id, greatest(.st, \"closed\") as st))!;").is_empty());
}

#[test]
fn keys_with_their_own_conflict_clause_may_repeat_in_an_insert() {
    let schema = "CREATE TABLE K (id INTEGER PRIMARY KEY, code INTEGER NOT NULL UNIQUE ON CONFLICT REPLACE CHECK (typeof(code) = 'integer'), v INTEGER NOT NULL CHECK (typeof(v) = 'integer'));";
    assert!(custom_codes(schema, "Db.K.insert([{ code: 1, v: 1 }, { code: 1, v: 2 }])!;").is_empty());
    // a trigger may skip a row (RAISE(IGNORE)) or change it: the database decides
    let trig = "CREATE TABLE C (id INTEGER PRIMARY KEY, n INTEGER NOT NULL CHECK (n >= 0));
                CREATE TRIGGER fix BEFORE INSERT ON C WHEN new.n < 0 BEGIN SELECT RAISE(IGNORE); END;";
    assert!(custom_codes(trig, "Db.C.insert({ n: -1 })!;").is_empty());
    assert!(custom_codes(trig, "Db.C.insert([{ id: 1, n: 1 }, { id: 1, n: 2 }])!;").is_empty());
}

#[test]
fn a_function_named_like_a_column_is_not_a_use_of_it() {
    assert_eq!(codes("M.create table Ev { id: i64 @pk @auto, date: Date?, other: Date? }!;\nM.Ev.drop_column(.date)!;"), ["drop_in_script"]);
}

#[test]
fn an_enum_column_narrowed_by_a_check_reads_back_the_same() {
    // `@check(.st == "open")` leaves one value, in the model and in the database
    let (c, _) = comp("type S = enum(\"open\", \"closed\");\nM.create table Nar { id: i64 @pk @auto, st: S @check(.st == \"open\") }!;\nM.Nar.all_rows().select(match .st { \"open\" => 1, \"closed\" => 2 } as k)!;");
    assert!(c.diags.iter().any(|d| d.code_str() == "E0359"), "{:?}", c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>());
}

#[test]
fn non_ascii_text_is_not_ordered_by_its_utf8_bytes() {
    // a UTF-16 database orders it differently: leave the decision to the database
    assert!(custom_codes("PRAGMA encoding = 'UTF-16le'; CREATE TABLE S (id INTEGER PRIMARY KEY, s TEXT NOT NULL CHECK (s < 'b'));", "Db.S.insert({ s: \"Ā\" })!;").is_empty());
    assert_eq!(custom_codes("CREATE TABLE S (id INTEGER PRIMARY KEY, s TEXT NOT NULL CHECK (s < 'b'));", "Db.S.insert({ s: \"c\" })!;"), ["E0360"]);
}

#[test]
fn arithmetic_in_a_check_keeps_its_overflow_check() {
    // `(a * b) % 2` of an overflow would be a real turned back into an integer; the check fails instead
    let s = sql("M.create table Ov { id: i64 @pk @auto, a: i64, b: i64, @check((.a * .b) % 2 == 0) }!;");
    assert!(s.contains("yqlc: integer overflow"), "{s}");
}

#[test]
fn returning_after_an_update_does_not_trust_the_filter() {
    // the filter tested the row before the write; RETURNING reads it after
    assert_eq!(codes("M.Track.where(.TrackId == 1 && .Composer.is_some()).update({ Composer: null }).returning(.Composer.len() as n)!;"), ["E0302"]);
    // a delete returns the rows the filter kept
    assert!(codes("M.Track.where(.TrackId == 1 && .Composer.is_some()).delete().returning(.Composer.len() as n)!;").iter().all(|c| c != "E0302"));
}

#[test]
fn a_window_function_reads_rows_the_test_said_nothing_about() {
    assert_eq!(codes("M.Track.where(.TrackId < 80).select(.TrackId, if .Composer.is_some() { first_value(.Composer).over(order_by: .TrackId).len() } else { 0 } as c)!;"), ["E0302"]);
    // a `.where` filter holds for every row the window reads
    assert!(codes("M.Track.where(.TrackId < 80 && .Composer.is_some()).select(.TrackId, first_value(.Composer).over(order_by: .TrackId).len() as c)!;").is_empty());
}

#[test]
fn a_values_table_does_not_replace_a_let_named_values() {
    let r = rows("let values = M.Genre.where(.GenreId < 3).select(.GenreId as k);\nvalues.all_rows().join(M.values([{ k: 1 }, { k: 5 }]), (a, b) => a.k == b.k).select((a, b) => (a.k, b.k as k2))!;");
    assert_eq!(r, vec![vec![Value::Integer(1), Value::Integer(1)]]);
}

#[test]
fn grouping_by_a_unique_key_needs_its_collation() {
    let schema = "CREATE TABLE u (id INTEGER PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE, v INTEGER NOT NULL); CREATE UNIQUE INDEX ux ON u (name COLLATE BINARY);";
    assert_eq!(custom_codes(schema, "Db.u.all_rows().group_by(.name).select(.name, .v, count() as n)!;"), ["E0307"]);
    assert!(custom_codes(schema, "Db.u.all_rows().group_by(.id).select(.name, .v, count() as n)!;").is_empty());
}

#[test]
fn an_update_cannot_read_the_table_it_updates() {
    assert_eq!(codes("M.Track.where(.AlbumId.is(1)).update(t => { Milliseconds: M.Track.where(u => u.AlbumId.is(1) && u.TrackId < t.TrackId).select(count() as n) })!;"), ["E0356"]);
    assert_eq!(codes("let others = M.Track.where(.AlbumId.is(2)).select(.Milliseconds);\nM.Track.where(.AlbumId.is(1)).update({ Milliseconds: others.all_rows().select(count() as n) })!;"), ["E0356"]);
}

#[test]
fn text_too_large_for_a_double_is_not_a_number() {
    assert_eq!(rows("M.Track.where(.TrackId == 1).select(f64(String(.TrackId) ++ \"e400\") as a, f64(\"-\" ++ String(.TrackId) ++ \"e400\") as b, f64(String(.TrackId) ++ \"e300\") as c)!;"), vec![vec![Value::Null, Value::Null, Value::Real(1e300)]]);
    assert_eq!(codes("M.Track.where(.TrackId == 1).select(f64(\"1e400\") as a)!;"), ["E0313"]);
    assert_eq!(codes(&format!("M.Track.where(.TrackId == 1).select(f64(\"1{}\") as a)!;", "0".repeat(400))), ["E0313"]);
}

#[test]
fn an_inferred_join_after_an_outer_join_guards_null_keys() {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("reg_lj_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    let conn = Connection::open(&p).unwrap();
    conn.execute_batch(
        "CREATE TABLE g (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE m (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE t (id INTEGER PRIMARY KEY, g_id INTEGER NOT NULL REFERENCES g (id), m_id INTEGER NOT NULL REFERENCES m (id));
         INSERT INTO g VALUES (1, 'with'), (2, 'without'); INSERT INTO m VALUES (1, 'mp3'); INSERT INTO t VALUES (1, 1, 1);",
    )
    .unwrap();
    // no #allow(unenforced_types): `t.m_id` is read through a type guard, which NULL must pass
    let src = format!("#Db = sqlite(\"{}\");\nDb.g.all_rows().left_join(Db.t).left_join(Db.m).order_by((g, t, m) => g.id).select((g, t, m) => (g.name, m.name as media))!;\n", p.display());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    let q = stmts_of(&c).pop().unwrap();
    let mut st = conn.prepare(&q).unwrap();
    let got: Vec<(String, Option<String>)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(got, [("with".to_string(), Some("mp3".to_string())), ("without".to_string(), None)]);
    let _ = std::fs::remove_file(p);
}

#[test]
fn a_type_check_spelled_with_a_quoted_identifier_is_not_trusted() {
    let check = |schema: &str| {
        let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("reg_tc_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&p);
        Connection::open(&p).unwrap().execute_batch(schema).unwrap();
        let src = format!("#Db = sqlite(\"{}\");\nfn a() = Db.t.all_rows().select(.n)!;\n", p.display());
        let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
        let _ = std::fs::remove_file(p);
        stmts_of(&c).pop().unwrap().contains("typeof")
    };
    // the rest of `'null'))` comes from inside the identifier, so text passes the CHECK
    assert!(check("CREATE TABLE t (id INTEGER PRIMARY KEY, n INTEGER NOT NULL CHECK (typeof(n) IN ('integer', \"'null'))\")), \"'null'))\" TEXT);"));
    // the real spellings, with or without quotes around the column, are trusted
    assert!(!check("CREATE TABLE t (id INTEGER PRIMARY KEY, n INTEGER NOT NULL CHECK (typeof(n) IN ('integer')));"));
    assert!(!check("CREATE TABLE t (id INTEGER PRIMARY KEY, \"n\" INTEGER NOT NULL CHECK (typeof(\"n\") = 'integer'));"));
}

#[test]
fn a_condition_true_by_its_ranges_does_not_replace_all_rows() {
    assert_eq!(codes("M.Playlist.where(.PlaylistId >= -9223372036854775808).delete()!;"), ["E0321"]);
    assert_eq!(codes("M.Genre.where(.GenreId.between(-9223372036854775808, 9223372036854775807)).delete()!;"), ["E0321"]);
    assert_eq!(codes("M.MediaType.where((.Name ?? \"\").len() >= 0).delete()!;"), ["E0321"]);
    assert!(codes("M.Track.where(.TrackId >= 1).select(.Name)!;").is_empty());
}

#[test]
fn a_bare_null_output_column_says_to_leave_the_column_out() {
    let (c, _) = comp("M.Customer.insert(M.Employee.where(.EmployeeId == 1).select(.FirstName as FirstName, .LastName as LastName, .Email ?? \"\" as Email, null as Company))!;");
    let d = c.diags.iter().find(|d| d.code_str() == "E0302").expect("E0302");
    assert!(d.helps.iter().any(|h| h.msg.contains("leave the column out")));
}

#[test]
fn a_format_check_with_other_letter_case_is_not_trusted() {
    // `%M` is minutes and `%D` nothing: this CHECK does not enforce the DateTime format
    let schema = |fmt: &str| format!("CREATE TABLE t (id INTEGER PRIMARY KEY, d DATETIME NOT NULL CHECK (d GLOB '[0-9][0-9][0-9][0-9]-*') CHECK (d IS datetime(d) OR (d IS strftime('{fmt}', d) AND d NOT GLOB '*.000')));");
    let guarded = |fmt: &str| {
        let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("reg_fc_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&p);
        Connection::open(&p).unwrap().execute_batch(&schema(fmt)).unwrap();
        let src = format!("#Db = sqlite(\"{}\");\nfn a() = Db.t.all_rows().select(.d)!;\n", p.display());
        let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
        let _ = std::fs::remove_file(p);
        stmts_of(&c).pop().unwrap().contains("json_extract")
    };
    assert!(!guarded("%Y-%m-%d %H:%M:%f"));
    assert!(guarded("%Y-%M-%D %H:%M:%f"));
}
