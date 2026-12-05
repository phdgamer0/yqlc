//! Queries compiled for PostgreSQL (docs/SPEC.md §33), against the schema snapshot of
//! `tests/fixtures/pg_features.sql`. Compiling needs no server. The tests that run the SQL do:
//! they run when `YQLC_PG_URL` is set (as for `tests/pg.rs`), on a fresh database.
use yqlc::{FsLoader, Options, compile};

const DB: &str = "#Db = postgres(\"pg_features.schema.json\");\ntype Mood = enum(\"sad\", \"ok\", \"happy\");\n";

fn compiled(src: &str) -> yqlc::Compiled {
    let loader = FsLoader { base_dir: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures") };
    compile(&format!("{DB}{src}"), "test.yql", &loader, &Options::default())
}

/// The codes of the errors `src` gives.
fn codes(src: &str) -> Vec<String> {
    compiled(src).diags.iter().filter(|d| d.severity == yqlc::diag::Severity::Error).map(|d| d.code_str()).collect()
}

/// The SQL statements of `src`, which must compile.
fn sql(src: &str) -> Vec<String> {
    let c = compiled(src);
    let errors: Vec<String> = c.diags.iter().filter(|d| d.severity == yqlc::diag::Severity::Error).map(|d| format!("{}: {}", d.code_str(), d.message)).collect();
    assert!(errors.is_empty(), "{src}\n{errors:?}");
    c.outputs[0].sql.lines().filter(|l| !l.starts_with("--") && !l.trim().is_empty()).map(str::to_string).collect()
}

#[test]
fn values_have_the_type_of_their_yql_type() {
    assert_eq!(
        sql("Db.book.where(.no > 1i32).select(.no + 1i32 as next, 5 as five, 1.5 as f, 2.50d as d, \"x\" as s, true as t).limit(3)!;"),
        ["SELECT \"book\".\"no\" + 1::integer AS \"next\", 5::bigint AS \"five\", 1.5::double precision AS \"f\", 2.50::numeric AS \"d\", 'x'::text AS \"s\", TRUE AS \"t\" FROM \"book\" WHERE \"book\".\"no\" > 1::integer LIMIT 3;"]
    );
    // a sum of `bigint`s would be `numeric`, an average of integers too
    assert_eq!(
        sql("Db.book.all_rows().select(sum(.author_id) as s, avg(.no) as a, count() as n)!;"),
        ["SELECT CAST(SUM(\"book\".\"author_id\") AS bigint) AS \"s\", CAST(AVG(\"book\".\"no\") AS double precision) AS \"a\", COUNT(*) AS \"n\" FROM \"book\";"]
    );
}

#[test]
fn parameters_are_cast_and_checked() {
    // the cast fixes the type to bind; what is left to check is NULL and the length
    assert_eq!(
        sql("fn f(id: i64, name: String<5>, at: Date?) = Db.author.where(.id == id && .name == name && (.born ?? date\"2000-01-01\") > (at ?? date\"1900-01-01\")).select(.id)!;").last().unwrap(),
        "SELECT \"author\".\"id\" FROM \"author\" WHERE ((\"author\".\"id\" = COALESCE(CAST($1 AS bigint), (SELECT CASE WHEN CAST('yqlc: parameter id is not a valid i64' || left(timeofday(), 0) AS boolean) THEN CAST(NULL AS bigint) END))) AND (\"author\".\"name\" = CASE WHEN char_length(CAST($2 AS text)) <= 5 THEN CAST($2 AS text) ELSE (SELECT CASE WHEN CAST('yqlc: parameter name is not a valid String<5>' || left(timeofday(), 0) AS boolean) THEN CAST(NULL AS text) END) END)) AND (COALESCE(\"author\".\"born\", DATE '2000-01-01') > COALESCE(CAST($3 AS date), DATE '1900-01-01'));"
    );
    let c = compiled("fn f(id: i64) = Db.author.where(.id == id).select(.id)!;");
    assert!(c.outputs[0].sql.contains("-- params: $1 id i64"), "{}", c.outputs[0].sql);
    assert!(c.outputs[0].manifest.contains("\"placeholder\": \"$1\""), "{}", c.outputs[0].manifest);
}

#[test]
fn strings_are_escaped_whatever_the_server_setting() {
    // with `standard_conforming_strings` off, `\'` in a plain string would end it early
    assert_eq!(sql("Db.author.where(.name == \"a\\\\' OR 1=1 --\").select(.id)!;"), ["SELECT \"author\".\"id\" FROM \"author\" WHERE \"author\".\"name\" = E'a\\\\'' OR 1=1 --'::text;"]);
}

#[test]
fn what_postgres_cannot_do_yet() {
    assert_eq!(codes("Db.book.where(.no == 1i32).delete()!;"), ["E0110"]);
    assert_eq!(codes("Db.book.where(.no == 1i32).update({ title: \"x\" })!;"), ["E0110"]);
    assert_eq!(codes("#allow(raw_sql, \"test\")\nDb.book.where(.no == 1i32).select(raw<i64>(\"1\") as n)!;"), ["E0110"]);
    // types with no YQL equivalent are errors where they are used, not before
    assert_eq!(codes("Db.author.where(.id == 1).select(.initials)!;"), ["E0502"]);
    assert_eq!(codes("Db.author.where(.id == 1).select(.tags)!;"), ["E0502"]);
    assert!(codes("Db.author.where(.id == 1).select(.name)!;").is_empty());
}

#[test]
fn a_moment_in_time_needs_postgres() {
    let lite = "#M = sqlite(\"../../test_db/Chinook_Sqlite.sqlite\");\nfn f(t: DateTimeTz) = M.Genre.where(.GenreId == 1).select(t as t)!;";
    let loader = FsLoader { base_dir: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures") };
    let c = compile(lite, "test.yql", &loader, &Options::default());
    assert!(c.diags.iter().any(|d| d.code_str() == "E0603"), "{:?}", c.diags.iter().map(|d| d.code_str()).collect::<Vec<_>>());
    assert_eq!(codes("Db.author.where(.id == 1).select(DateTimeTz(.born ?? date\"2000-01-01\") as t)!;"), ["E0316"]);
    assert_eq!(codes("Db.author.where(.id == 1).select(DateTimeTz(.seen_tz) as t)!;"), ["E0319"]);
}

#[cfg(feature = "postgres")]
mod live {
    use super::sql;
    use std::sync::{Mutex, OnceLock};

    /// A connection to a fresh database holding the fixture, or `None` without a server.
    fn db() -> Option<std::sync::MutexGuard<'static, postgres::Client>> {
        static DB: OnceLock<Option<Mutex<postgres::Client>>> = OnceLock::new();
        DB.get_or_init(|| {
            let url = std::env::var("YQLC_PG_URL").ok()?;
            let script = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pg_features.sql")).unwrap();
            let mut admin = postgres::Client::connect(&url, postgres::NoTls).unwrap();
            admin.batch_execute("drop database if exists yqlc_queries").unwrap();
            admin.batch_execute("create database yqlc_queries").unwrap();
            let mut c = postgres::Client::connect(&format!("{}/yqlc_queries", url.rsplit_once('/').unwrap().0), postgres::NoTls).unwrap();
            c.batch_execute(&script).unwrap();
            // results must not depend on the session's time zone
            c.batch_execute("set time zone 'Asia/Tokyo'").unwrap();
            Some(Mutex::new(c))
        })
        .as_ref()
        .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Runs the last statement of `src` with `args` (SQL constants), giving each row as text.
    fn run(src: &str, args: &[&str]) -> Option<Result<Vec<String>, String>> {
        let mut c = db()?;
        let stmt = sql(src).pop().unwrap();
        let msg = |e: postgres::Error| e.as_db_error().map(|d| d.message().to_string()).unwrap_or_else(|| e.to_string());
        let _ = c.batch_execute("deallocate all");
        if let Err(e) = c.batch_execute(&format!("prepare p as select yqlc_row::text from ({}) as yqlc_row", stmt.trim_end_matches(';'))) {
            return Some(Err(msg(e)));
        }
        let exec = if args.is_empty() { "execute p".to_string() } else { format!("execute p({})", args.join(", ")) };
        Some(c.simple_query(&exec).map_err(msg).map(|ms| {
            ms.iter()
                .filter_map(|m| match m {
                    postgres::SimpleQueryMessage::Row(r) => Some(r.get(0).unwrap().to_string()),
                    _ => None,
                })
                .collect()
        }))
    }

    fn rows(src: &str, args: &[&str]) -> Option<Vec<String>> {
        run(src, args).map(|r| r.unwrap_or_else(|e| panic!("{src}\n{e}")))
    }

    macro_rules! live {
        ($e:expr) => {
            match $e {
                Some(v) => v,
                None => {
                    eprintln!("skipped: YQLC_PG_URL is not set");
                    return;
                }
            }
        };
    }

    #[test]
    fn enums_are_text() {
        // sorted and compared as text, not in the order the type lists its labels
        let r = live!(rows("Db.author.all_rows().select(.id, .mood, .mood ++ \"!\" as m, .mood == \"happy\" as h, .mood.in([\"sad\", \"ok\"]) as low, .mood < \"ok\" as before).order_by(.mood, .id)!;", &[]));
        assert_eq!(r, ["(1,happy,happy!,t,f,t)", "(3,ok,ok!,f,t,f)", "(2,sad,sad!,f,t,f)"]);
        let r = live!(rows("Db.author.where(.mood != \"sad\").group_by(.mood).select(.mood, count() as n, max(.mood) as top).order_by(.mood.desc())!;", &[]));
        assert_eq!(r, ["(ok,1,ok)", "(happy,1,happy)"]);
        let by = "fn by_mood(m: Mood) = Db.author.where(.mood == m).select(.id)!;";
        assert_eq!(live!(rows(by, &["'ok'"])), ["(3)"]);
        assert_eq!(live!(run(by, &["'glad'"])), Err("invalid input syntax for type boolean: \"yqlc: parameter m is not a valid enum(\"happy\", \"ok\", \"sad\")\"".to_string()));
    }

    #[test]
    fn moments_in_time() {
        let r = live!(rows(
            "Db.author.all_rows().select(.id, DateTime(.seen_tz) as utc, (.seen_tz ?? DateTimeTz(datetime\"1970-01-01 00:00:00\")) > DateTimeTz(datetime\"2024-01-31 07:59:59\") as recent).order_by(.seen_tz.desc(), .id)!;",
            &[]
        ));
        assert_eq!(r, ["(1,\"2024-01-31 08:00:00\",t)", "(3,\"2023-06-01 00:00:00\",f)", "(2,,f)"]);
        let since = "fn since(t: DateTimeTz, u: DateTimeTz?) = Db.author.where((.seen_tz ?? t) >= t).select(.id, DateTime(u ?? t) as at).order_by(.id)!;";
        assert_eq!(live!(rows(since, &["'2024-01-01 00:00:00+00'", "NULL"])), ["(1,\"2024-01-01 00:00:00\")", "(2,\"2024-01-01 00:00:00\")"]);
        assert!(live!(run(since, &["NULL", "NULL"])).unwrap_err().contains("yqlc: parameter t is not a valid DateTimeTz"));
        // the clock is read in UTC
        assert_eq!(live!(rows("Db.author.where(.id == 1).select(now() == DateTime(DateTimeTz(now())) as same, today() == Date(now()) as day)!;", &[])), ["(t,t)"]);
    }

    #[test]
    fn every_column_type_reads() {
        let r = live!(rows("Db.author.all_rows().select(.id, .active, .token, .extra, .photo, .wakes, .rating, .score, .born, .seen_at).order_by(.id)!;", &[]));
        assert_eq!(
            r,
            [
                "(1,t,0f8fad5b-d9cb-469f-a165-70867728950e,\"{\"\"a\"\": 1}\",\"\\\\x00ff\",07:30:00,9.50,1.5,1980-02-29,\"2024-01-31 10:00:00\")",
                "(2,f,,,,,,,,)",
                "(3,t,,\"[1, 2]\",\"\\\\x\",23:59:59,0.00,-0.5,1999-12-31,\"2023-06-01 00:00:00\")"
            ]
        );
        // `integer` and `smallint` columns are `i32`
        let r = live!(rows("Db.book.all_rows().select(.author_id, .no + 1i32 as next, i64(.no) * 1000000000000 as big, .no // 2i32 as half).order_by(.author_id, .no)!;", &[]));
        assert_eq!(r, ["(1,2,1000000000000,0)", "(1,3,2000000000000,1)", "(3,2,1000000000000,0)"]);
        assert_eq!(live!(rows("Db.author_books.all_rows().select(.id, .name, .books).order_by(.id)!;", &[])), ["(1,Ann,2)", "(2,Bob,0)", "(3,Cy,1)"]);
        let r = live!(rows("Db.author.where(.token.is(uuid\"0f8fad5b-d9cb-469f-a165-70867728950e\") || .photo.is(b\"\")).select(.id).order_by(.id)!;", &[]));
        assert_eq!(r, ["(1)", "(3)"]);
    }

    #[test]
    fn invalid_values_fail_the_statement() {
        let f = "fn f(id: i64, name: String<3>) = Db.author.where(.id == id || .name == name).select(.id)!;";
        assert_eq!(live!(rows(f, &["1", "'Bob'"])), ["(1)", "(2)"]);
        assert!(live!(run(f, &["NULL", "'Bob'"])).unwrap_err().contains("yqlc: parameter id is not a valid i64"));
        assert!(live!(run(f, &["1", "'Bobby'"])).unwrap_err().contains("yqlc: parameter name is not a valid String<3>"));
        assert!(live!(run(f, &["1", "NULL"])).unwrap_err().contains("yqlc: parameter name is not a valid String<3>"));
        // the checks hold under a generic plan too (nothing is computed when the statement is planned)
        live!(db()).batch_execute("set plan_cache_mode = force_generic_plan").unwrap();
        assert_eq!(live!(rows(f, &["1", "'Bob'"])), ["(1)", "(2)"]);
        assert!(live!(run(f, &["NULL", "'Bob'"])).unwrap_err().contains("yqlc: parameter id"));
        live!(db()).batch_execute("reset plan_cache_mode").unwrap();
        let like = "fn like(p: String) = Db.author.where(.name.like(p)).select(.id)!;";
        assert_eq!(live!(rows(like, &["'B\\_b'"])), Vec::<String>::new());
        assert_eq!(live!(rows(like, &["'B_b'"])), ["(2)"]);
        assert!(live!(run(like, &["'B\\ob'"])).unwrap_err().contains("yqlc: invalid like pattern"));
        let shift = "fn later(n: i64) = Db.author.where(.id == 1).select((.born ?? date\"2000-01-01\") + years(n) as d)!;";
        assert_eq!(live!(rows(shift, &["1"])), ["(1981-03-01)"]);
        assert!(live!(run(shift, &["9000"])).unwrap_err().contains("yqlc: a date shifted outside"));
        // PostgreSQL itself fails where a number does not fit, and YQL gives NULL for a zero divisor
        let math = "fn math(n: i64, d: i64) = Db.author.where(.id == 1).select(n * 2 as twice, n / d as q, n % d as r, n // d as f)!;";
        assert_eq!(live!(rows(math, &["7", "0"])), ["(14,,,)"]);
        assert_eq!(live!(rows(math, &["-7", "2"])), ["(-14,-3,-1,-4)"]);
        assert_eq!(live!(run(math, &["9223372036854775807", "1"])), Err("bigint out of range".to_string()));
    }

    #[test]
    fn backslashes_whatever_the_server_setting() {
        let q = "Db.author.where(.id == 1).select(\"a\\\\' OR 1=1 --\" as s, \"a\\\\b\".len() as n, .name.like(\"A\\\\_n\") as l, .name.starts_with(\"A\\\\\") as st)!;";
        let want = ["(\"a\\\\' OR 1=1 --\",3,f,f)"];
        assert_eq!(live!(rows(q, &[])), want);
        live!(db()).batch_execute("set standard_conforming_strings = off; set escape_string_warning = off").unwrap();
        let got = rows(q, &[]);
        live!(db()).batch_execute("reset standard_conforming_strings; reset escape_string_warning").unwrap();
        assert_eq!(live!(got), want);
    }
}
