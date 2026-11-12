//! The conversions `bool(…)`, `i64(bool)`, `Bytes(…)`, `Uuid(…)`, `Json(…)`, `String(Json)` and the
//! string methods `.substr(start, len)` and `.repeat(k)`, run on Chinook.
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use std::path::PathBuf;
use yqlc::{Compiled, FsLoader, Options, compile};

fn chinook() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/test_db/Chinook_Sqlite.sqlite").to_string()
}

fn comp(body: &str) -> (Compiled, String) {
    let src = format!("#M = sqlite(\"{}\");\n#allow(unenforced_types, \"Chinook's data is trusted in these tests\");\n{body}\n", chinook());
    (compile(&src, "t.yql", &FsLoader { base_dir: PathBuf::from("/") }, &Options::default()), src)
}

fn codes(body: &str) -> Vec<String> {
    comp(body).0.diags.iter().map(|d| d.code_str()).collect()
}

/// The one row of the last statement of `body`, run with `params`.
fn row(body: &str, params: &[Value]) -> Vec<Value> {
    let (c, src) = comp(body);
    assert!(c.diags.is_empty(), "{}", yqlc::render_human(&c, "t.yql", &src, false, false));
    let sql = c.outputs[0].sql.lines().rfind(|l| !l.starts_with("--") && !l.is_empty()).unwrap().to_string();
    let conn = Connection::open(chinook()).unwrap();
    let mut st = conn.prepare(&sql).unwrap_or_else(|e| panic!("bad SQL: {e}\n{sql}"));
    let n = st.column_count();
    st.query_row(params_from_iter(params.iter()), |r| (0..n).map(|i| r.get::<_, Value>(i)).collect()).unwrap()
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

const ONE: &str = "M.Genre.where(.GenreId == 1)";

#[test]
fn conversions() {
    let r = row(
        &format!(
            "{ONE}.select(bool(0) as f, bool(-3) as t, i64(true) as one, Bytes(\"héllo\") as b, Uuid(\"0F8FAD5B-D9CB-469F-A165-70867728950E\") as u, Uuid(\"nope\") as bad, Uuid(\"0f8fad5b-d9cb-469f-a165-70867728950\") as short, Json(\"{{\\\"a\\\": 1}}\") as j, Json(\"{{a:1}}\") as badj, String(Json(\"[1]\") ?? Json(\"[]\") ?? Json(\"0\")) as js)!;"
        ),
        &[],
    );
    assert_eq!(
        r,
        [
            Value::Integer(0),
            Value::Integer(1),
            Value::Integer(1),
            Value::Blob("héllo".as_bytes().to_vec()),
            text("0f8fad5b-d9cb-469f-a165-70867728950e"),
            Value::Null,
            Value::Null,
            text("{\"a\": 1}"),
            Value::Null,
            text("[1]"),
        ]
    );
    // parsed values are nullable, so they must be handled
    assert!(codes(&format!("{ONE}.select((Uuid(\"x\") == uuid\"0f8fad5b-d9cb-469f-a165-70867728950e\") as e)!;")).contains(&"E0302".to_string()));
    for (body, code) in [
        ("bool(\"true\")", "E0316"),
        ("bool(1.5)", "E0316"),
        ("bool(true)", "E0319"),
        ("Bytes(1)", "E0316"),
        ("Uuid(1)", "E0316"),
        ("Json(1)", "E0316"),
        ("String(b\"x\")", "E0316"),
        ("String(true)", "E0316"),
        ("i32(\"1\")", "E0316"),
        ("Uuid(uuid\"0f8fad5b-d9cb-469f-a165-70867728950e\")", "E0319"),
    ] {
        let got = codes(&format!("{ONE}.select({body} as x)!;"));
        assert!(got.contains(&code.to_string()), "{body}: {got:?}");
    }
}

#[test]
fn substr_and_repeat() {
    let r = row(&format!("{ONE}.select((.Name ?? \"\").substr(0, 2) as a, (.Name ?? \"\").substr(1, 100) as b, (.Name ?? \"\").repeat(3) as r, \"ab\".repeat(0) as e, \"x%_\".repeat(2) as w, \"héllo\".substr(1, 3) as u)!;"), &[]);
    assert_eq!(r, [text("Ro"), text("ock"), text("RockRockRock"), text(""), text("x%_x%_"), text("éll")]);
    // computed starts, lengths and counts: negatives count as 0
    let body = "fn f(s: i64, l: i64, k: i64) = M.Genre.where(.GenreId == 1).select((.Name ?? \"\").substr(s, l) as a, (.Name ?? \"\").repeat(k) as r)!;";
    for (s, l, k, a, rep) in [(-2, 2, 2, "Ro", "RockRock"), (1, -5, -1, "", ""), (0, 0, 1, "", "Rock"), (2, 100, 0, "ck", "")] {
        assert_eq!(row(body, &[Value::Integer(s), Value::Integer(l), Value::Integer(k)]), [text(a), text(rep)], "s={s} l={l} k={k}");
    }
}

#[test]
fn string_lengths_of_substr_and_repeat() {
    let (c, _) = comp("fn f(n: i64) = M.Genre.where(.GenreId == 1).select(\"abc\".substr(1, 2) as a, \"abc\".substr(0, 10) as b, \"abc\".substr(n, 2) as c, \"abc\".substr(0, n) as d, \"ab\".repeat(3) as e, \"ab\".repeat(n) as g)!;");
    let v: serde_json::Value = serde_json::from_str(&c.outputs[0].manifest).unwrap();
    let ty = |n: &str| v["queries"][0]["columns"].as_array().unwrap().iter().find(|c| c["name"] == n).unwrap()["type"].as_str().unwrap().to_string();
    assert_eq!([ty("a"), ty("b"), ty("c"), ty("d"), ty("e"), ty("g")], ["String<2>", "String<3>", "String<2>", "String<3>", "String<6>", "String"]);
    for (body, code) in [
        ("\"abc\".substr(-1, 2)", "E0313"),
        ("\"abc\".substr(0, -2)", "E0313"),
        ("\"abc\".repeat(-1)", "E0313"),
        ("\"abc\".substr(0)", "E0308"),
        ("\"abc\".substr(0, 1.5)", "E0301"),
        ("(1).repeat(2)", "E0316"),
        ("\"a\".repeat(9223372036854775807)", "E0313"),
    ] {
        let got = codes(&format!("{ONE}.select({body} as x)!;"));
        assert!(got.contains(&code.to_string()), "{body}: {got:?}");
    }
}
