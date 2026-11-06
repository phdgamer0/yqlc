//! Snapshot tests of rendered diagnostics, plus a robustness test that random input never panics.
use std::path::PathBuf;
use yqlc::{FsLoader, Options, compile, render_human};

const HEADER: &str = "#Music = sqlite(\"../test_db/Chinook_Sqlite.sqlite\");\n";

fn loader() -> FsLoader {
    FsLoader { base_dir: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/docs")) }
}

fn diags(body: &str) -> String {
    let src = format!("{HEADER}{body}\n");
    let c = compile(&src, "app.yql", &loader(), &Options::default());
    render_human(&c, "app.yql", &src, false, false)
}

macro_rules! snap {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            insta::assert_snapshot!(diags($body));
        }
    };
}

snap!(missing_all_rows, "Music.Track.select(.Name)!;");
snap!(missing_both_markers, "Music.Track!;");
snap!(redundant_all_rows, "Music.Track.all_rows().where(.TrackId > 1).select(.Name)!;");
snap!(redundant_all_cols, "Music.Track.where(.TrackId == 1).select(.Name).all_cols()!;");
snap!(all_rows_not_on_source, "Music.Track.order_by(.Name).all_rows().select(.Name)!;");
snap!(where_after_limit, "Music.Track.all_rows().limit(5).where(.TrackId > 1).select(.Name)!;");
snap!(nullable_comparison, "Music.Track.where(.Composer == \"AC/DC\").select(.Name)!;");
snap!(null_literal_comparison, "Music.Track.where(.Composer == null).select(.Name)!;");
snap!(decimal_vs_float, "Music.Track.where(.UnitPrice > 0.99).select(.Name)!;");
snap!(unknown_column_case, "Music.Track.where(.trackid == 1).select(.Name)!;");
snap!(unknown_table, "Music.Trak.where(.TrackId == 1).select(.Name)!;");
snap!(unknown_db, "Musik.Track.where(.TrackId == 1).select(.Name)!;");
snap!(computed_column_needs_name, "Music.Track.where(.TrackId == 1).select(.Milliseconds // 1000)!;");
snap!(string_plus, "Music.Track.where(.TrackId == 1).select(.Name + \"x\" as n)!;");
snap!(never_fired, "Music.Track.where(.TrackId == 1).all_cols();");
snap!(missing_semicolon, "Music.Track.where(.TrackId == 1).all_cols()!\nMusic.Genre.all_rows().all_cols()!;");
snap!(unused_alias_warning, "alias unused = .TrackId > 5;\nMusic.Genre.all_rows().all_cols()!;");
snap!(allowed_lint_needs_reason, "#allow(unused_alias)\nalias unused = .TrackId > 5;\nMusic.Genre.all_rows().all_cols()!;");
snap!(alias_error_points_to_use, "alias bad = .Nmae == \"x\";\nMusic.Track.where(bad).select(.Name)!;");
snap!(unwrap_does_not_exist, "Music.Track.where(.Composer.unwrap() == \"x\").select(.Name)!;");
snap!(several_errors_in_one_run, "Music.Track.where(.Nme == 1).select(.Name)!;\nMusic.Genre.where(.GenreId == \"1\").select(.Name)!;\nMusic.Album!;");
snap!(float_equality_lint, "Music.Track.where(f64(.Milliseconds) == 1.5).select(.Name)!;");

#[test]
fn allowed_lint_with_reason_is_silent() {
    let out = diags("#allow(unused_alias, \"documentation example\")\nalias unused = .TrackId > 5;\nMusic.Genre.all_rows().all_cols()!;");
    assert_eq!(out, "");
}

#[test]
fn file_level_deny_turns_lint_into_error() {
    let src = format!("{HEADER}#deny(float_equality);\nMusic.Track.where(f64(.Milliseconds) == 1.5).select(.Name)!;\n");
    let c = compile(&src, "app.yql", &loader(), &Options::default());
    assert_eq!(c.errors(), 1);
    assert!(c.outputs.is_empty());
}

#[test]
fn warnings_fail_the_build_by_default() {
    let src = format!("{HEADER}alias unused = .TrackId > 5;\nMusic.Genre.all_rows().all_cols()!;\n");
    let c = compile(&src, "app.yql", &loader(), &Options::default());
    assert_eq!((c.errors(), c.warnings()), (0, 1));
    assert!(!c.success(false));
    assert!(c.success(true));
}

#[test]
fn every_code_has_an_explanation_at_runtime() {
    for code in ["E0304", "E0305", "E0306", "E0302"] {
        assert!(yqlc::explain::explain(code).is_some());
    }
}

/// Tiny deterministic PRNG (xorshift) so the test needs no extra dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn random_input_never_panics() {
    let pieces = [
        "Music", ".Track", ".Genre", ".where(", ".select(", ".all_rows()", ".all_cols()", ".order_by(", ".limit(", ".first()", ")", "(", "!", ";", ".Name",
        ".TrackId", ".Composer", "==", "!=", "<", "&&", "||", "??", "++", "//", "/", "-", "1", "0", "-9223372036854775808", "99999999999999999999", "1.5",
        "0.99d", "18i32", "\"s\"", "'", "\"", "null", "true", "alias a =", "a", "#", "#allow(", "unused_alias", ",", " as x", "[", "]", "{", "}", "=>",
        "date\"2020-02-30\"", "uuid\"x\"", "/*", "*/", "--", "\n", " ", "é", "\\", "@", "?", ".in([", ".between(", ".like(\"\\", ".contains(", "f64(", "i32(",
        "String(", ".is_null()", ".desc()", "fn", "let", ".offset(", ".distinct()", ".truncate(", ".len()", "fn f(x: i64) = ", "fn g(q: Query<Track>) = q",
        "--- doc\n", "-> Track?", "x", "q", "(t, a) => ", "t => ", "t.", "a.", ".join(Music.Album", ".left_join(Music.Genre", ".right_join(", ".cross_join(",
        ".join(Music.Employee, (e, m) => e.ReportsTo == m.EmployeeId)", ".group_by(", "count()", "sum(", "avg(", "max(", "min(", ".Album.Title", ".Track.Name",
        "f(", "g(Music.Track)", "{", "}", "alias b = ", "String<5>", "i64?", "Query<", ">", "?", ":", "#allow(cross_join, \"r\")\n",
        ".insert({", ".insert([{", "GenreId: 1", "Name: \"x\"", "}", "])", ".update({", ".delete()", ".returning(", ".on_conflict(.GenreId)", ".ignore()",
        "Music.tx {", "Music.Genre", "#warn rows > 10;\n", "#deny ratio > 0.5;\n", "#impact off;\n", "null", "Music.Genre.insert(Music.MediaType", "{ a: 1 }", "{}", " == { x: ", "#allow(impact, \"r\")\n",
        "if ", " else ", " else if ", "match ", " => ", "_ => ", "let x = ", "let rec c = ", "x", "c", ".exists()", ".in(Music.Album.where(", ".union(", ".union_all(",
        ".intersect(", ".except(", "Music.Genre.where(.GenreId < 3).select(.Name)", "a => Music.Track.where(t => t.AlbumId == a.AlbumId)", "true =>", "false =>",
        "Music.create table T {", "Music.create table Genre {", "id: i64 @pk @auto", "n: String<5> = \"ab\"", "d: DateTime = now()", "t: Date = today()",
        "@index(n)", "@unique(id, n)", "@pk(id)", "@ref(Music.Genre.GenreId)", "@ref(Music.T.id)", "@on_delete(cascade)", "@on_update(set_null)", "@bogus",
        ".add_column(r: i64? = null)", ".add_column(", ".rename_column(.Name, \"X\")", ".drop_column(.Bytes)", ".add_index(.Name, .AlbumId)", ".drop()",
        ".truncate()", "Music.T", ".id", ".n", "@", "@pk", "@auto", "@unique", "T", "b: bool = true",
        "now()", "today()", " + days(", " - months(", "hours(1)", ".year()", ".hour()", ".date()", ".diff_days(", "Date(", "DateTime(", "Time(", "ceil(", "floor(",
        "round(", ", 2)", "greatest(", "least(", "row_number()", "rank()", "lag(", "lead(", "ntile(", "first_value(", ".over(", ".over()", "partition_by: ",
        "order_by: ", "[.Name, .TrackId]", "sum(.Milliseconds).over(", "count().over(", "let r = Music.Track.all_rows().select(.Name, row_number().over(order_by: .Name) as rn);",
        "r.where(.rn < 3)", ".Invoice", ".InvoiceDate", "datetime\"2020-01-01T00:00:00\"", "bool(", "Bytes(", "Uuid(", "Json(", ".substr(", ".repeat(",
    ];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for i in 0..6000 {
        let n = (rng.next() % 30) as usize;
        let mut body = String::new();
        for _ in 0..n {
            body.push_str(pieces[(rng.next() % pieces.len() as u64) as usize]);
        }
        let src = format!("{HEADER}{body}");
        // every optimizer level, so the passes see the odd programs too
        let c = compile(&src, "fuzz.yql", &loader(), &Options { opt_level: (i % 3) as u8, ..Options::default() });
        // a statement must never be dropped without an explanation
        assert!(c.diags.iter().all(|d| d.code_str() != "E0999"), "internal error for:\n{src}\n{}", render_human(&c, "fuzz.yql", &src, false, false));
        // rendering must not panic either, including spans at the very end of the input
        let _ = render_human(&c, "fuzz.yql", &src, true, false);
        let _ = yqlc::render_json(&c, "fuzz.yql", &src);
    }
}
