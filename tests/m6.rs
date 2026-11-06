//! Milestone 6: date and time functions, intervals, math functions and window functions. The
//! generated SQL runs on Chinook (with bound parameters), and results are compared with values
//! computed independently in Rust.
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use std::collections::HashMap;
use std::path::PathBuf;
use yqlc::{Compiled, FsLoader, Options, compile};

fn chinook() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite").to_string()
}

fn comp(body: &str, opt: u8) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\");\n#allow(unchecked_date_format, \"Chinook dates are canonical\");\n{body}\n", chinook());
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options { opt_level: opt, ..Options::default() });
    (c, src)
}

fn codes(body: &str) -> Vec<String> {
    comp(body, 1).0.diags.iter().map(|d| d.code_str()).collect()
}

/// The last SELECT of `body` (the only statement, or the exported fn).
fn sql(body: &str, opt: u8) -> String {
    let (c, src) = comp(body, opt);
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let mut stmt = String::new();
    let mut last = String::new();
    for line in c.outputs[0].sql.lines() {
        if line.starts_with("--") || line.is_empty() {
            if !stmt.is_empty() {
                last = std::mem::take(&mut stmt);
            }
            continue;
        }
        stmt.push_str(line);
        stmt.push('\n');
    }
    if stmt.is_empty() { last } else { stmt }
}

fn query(sql: &str, params: &[Value]) -> Vec<Vec<Value>> {
    let conn = Connection::open(chinook()).unwrap();
    let mut st = conn.prepare(sql).unwrap_or_else(|e| panic!("bad SQL: {e}\n{sql}"));
    let n = st.column_count();
    st.query_map(params_from_iter(params.iter()), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Runs `body` with `params` at every optimizer level; all must agree.
fn run(body: &str, params: &[Value]) -> Vec<Vec<Value>> {
    let r0 = query(&sql(body, 0), params);
    for opt in [1, 2] {
        assert_eq!(query(&sql(body, opt), params), r0, "-O{opt} differs from -O0");
    }
    r0
}

/// One row of one table, for constant expressions.
const ONE: &str = "M.Genre.where(.GenreId == 1)";

fn text(v: &Value) -> String {
    match v {
        Value::Text(s) => s.clone(),
        other => panic!("expected text, got {other:?}"),
    }
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Integer(i) => *i,
        other => panic!("expected an integer, got {other:?}"),
    }
}

fn real(v: &Value) -> f64 {
    match v {
        Value::Real(f) => *f,
        Value::Integer(i) => *i as f64,
        other => panic!("expected a number, got {other:?}"),
    }
}

// ----- dates and times -------------------------------------------------------------------------

#[test]
fn extract_parts_of_every_invoice_date() {
    let rows = run(
        "M.Invoice.all_rows().select(.InvoiceId, String(.InvoiceDate) as d, .InvoiceDate.year() as y, .InvoiceDate.month() as mo, .InvoiceDate.day() as dd, .InvoiceDate.hour() as h, .InvoiceDate.minute() as mi, .InvoiceDate.second() as s, .InvoiceDate.date() as day)!;",
        &[],
    );
    assert_eq!(rows.len(), 412);
    for r in rows {
        let d = text(&r[1]);
        let num = |a: usize, b: usize| d[a..b].parse::<i64>().unwrap();
        assert_eq!(
            [int(&r[2]), int(&r[3]), int(&r[4]), int(&r[5]), int(&r[6]), int(&r[7])],
            [num(0, 4), num(5, 7), num(8, 10), num(11, 13), num(14, 16), num(17, 19)],
            "{d}"
        );
        assert_eq!(text(&r[8]), d[..10]);
    }
}

#[test]
fn interval_arithmetic() {
    let body = format!(
        "{ONE}.select(
            (date\"2024-02-28\" + days(1)) as a,
            (date\"2024-03-01\" - days(1)) as b,
            (date\"2023-03-01\" - days(1)) as c,
            (date\"2024-01-31\" + months(1)) as d,
            (date\"2024-02-29\" + years(1)) as e,
            (datetime\"2024-01-01T23:30:00\" + minutes(45)) as f,
            (datetime\"2024-01-01T00:00:00\" - hours(25)) as g,
            (datetime\"2024-01-01T00:00:00\" + seconds(3661)) as h,
            (datetime\"2024-12-31T12:00:00\" + days(1)) as i
        )!;"
    );
    let r = &run(&body, &[])[0];
    let got: Vec<String> = r.iter().map(text).collect();
    assert_eq!(
        got,
        [
            "2024-02-29",
            "2024-02-29",
            "2023-02-28",
            // SQLite lets the day overflow into the next month
            "2024-03-02",
            "2025-03-01",
            "2024-01-02 00:15:00",
            "2023-12-30 23:00:00",
            "2024-01-01 01:01:01",
            "2025-01-01 12:00:00",
        ]
    );
}

#[test]
fn intervals_with_parameters() {
    let body = "fn shift(d: Date, n: i64) = M.Genre.where(.GenreId == 1).select((d + days(n)) as plus, (d - days(n)) as minus, (d + months(n)) as m)!;";
    for (n, plus, minus, m) in [(3, "2024-01-13", "2024-01-07", "2024-04-10"), (-3, "2024-01-07", "2024-01-13", "2023-10-10"), (0, "2024-01-10", "2024-01-10", "2024-01-10")] {
        let r = &run(body, &[Value::Text("2024-01-10".into()), Value::Integer(n)])[0];
        assert_eq!((text(&r[0]), text(&r[1]), text(&r[2])), (plus.to_string(), minus.to_string(), m.to_string()), "n = {n}");
    }
}

#[test]
fn diff_days_truncates_toward_zero() {
    let body = format!(
        "{ONE}.select(
            date\"2024-03-01\".diff_days(date\"2024-02-01\") as a,
            date\"2024-02-01\".diff_days(date\"2024-03-01\") as b,
            datetime\"2024-01-02T00:00:00\".diff_days(datetime\"2024-01-01T12:00:00\") as c,
            datetime\"2024-01-01T12:00:00\".diff_days(datetime\"2024-01-02T00:00:00\") as d,
            datetime\"2024-01-03T06:00:00\".diff_days(datetime\"2024-01-01T12:00:00\") as e,
            date\"2000-01-01\".diff_days(date\"1970-01-01\") as f
        )!;"
    );
    let r: Vec<i64> = run(&body, &[])[0].iter().map(int).collect();
    assert_eq!(r, [29, -29, 0, 0, 1, 10957]);
}

#[test]
fn now_and_today_are_utc_and_consistent() {
    let body = format!("{ONE}.select(now() as n, today() as t, now().date() as nd, now().diff_days(datetime\"2000-01-01T00:00:00\") as age)!;");
    let r = &run(&body, &[])[0];
    let (n, t, nd) = (text(&r[0]), text(&r[1]), text(&r[2]));
    assert_eq!(n.len(), 19, "{n}");
    assert_eq!(t, nd);
    assert!(n.starts_with(&t));
    assert!(int(&r[3]) > 9000);
}

#[test]
fn conversions() {
    let body = format!(
        "{ONE}.select(Date(datetime\"2024-05-06T07:08:09\") as a, DateTime(date\"2024-05-06\") as b, Time(datetime\"2024-05-06T07:08:09\") as c, Date(\"2024-05-06 10:00:00\") as d, Date(\"not a date\") as e)!;"
    );
    let r = &run(&body, &[])[0];
    assert_eq!(text(&r[0]), "2024-05-06");
    assert_eq!(text(&r[1]), "2024-05-06 00:00:00");
    assert_eq!(text(&r[2]), "07:08:09");
    assert_eq!(text(&r[3]), "2024-05-06");
    assert_eq!(r[4], Value::Null, "unreadable text becomes NULL, so the type is `Date?`");
}

#[test]
fn filtering_by_date_parts_and_ranges() {
    let rows = run("M.Invoice.where(.InvoiceDate.year() == 2022i32 && .InvoiceDate.month() == 3i32).select(.InvoiceId)!;", &[]);
    let expected = query("SELECT InvoiceId FROM Invoice WHERE InvoiceDate >= '2022-03-01' AND InvoiceDate < '2022-04-01'", &[]);
    assert!(!rows.is_empty());
    assert_eq!(rows, expected);
    let body = "fn recent(since: DateTime) = M.Invoice.where(.InvoiceDate >= since - days(7)).select(.InvoiceId)!;";
    let rows = run(body, &[Value::Text("2022-03-08 00:00:00".into())]);
    assert_eq!(rows, query("SELECT InvoiceId FROM Invoice WHERE InvoiceDate >= '2022-03-01 00:00:00'", &[]));
}

// ----- math --------------------------------------------------------------------------------------

#[test]
fn floor_ceil_round_match_rust() {
    let body = "fn f(x: f64) = M.Genre.where(.GenreId == 1).select(floor(x) as fl, ceil(x) as ce, floor(x * 1.0) as fl2, ceil(-x) as ce2, round(x) as r0, round(x, 1) as r1)!;";
    for x in [-2.5, -2.0, -0.5, -0.25, 0.0, 0.25, 0.5, 2.0, 2.5, 7.75, 1e300, -1e300, 4503599627370497.0, -4503599627370497.0, 9.3e18, -9.3e18] {
        let r: Vec<f64> = run(body, &[Value::Real(x)])[0].iter().map(real).collect();
        assert_eq!(r[0], x.floor(), "floor({x})");
        assert_eq!(r[1], x.ceil(), "ceil({x})");
        assert_eq!(r[2], x.floor(), "floor({x} * 1.0)");
        assert_eq!(r[3], (-x).ceil(), "ceil(-{x})");
        // SQLite rounds halves away from zero, like Rust's f64::round
        assert_eq!(r[4], x.round(), "round({x})");
        if x.abs() < 1e15 {
            assert_eq!(r[5], (x * 10.0).round() / 10.0, "round({x}, 1)");
        }
    }
}

#[test]
fn decimal_math_and_greatest_least() {
    let rows = run(
        "#allow(inexact_decimal, \"compared with f64 rounding\")\nM.Track.where(.TrackId <= 5).order_by(.TrackId).select(.UnitPrice, ceil(.UnitPrice) as c, floor(.UnitPrice) as f, round(.UnitPrice, 1) as r, greatest(.Milliseconds, 300000) as g, least(.Milliseconds, 300000) as l, greatest(.Name, \"C\", \"B\") as s, .Milliseconds)!;",
        &[],
    );
    assert_eq!(rows.len(), 5);
    for r in rows {
        let p = real(&r[0]);
        assert_eq!((real(&r[1]), real(&r[2]), real(&r[3])), (p.ceil(), p.floor(), (p * 10.0).round() / 10.0));
        let ms = int(&r[7]);
        assert_eq!((int(&r[4]), int(&r[5])), (ms.max(300000), ms.min(300000)));
        assert!(text(&r[6]).as_str() >= "C");
    }
}

#[test]
fn math_and_date_errors() {
    let cases: &[(&str, &str)] = &[
        ("M.Track.all_rows().select(ceil(.Milliseconds) as c)!;", "E0319"),
        ("M.Track.all_rows().select(round(.Milliseconds, 2) as c)!;", "E0319"),
        ("M.Track.all_rows().select(round(.UnitPrice, 16) as c)!;", "E0313"),
        ("fn f(n: i64) = M.Track.all_rows().select(round(.UnitPrice, n) as c)!;", "E0313"),
        ("M.Track.all_rows().select(floor(.Name) as c)!;", "E0316"),
        ("M.Track.all_rows().select(floor(f64(.Bytes)) as c)!;", "E0302"),
        ("M.Track.all_rows().select(greatest(.Milliseconds) as c)!;", "E0308"),
        ("M.Track.all_rows().select(greatest(.Milliseconds, 1.5) as c)!;", "E0301"),
        ("M.Track.all_rows().select(greatest(.Milliseconds, .Bytes) as c)!;", "E0302"),
        ("M.Track.all_rows().select(least(true, false) as c)!;", "E0316"),
        ("M.Track.all_rows().select(days(3) as c)!;", "E0354"),
        ("M.Invoice.all_rows().select((days(3) + .InvoiceDate) as c)!;", "E0354"),
        ("M.Invoice.all_rows().select((.InvoiceDate.date() + hours(1)) as c)!;", "E0354"),
        ("M.Invoice.all_rows().select((.Total + days(1)) as c)!;", "E0354"),
        ("M.Invoice.all_rows().select((.InvoiceDate + days(1.5)) as c)!;", "E0301"),
        ("M.Invoice.all_rows().select((.InvoiceDate * days(1)) as c)!;", "E0354"),
        ("M.Invoice.all_rows().select(.InvoiceDate.diff_days(today()) as c)!;", "E0301"),
        ("M.Invoice.all_rows().select(.Total.year() as c)!;", "E0316"),
        ("M.Invoice.all_rows().select(.InvoiceDate.date().hour() as c)!;", "E0316"),
        ("M.Invoice.all_rows().select(.InvoiceDate.date().date() as c)!;", "E0319"),
        ("M.Invoice.all_rows().select(Date(.InvoiceDate.date()) as c)!;", "E0319"),
        ("M.Invoice.all_rows().select(Date(.Total) as c)!;", "E0316"),
        ("M.Invoice.all_rows().select(now(1) as c)!;", "E0308"),
        ("M.Invoice.all_rows().select(.InvoiceDate.year(1) as c)!;", "E0308"),
        ("M.Invoice.where(.InvoiceDate.year() == 2022).select(.InvoiceId)!;", "E0301"),
        ("M.Invoice.all_rows().select(.BillingState.year() as c)!;", "E0316"),
    ];
    for (body, code) in cases {
        let got = codes(body);
        assert!(got.contains(&code.to_string()), "{body}: expected {code}, got {got:?}");
    }
}

// ----- window functions --------------------------------------------------------------------------

struct Track {
    id: i64,
    album: Option<i64>,
    ms: i64,
    name: String,
}

fn tracks() -> Vec<Track> {
    query("SELECT TrackId, AlbumId, Milliseconds, Name FROM Track ORDER BY TrackId", &[])
        .into_iter()
        .map(|r| Track { id: int(&r[0]), album: if r[1] == Value::Null { None } else { Some(int(&r[1])) }, ms: int(&r[2]), name: text(&r[3]) })
        .collect()
}

#[test]
fn row_number_per_partition_matches_rust() {
    let rows = run(
        "M.Track.all_rows().order_by(.TrackId).select(.TrackId, row_number().over(partition_by: .AlbumId, order_by: [.Milliseconds.desc(), .TrackId]) as rn, count().over(partition_by: .AlbumId) as n, sum(.Milliseconds).over(partition_by: .AlbumId) as total)!;",
        &[],
    );
    let ts = tracks();
    let mut groups: HashMap<Option<i64>, Vec<&Track>> = HashMap::new();
    for t in &ts {
        groups.entry(t.album).or_default().push(t);
    }
    let mut expect: HashMap<i64, (i64, i64, i64)> = HashMap::new();
    for g in groups.values_mut() {
        g.sort_by(|a, b| b.ms.cmp(&a.ms).then(a.id.cmp(&b.id)));
        let total: i64 = g.iter().map(|t| t.ms).sum();
        for (i, t) in g.iter().enumerate() {
            expect.insert(t.id, (i as i64 + 1, g.len() as i64, total));
        }
    }
    assert_eq!(rows.len(), ts.len());
    for r in rows {
        assert_eq!((int(&r[1]), int(&r[2]), int(&r[3])), expect[&int(&r[0])], "track {}", int(&r[0]));
    }
}

#[test]
fn lag_lead_and_running_totals_match_rust() {
    let rows = run(
        "M.Track.where(.TrackId <= 50).order_by(.TrackId).select(.TrackId, lag(.Name).over(order_by: .TrackId) as prev, lead(.Milliseconds, 2, -1).over(order_by: .TrackId) as next2, sum(.Milliseconds).over(order_by: .TrackId) as running, first_value(.Name).over(partition_by: .AlbumId, order_by: .TrackId) as first)!;",
        &[],
    );
    let ts: Vec<Track> = tracks().into_iter().filter(|t| t.id <= 50).collect();
    let mut running = 0;
    for (i, (r, t)) in rows.iter().zip(&ts).enumerate() {
        assert_eq!(int(&r[0]), t.id);
        let prev = if i == 0 { Value::Null } else { Value::Text(ts[i - 1].name.clone()) };
        assert_eq!(r[1], prev);
        assert_eq!(int(&r[2]), ts.get(i + 2).map_or(-1, |t| t.ms));
        running += t.ms;
        assert_eq!(int(&r[3]), running);
        let first = ts.iter().find(|u| u.album == t.album).unwrap();
        assert_eq!(text(&r[4]), first.name);
    }
}

#[test]
fn ranks_with_ties() {
    let rows = run(
        "M.Track.where(.TrackId <= 400).order_by(.TrackId).select(.TrackId, .Milliseconds // 60000 as m, rank().over(order_by: .Milliseconds // 60000) as rk, dense_rank().over(order_by: .Milliseconds // 60000) as drk, ntile(4).over(order_by: .TrackId) as q, percent_rank().over(order_by: .TrackId) as pr, cume_dist().over(order_by: .TrackId) as cd)!;",
        &[],
    );
    let mins: Vec<i64> = rows.iter().map(|r| int(&r[1])).collect();
    let n = rows.len();
    let mut distinct = mins.clone();
    distinct.sort();
    distinct.dedup();
    for (i, r) in rows.iter().enumerate() {
        let m = mins[i];
        assert_eq!(int(&r[2]), mins.iter().filter(|&&x| x < m).count() as i64 + 1);
        assert_eq!(int(&r[3]), distinct.iter().position(|&x| x == m).unwrap() as i64 + 1);
        assert_eq!(int(&r[4]), (i * 4 / n) as i64 + 1);
        assert!((real(&r[5]) - i as f64 / (n - 1) as f64).abs() < 1e-12);
        assert!((real(&r[6]) - (i + 1) as f64 / n as f64).abs() < 1e-12);
    }
}

#[test]
fn top_n_per_group_through_let() {
    let rows = run(
        "let ranked = M.Track.all_rows().select(.TrackId, .AlbumId, row_number().over(partition_by: .AlbumId, order_by: [.Milliseconds.desc(), .TrackId]) as rn);
         ranked.where(.rn <= 3).select(.TrackId)!;",
        &[],
    );
    let ts = tracks();
    let mut per: HashMap<Option<i64>, usize> = HashMap::new();
    for t in &ts {
        *per.entry(t.album).or_default() += 1;
    }
    assert_eq!(rows.len(), per.values().map(|&n| n.min(3)).sum::<usize>());
}

#[test]
fn windows_over_groups_and_in_order_by() {
    let rows = run(
        "M.Track.all_rows().group_by(.GenreId).order_by(rank().over(order_by: count().desc()), .GenreId).select(.GenreId, count() as n, rank().over(order_by: count().desc()) as pos)!;",
        &[],
    );
    let expected = query("SELECT GenreId, COUNT(*), rank() OVER (ORDER BY COUNT(*) DESC) FROM Track GROUP BY GenreId ORDER BY 3, GenreId NULLS LAST", &[]);
    assert_eq!(rows, expected);
    assert_eq!(int(&rows[0][2]), 1);
}

#[test]
fn window_aggregates_of_group_aggregates() {
    let rows = run(
        "M.Invoice.all_rows().group_by(.CustomerId).order_by(.CustomerId).select(.CustomerId, count() as n, sum(count()).over(order_by: .CustomerId) as running, max(sum(.InvoiceId)).over() as best)!;",
        &[],
    );
    let expected = query("SELECT CustomerId, COUNT(*), SUM(COUNT(*)) OVER (ORDER BY CustomerId), MAX(SUM(InvoiceId)) OVER () FROM Invoice GROUP BY CustomerId ORDER BY CustomerId", &[]);
    assert_eq!(rows, expected);
    // without `.group_by`, an aggregate inside a window would make the query aggregating
    assert!(codes("M.Invoice.all_rows().select(.InvoiceId, sum(count()).over() as s)!;").contains(&"E0325".to_string()));
}

#[test]
fn floor_of_aggregates_and_windows_stays_in_the_query() {
    let rows = run("M.Invoice.where(.InvoiceId < 30).group_by(.CustomerId).order_by(.CustomerId).select(.CustomerId, count() as n, floor(f64(count()) / 2.0) as half)!;", &[]);
    for r in &rows {
        assert_eq!(real(&r[2]), (int(&r[1]) / 2) as f64);
    }
    let rows = run("M.Invoice.where(.InvoiceId < 30).select(floor(f64(count()) / 2.0) as half, ceil(f64(count()) / 2.0) as up)!;", &[]);
    assert_eq!(rows, vec![vec![Value::Real(14.0), Value::Real(15.0)]]);
    let rows = run("M.Invoice.where(.InvoiceId < 4).order_by(.InvoiceId).select(.InvoiceId, floor(f64(.InvoiceId) + f64(sum(.InvoiceId).over(order_by: .InvoiceId)) / 2.0) as f)!;", &[]);
    let got: Vec<f64> = rows.iter().map(|r| real(&r[1])).collect();
    assert_eq!(got, [1.0, 3.0, 6.0]);
}

#[test]
fn diff_days_counts_fractions_of_seconds() {
    let body = format!("{ONE}.select(datetime\"2020-01-02T00:00:00\".diff_days(datetime\"2020-01-01T00:00:00.5\") as a, datetime\"2020-01-02T00:00:00.5\".diff_days(datetime\"2020-01-01T00:00:00.5\") as b)!;");
    let r: Vec<i64> = run(&body, &[])[0].iter().map(int).collect();
    assert_eq!(r, [0, 1]);
}

#[test]
fn floor_division_of_aggregates_and_windows() {
    let rows = run("M.Invoice.all_rows().group_by(.CustomerId).order_by(.CustomerId).select(.CustomerId, count() as n, sum(.InvoiceId) as s, (count() - 20) // 3 as q, -count() // 2 as q2, sum(.InvoiceId) // count() as q3)!;", &[]);
    for r in rows {
        let (n, s) = (int(&r[1]), int(&r[2]));
        assert_eq!((int(&r[3]), int(&r[4]), int(&r[5])), ((n - 20).div_euclid(3), (-n).div_euclid(2), s.div_euclid(n)));
    }
    let rows = run("M.Invoice.where(.CustomerId == 2).order_by(.InvoiceId).select((row_number().over(order_by: .InvoiceId) - 5) // 2 as h)!;", &[]);
    let got: Vec<i64> = rows.iter().map(|r| int(&r[0])).collect();
    let expect: Vec<i64> = (1..=rows.len() as i64).map(|i| (i - 5).div_euclid(2)).collect();
    assert_eq!(got, expect);
}

#[test]
fn datetime_literals_keep_milliseconds_like_sqlite() {
    let r = &run(&format!("{ONE}.select(datetime\"2024-01-01T10:00:00.5\" as a, datetime\"2024-01-01T10:00:00.000\" as b, time\"10:00:00.25\" as c)!;"), &[])[0];
    assert_eq!((text(&r[0]), text(&r[1]), text(&r[2])), ("2024-01-01 10:00:00.500".into(), "2024-01-01 10:00:00".into(), "10:00:00.250".into()));
    let lag = run("M.Track.where(.TrackId <= 3).order_by(.TrackId).select(lag(.Name, 1, null).over(order_by: .TrackId) as p)!;", &[]);
    assert_eq!(lag[0][0], Value::Null);
}

#[test]
fn window_types_in_the_manifest() {
    let (c, src) = comp(
        "fn w() = M.Track.all_rows().select(.TrackId, row_number().over(order_by: .TrackId) as rn, lag(.Name).over(order_by: .TrackId) as prev, lag(.Name, 1, \"\").over(order_by: .TrackId) as prev2, sum(.Bytes).over() as b, avg(.Milliseconds).over() as a, percent_rank().over(order_by: .TrackId) as p)!;",
        1,
    );
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let v: serde_json::Value = serde_json::from_str(&c.outputs[0].manifest).unwrap();
    let cols = v["queries"][0]["columns"].as_array().unwrap();
    let ty = |n: &str| {
        let c = cols.iter().find(|c| c["name"] == n).unwrap();
        (c["type"].as_str().unwrap().to_string(), c["nullable"].as_bool().unwrap())
    };
    assert_eq!(ty("rn"), ("i64".into(), false));
    assert_eq!(ty("prev"), ("String<200>".into(), true));
    assert_eq!(ty("prev2"), ("String<200>".into(), false));
    assert_eq!(ty("b"), ("i64".into(), true));
    assert_eq!(ty("a"), ("f64".into(), false));
    assert_eq!(ty("p"), ("f64".into(), false));
    // a windowed aggregate keeps every row: not `:one`
    assert_eq!(v["queries"][0]["kind"], "many");
}

#[test]
fn window_errors() {
    let cases: &[(&str, &str)] = &[
        ("M.Track.where(row_number().over(order_by: .Name) > 1).select(.Name)!;", "E0351"),
        ("M.Track.all_rows().group_by(row_number().over(order_by: .Name)).select(count() as n)!;", "E0351"),
        ("M.Track.where(.TrackId == 1).update({ Milliseconds: count().over() })!;", "E0351"),
        ("M.Track.all_rows().select(.Name, row_number().over(order_by: row_number().over(order_by: .Name)) as p)!;", "E0351"),
        ("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, row_number().over(order_by: .AlbumId) as rn).where(.rn > 1)!;", "E0351"),
        ("M.Track.all_rows().select(.Name, row_number() as rn)!;", "E0352"),
        ("M.Track.all_rows().select(.Name, .Name.over() as rn)!;", "E0352"),
        ("M.Track.all_rows().select(.Name, abs(.Milliseconds).over() as rn)!;", "E0352"),
        ("M.Track.all_rows().select(.Name, rank().over() as rn)!;", "E0353"),
        ("M.Track.all_rows().select(.Name, rank().over(.Name) as rn)!;", "E0353"),
        ("M.Track.all_rows().select(.Name, rank().over(order: .Name) as rn)!;", "E0353"),
        ("M.Track.all_rows().select(.Name, rank().over(order_by: .Name, order_by: .TrackId) as rn)!;", "E0353"),
        ("M.Track.all_rows().select(.Name, rank().over(order_by: []) as rn)!;", "E0353"),
        ("M.Track.all_rows().select(.Name, sum(.Milliseconds).over(partition_by: 1) as s)!;", "E0320"),
        ("M.Track.all_rows().select(.Name, ntile(0).over(order_by: .Name) as s)!;", "E0313"),
        ("M.Track.all_rows().select(.Name, lag(.Name, 1, 5).over(order_by: .Name) as s)!;", "E0301"),
        ("M.Track.all_rows().select(.Name, lag(.Name, -1).over(order_by: .Name) as s)!;", "E0313"),
        ("M.Track.all_rows().select(.Name, sum(.Name).over() as s)!;", "E0316"),
        ("M.Track.all_rows().select(.Name, sum(.Milliseconds).over(order_by: .Name) as r, sum(.Milliseconds) as t)!;", "E0307"),
        ("M.Track.all_rows().group_by(.AlbumId).select(.AlbumId, row_number().over(order_by: .Name) as rn)!;", "E0307"),
        ("M.Track.all_rows().select(.Name, f(x: 1) as s)!;", "E0110"),
        ("M.Invoice.where(.InvoiceId < 30).group_by(.CustomerId).select(.CustomerId, sum(row_number().over(order_by: .CustomerId)) as s)!;", "E0351"),
        ("M.Invoice.where(.InvoiceId < 5).select(sum(row_number().over(order_by: .InvoiceId)) as s)!;", "E0351"),
        ("M.Invoice.where(.InvoiceId < 5).group_by(.CustomerId).order_by(max(rank().over(order_by: .CustomerId))).select(.CustomerId, count() as n)!;", "E0351"),
        ("let rec chain = M.Employee.where(.ReportsTo.is_null()).select(.EmployeeId, 0 as depth).union_all(M.Employee.all_rows().join(chain, (e, c) => e.ReportsTo == c.EmployeeId).select((e, c) => (e.EmployeeId, row_number().over(order_by: e.EmployeeId) as depth))); chain.all_rows().all_cols()!;", "E0342"),
        ("M.Invoice.all_rows().select((.InvoiceDate + years(10000)) as d)!;", "E0313"),
        ("M.Invoice.all_rows().select((.InvoiceDate - (days(1) + hours(2))) as d)!;", "E0354"),
        ("M.Invoice.all_rows().select(.InvoiceId, row_number().over(order_by: .InvoiceId) as r).where(.r < 3)!;", "E0310"),
        ("M.Track.all_rows().select(round(.UnitPrice, 1) as r)!;", "inexact_decimal"),
        ("M.Invoice.all_rows().select((.InvoiceDate == datetime\"2024-01-01T00:00:00.1234\") as d)!;", "E0006"),
        ("M.Invoice.all_rows().select((.InvoiceDate - days(4000000)) as d)!;", "E0313"),
    ];
    for (body, code) in cases {
        let got = codes(body);
        assert!(got.contains(&code.to_string()), "{body}: expected {code}, got {got:?}");
    }
}

// ----- date safety: checked formats, interval ranges, shadowed built-ins --------------------------

fn temp_db(name: &str, ddl: &str) -> String {
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("m6_{name}_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&p);
    Connection::open(&p).unwrap().execute_batch(ddl).unwrap();
    p.display().to_string()
}

/// Codes from compiling `body` against `db`, with no allows added.
fn codes_on(db: &str, body: &str) -> Vec<String> {
    let src = format!("#M = sqlite(\"{db}\");\n{body}\n");
    compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default()).diags.iter().map(|d| d.code_str()).collect()
}

#[test]
fn date_functions_need_a_checked_format() {
    let chinook = chinook();
    let lint = "unchecked_date_format".to_string();
    // Chinook's date columns have no CHECK on their format
    for body in [
        "M.Invoice.where(.InvoiceId == 1).select(.InvoiceDate.year() as y)!;",
        "M.Invoice.where(.InvoiceId == 1).select((.InvoiceDate + days(1)) as d)!;",
        "M.Invoice.where(.InvoiceId == 1).select(Date(.InvoiceDate) as d)!;",
        "M.Invoice.where(.InvoiceId == 1).select(now().diff_days(.InvoiceDate) as d)!;",
        "M.Invoice.where(.InvoiceId == 1).select(max(.InvoiceDate).over().year() as y)!;",
        "let l = M.Invoice.all_rows().select(.InvoiceId, .InvoiceDate);\nl.where(.InvoiceId == 1).select(.InvoiceDate.month() as m)!;",
    ] {
        assert!(codes_on(&chinook, body).contains(&lint), "{body}");
    }
    // literals, the clock and date functions produce canonical text; plain comparisons do not parse
    for body in [
        "M.Invoice.where(.InvoiceDate >= datetime\"2022-01-01T00:00:00\").select(.InvoiceId)!;",
        "M.Genre.where(.GenreId == 1).select(now().year() as y, (today() - days(1)).day() as d)!;",
        "#allow(unchecked_date_format, \"canonical\");\nM.Invoice.where(.InvoiceId == 1).select(.InvoiceDate.year() as y)!;",
    ] {
        assert_eq!(codes_on(&chinook, body), Vec::<String>::new(), "{body}");
    }
    // a hand-written CHECK is recognized, with `=` or `IS`
    let db = temp_db(
        "checked",
        "CREATE TABLE E (id INTEGER PRIMARY KEY, d DATE NOT NULL CHECK (d = date(d)), t DATETIME NOT NULL, CHECK (\"t\" IS datetime(\"t\")));
         CREATE TABLE U (id INTEGER PRIMARY KEY, d DATE NOT NULL);",
    );
    assert_eq!(codes_on(&db, "M.E.all_rows().select(.d.year() as y, .t.hour() as h)!;"), Vec::<String>::new());
    assert!(codes_on(&db, "M.U.all_rows().select(.d.year() as y)!;").contains(&lint));
}

#[test]
fn created_tables_check_their_date_formats() {
    let db = temp_db("created", "CREATE TABLE X (id INTEGER PRIMARY KEY);");
    let body = "M.create table Ev { id: i64 @pk @auto, d: Date, dt: DateTime?, t: Time = time\"10:00:00\" }!;
M.Ev.add_column(later: DateTime? = null)!;
M.Ev.insert({ d: date\"2024-01-31\", dt: datetime\"2024-01-31T10:00:00.5\" })!;
M.Ev.all_rows().select(.d.year() as y, (.d + months(1)) as m, (.dt ?? now()).hour() as h, .t.minute() as mi, (.later ?? now()).date() as l)!;";
    let src = format!("#M = sqlite(\"{db}\");\n{body}\n");
    let c = compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert!(c.diags.iter().all(|d| d.severity == yqlc::diag::Severity::Info), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(&c.outputs[0].sql).unwrap();
    // the table now exists in the database: introspection sees the checks, so no lint
    assert_eq!(codes_on(&db, "M.Ev.all_rows().select(.d.year() as y, .t.hour() as h, (.later ?? now()).day() as l)!;"), Vec::<String>::new());
    // SQLite refuses text in another format, and accepts canonical fractions
    for bad in ["INSERT INTO Ev (d) VALUES ('2024/01/31')", "INSERT INTO Ev (d) VALUES ('2024-02-30')", "INSERT INTO Ev (d, dt) VALUES ('2024-01-31', '2024-01-31T10:00')", "INSERT INTO Ev (d, t) VALUES ('2024-01-31', '9:00')"] {
        assert!(conn.execute_batch(bad).is_err(), "{bad}");
    }
    conn.execute_batch("INSERT INTO Ev (d, dt, t) VALUES ('2024-01-31', '2024-01-31 10:00:00.250', '23:59:59.999')").unwrap();
}

#[test]
fn interval_counts_have_a_range_or_a_nullable_result() {
    let (c, src) = comp("fn later(n: i64, m: i64) = M.Invoice.where(.InvoiceId == 1).select((.InvoiceDate + days(n)) as a, (.InvoiceDate - years(m)) as b, (.InvoiceDate + months(m)) as c).first()!;", 1);
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let v: serde_json::Value = serde_json::from_str(&c.outputs[0].manifest).unwrap();
    let q = &v["queries"][0];
    assert_eq!((q["params"][0]["min"].as_i64(), q["params"][0]["max"].as_i64()), (Some(-3_652_425), Some(3_652_425)));
    // used for years and months: the tighter range
    assert_eq!((q["params"][1]["min"].as_i64(), q["params"][1]["max"].as_i64()), (Some(-9999), Some(9999)));
    assert!(q["columns"].as_array().unwrap().iter().all(|c| c["nullable"] == false));
    // a count computed from a column is not checked anywhere: the result may be NULL
    let (c, _) = comp("fn f() = M.Invoice.all_rows().select((.InvoiceDate + days(.CustomerId * 1000000)) as d)!;", 1);
    let v: serde_json::Value = serde_json::from_str(&c.outputs[0].manifest).unwrap();
    assert_eq!(v["queries"][0]["columns"][0]["nullable"], true);
    assert!(codes("M.Invoice.all_rows().select((.InvoiceDate + days(.CustomerId)).year() as y)!;").contains(&"E0302".to_string()));
}

#[test]
fn shadowed_builtins_need_an_allow() {
    let lint = "shadowed_builtin".to_string();
    for body in [
        "fn days(n: i64) = M.Genre.where(.GenreId == n).select(.Name)!;",
        "fn round(q: Query<Genre>) = q.select(.Name);\nround(M.Genre.all_rows())!;",
        "fn count(n: i64) = n + 1;\nM.Genre.where(.GenreId == count(1)).select(.Name)!;",
    ] {
        assert!(codes(body).contains(&lint), "{body}");
    }
    assert_eq!(codes("#allow(shadowed_builtin, \"our own helper\")\nfn days(n: i64) = M.Genre.where(.GenreId == n).select(.Name)!;"), Vec::<String>::new());
    // with the allow, a call goes to the fn, and the error says so
    let (c, src) = comp("#allow(shadowed_builtin, \"test\")\nfn days(n: i64) = n * 2;\nM.Invoice.where(.InvoiceId == 1).select((.InvoiceDate + days(1)) as d)!;", 1);
    let out = yqlc::render_human(&c, "t.yql", &src, false, false);
    assert!(out.contains("calls the fn `days` of this file"), "{out}");
}

// ----- findings of the date-safety review --------------------------------------------------------

#[test]
fn unchecked_dates_through_set_operations_lets_and_databases() {
    let lint = "unchecked_date_format".to_string();
    let db = temp_db(
        "review",
        "CREATE TABLE E (id INTEGER PRIMARY KEY, d DATE NOT NULL CHECK (d IS date(d)));
         CREATE TABLE U (id INTEGER PRIMARY KEY, d DATE NOT NULL, eid INTEGER NOT NULL REFERENCES E(id));",
    );
    for body in [
        // every part of a set operation counts, in any order
        "let l = M.E.all_rows().select(.d).union(M.U.all_rows().select(.d));\nl.all_rows().select(.d.year() as y)!;",
        "let l = M.E.all_rows().select(.d).union_all(M.U.all_rows().select(.d));\nlet l2 = l.all_rows().select(.d);\nl2.all_rows().select(.d.year() as y)!;",
        // the step of a recursive `let` too
        "let rec r = M.E.where(.id == 1).select(.id, .d).union_all(M.U.all_rows().join(r, (u, x) => u.eid == x.id).select((u, x) => (u.id + 100 as id, u.d)));\nr.all_rows().select(.d.year() as y)!;",
    ] {
        assert!(codes_on(&db, body).contains(&lint), "{body}");
    }
    // a `let` over a self-join of a checked table is checked
    assert_eq!(codes_on(&db, "let l = M.E.all_rows().join(M.E, (a, b) => a.id == b.id).select((a, b) => (a.id, b.d));\nl.all_rows().select(.d.year() as y)!;"), Vec::<String>::new());
    // a table of the same name in another database does not count
    let other = temp_db("review_other", "CREATE TABLE U (id INTEGER PRIMARY KEY, d DATE NOT NULL CHECK (d IS date(d)));");
    let body = format!("#G = sqlite(\"{other}\");\nlet l = M.U.all_rows().select(.d);\nl.all_rows().select(.d.year() as y)!;\nG.U.all_rows().select(.d)!;");
    assert!(codes_on(&db, &body).contains(&lint));
}

#[test]
fn only_exact_format_checks_count() {
    let lint = "unchecked_date_format".to_string();
    for (name, ddl) in [
        ("or", "CREATE TABLE T (id INTEGER PRIMARY KEY, d DATE NOT NULL CHECK (d IS date(d) OR length(d) > 0));"),
        ("comment", "CREATE TABLE T (id INTEGER PRIMARY KEY, d DATE NOT NULL -- TODO CHECK (d IS date(d))\n);"),
        ("string", "CREATE TABLE T (id INTEGER PRIMARY KEY, note TEXT DEFAULT 'check(d is date(d))', d DATE NOT NULL);"),
        ("other_col", "CREATE TABLE T (id INTEGER PRIMARY KEY, d DATE NOT NULL, dd DATE NOT NULL CHECK (dd IS date(dd)));"),
    ] {
        let db = temp_db(&format!("exact_{name}"), ddl);
        assert!(codes_on(&db, "M.T.all_rows().select(.d.year() as y)!;").contains(&lint), "{name}");
    }
    // a DateTime column suggests the right function
    let c = compile(&format!("#M = sqlite(\"{}\");\nM.Invoice.where(.InvoiceId == 1).select(.InvoiceDate.hour() as h)!;\n", chinook()), "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default());
    assert!(c.diags.iter().any(|d| format!("{d:?}").contains("IS datetime(")));
}

#[test]
fn literal_date_shifts_out_of_range_and_negated_params() {
    for body in [
        "M.Genre.where(.GenreId == 1).select((date\"9999-12-31\" + days(1)) as d)!;",
        "M.Genre.where(.GenreId == 1).select((date\"0000-01-01\" - days(1)) as d)!;",
        "M.Genre.where(.GenreId == 1).select((datetime\"9999-12-31T23:59:59\" + seconds(1)) as d)!;",
        "M.Genre.where(.GenreId == 1).select((date\"9999-01-31\" + months(12)) as d)!;",
    ] {
        assert!(codes(body).contains(&"E0313".to_string()), "{body}");
    }
    assert_eq!(codes("M.Genre.where(.GenreId == 1).select((date\"9999-01-31\" + months(11)) as d, (date\"2024-01-31\" - years(2024)) as e)!;"), Vec::<String>::new());
    // `-n` is a parameter count as well: a range, and a non-null result
    let (c, _) = comp("fn f(n: i64) = M.Invoice.where(.InvoiceId == 1).select((.InvoiceDate + days(-n)) as d).first()!;", 1);
    let v: serde_json::Value = serde_json::from_str(&c.outputs[0].manifest).unwrap();
    assert_eq!(v["queries"][0]["params"][0]["max"].as_i64(), Some(3_652_425));
    assert_eq!(v["queries"][0]["columns"][0]["nullable"], false);
    // built-ins that are planned can't be taken over either
    assert!(codes("fn raw(n: i64) = n + 1;\nM.Genre.where(.GenreId == raw(1)).select(.Name)!;").contains(&"shadowed_builtin".to_string()));
}
