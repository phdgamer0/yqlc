//! Drives `yqlc lsp` over stdio like an editor would.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

struct Client {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Client {
    fn send(&mut self, v: Value) {
        let body = v.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        let mut len = 0;
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "server closed stdout");
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(v) = line.strip_prefix("Content-Length:") {
                len = v.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; len];
        self.stdout.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }
}

#[test]
fn diagnostics_quick_fixes_and_hover() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_yqlc")).args(["lsp", "--stdio"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut c = Client { stdin: child.stdin.take().unwrap(), stdout: BufReader::new(child.stdout.take().unwrap()) };

    c.send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": {} } }));
    let init = c.recv();
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["capabilities"]["positionEncoding"], "utf-16");
    c.send(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));

    // the database path is relative to the document, like on the command line
    let uri = format!("file://{}/docs/scratch%20file.yql", env!("CARGO_MANIFEST_DIR"));
    let text = "#Music = sqlite(\"../test_db/Chinook_Sqlite.sqlite\");\n-- é\nMusic.Track.where(.trackid == 1).select(.Name)!;\n";
    c.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "yql", "version": 1, "text": text } } }));
    let pd = c.recv();
    assert_eq!(pd["method"], "textDocument/publishDiagnostics");
    let diags = pd["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0]["code"], "E0202");
    assert_eq!(diags[0]["severity"], 1);
    assert_eq!(diags[0]["range"]["start"], json!({ "line": 2, "character": 19 }));

    c.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "textDocument/codeAction", "params": { "textDocument": { "uri": uri }, "range": diags[0]["range"], "context": { "diagnostics": [] } } }));
    let ca = c.recv();
    let edit = &ca["result"][0]["edit"]["changes"][&uri][0];
    assert_eq!(edit["newText"], "TrackId");
    assert_eq!(ca["result"][0]["isPreferred"], true);

    c.send(json!({ "jsonrpc": "2.0", "id": 3, "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": 2, "character": 21 } } }));
    let hv = c.recv();
    assert!(hv["result"]["contents"]["value"].as_str().unwrap().contains("E0202"), "{hv}");

    // completion after `(.`: the columns of Track; after `Music.`: the tables
    c.send(json!({ "jsonrpc": "2.0", "id": 5, "method": "textDocument/completion", "params": { "textDocument": { "uri": uri }, "position": { "line": 2, "character": 19 } } }));
    let items = c.recv()["result"].as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(items.contains(&"TrackId".to_string()) && items.contains(&"Milliseconds".to_string()), "{items:?}");
    c.send(json!({ "jsonrpc": "2.0", "id": 6, "method": "textDocument/completion", "params": { "textDocument": { "uri": uri }, "position": { "line": 2, "character": 6 } } }));
    let items = c.recv()["result"].as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(items.contains(&"Album".to_string()) && items.contains(&"Track".to_string()), "{items:?}");
    // hover on a table shows its columns
    c.send(json!({ "jsonrpc": "2.0", "id": 7, "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": 2, "character": 8 } } }));
    let hv = c.recv();
    assert!(hv["result"]["contents"]["value"].as_str().unwrap().contains("Milliseconds"), "{hv}");

    // a fixed text clears the diagnostics; several quick changes are coalesced into one check
    for (v, t) in [(2, text.replace("trackid", "Track")), (3, text.replace("trackid", "TrackId"))] {
        c.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": { "textDocument": { "uri": uri, "version": v }, "contentChanges": [{ "text": t }] } }));
    }
    let mut last = c.recv();
    while last["params"]["diagnostics"].as_array().is_some_and(|d| !d.is_empty()) {
        last = c.recv();
    }
    assert_eq!(last["params"]["diagnostics"], json!([]));

    c.send(json!({ "jsonrpc": "2.0", "id": 4, "method": "shutdown" }));
    assert_eq!(c.recv()["id"], 4);
    c.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
    assert!(child.wait().unwrap().success());
}

#[test]
fn format_document() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_yqlc")).args(["lsp"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut c = Client { stdin: child.stdin.take().unwrap(), stdout: BufReader::new(child.stdout.take().unwrap()) };
    c.send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": {} } }));
    assert_eq!(c.recv()["result"]["capabilities"]["documentFormattingProvider"], true);
    let uri = "untitled:Untitled-1";
    let text = "#M = sqlite(\"x.db\");\nM.T.where( .a==1 ).select(.b)!; -- é\n";
    c.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "yql", "version": 1, "text": text } } }));
    let _ = c.recv();
    c.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "textDocument/formatting", "params": { "textDocument": { "uri": uri }, "options": { "tabSize": 2, "insertSpaces": true } } }));
    let r = c.recv();
    assert_eq!(r["id"], 2);
    let edit = &r["result"][0];
    assert_eq!(edit["newText"], "#M = sqlite(\"x.db\");\nM.T.where(.a == 1).select(.b)!; -- é\n");
    // the edit covers the whole document (in UTF-16 units)
    assert_eq!(edit["range"]["end"], json!({ "line": 2, "character": 0 }));
    // code that cannot be read is not formatted
    c.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": { "textDocument": { "uri": uri, "version": 2 }, "contentChanges": [{ "text": "M.T.where(.a == 1!;" }] } }));
    let _ = c.recv();
    c.send(json!({ "jsonrpc": "2.0", "id": 3, "method": "textDocument/formatting", "params": { "textDocument": { "uri": uri }, "options": { "tabSize": 4, "insertSpaces": true } } }));
    let r = c.recv();
    assert!(r["error"]["message"].as_str().unwrap().contains("unbalanced"), "{r}");
    c.send(json!({ "jsonrpc": "2.0", "id": 4, "method": "shutdown" }));
    let _ = c.recv();
    c.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
    child.wait().unwrap();
}

#[test]
fn row_counts_as_inlay_hints_and_results_on_hover() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_yqlc")).args(["lsp"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut c = Client { stdin: child.stdin.take().unwrap(), stdout: BufReader::new(child.stdout.take().unwrap()) };
    c.send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": { "workspace": { "inlayHint": { "refreshSupport": true } } } } }));
    assert_eq!(c.recv()["result"]["capabilities"]["inlayHintProvider"], true);
    let uri = format!("file://{}/docs/hints.yql", env!("CARGO_MANIFEST_DIR"));
    let text = "#Music = sqlite(\"../test_db/Chinook_Sqlite.sqlite\");\n#allow(unenforced_types, \"trusted\");\nMusic.Track.where(.TrackId <= 10).select(.Name, .Milliseconds // 1000 as secs)!;\nMusic.Genre.where(.GenreId > 20).delete()!;\n";
    c.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "yql", "version": 1, "text": text } } }));
    let pd = c.recv();
    // the counts are not diagnostics
    assert_eq!(pd["params"]["diagnostics"], json!([]), "{pd}");
    // the client is asked to fetch the hints again; its answer needs no reply
    let refresh = c.recv();
    assert_eq!(refresh["method"], "workspace/inlayHint/refresh");
    c.send(json!({ "jsonrpc": "2.0", "id": refresh["id"], "result": null }));
    c.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "textDocument/inlayHint", "params": { "textDocument": { "uri": uri }, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 9, "character": 0 } } } }));
    let hints = c.recv()["result"].clone();
    assert_eq!(hints[0]["label"], "returns 10 rows", "{hints}");
    let bang = text.lines().nth(2).unwrap().find("!;").unwrap();
    assert_eq!(hints[0]["position"], json!({ "line": 2, "character": bang + 1 }));
    assert_eq!(hints[1]["label"], "5 of 25 rows (20.0%)", "{hints}");
    // an edit above keeps the hints, moved with their statements
    let edited = format!("-- note\n{text}");
    c.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": { "textDocument": { "uri": uri, "version": 2 }, "contentChanges": [{ "text": edited }] } }));
    let _ = c.recv();
    c.send(json!({ "jsonrpc": "2.0", "id": 3, "method": "textDocument/inlayHint", "params": { "textDocument": { "uri": uri }, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 9, "character": 0 } } } }));
    let hints = c.recv()["result"].clone();
    assert_eq!(hints[0]["position"], json!({ "line": 3, "character": bang + 1 }), "{hints}");
    // hovering the `!` shows the result
    c.send(json!({ "jsonrpc": "2.0", "id": 4, "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": 3, "character": bang } } }));
    let hv = c.recv();
    let md = hv["result"]["contents"]["value"].as_str().unwrap().to_string();
    assert!(md.contains("returns rows") && md.contains("Name: String<200>,") && md.contains("secs: i64,") && md.contains("returns 10 rows"), "{md}");
    c.send(json!({ "jsonrpc": "2.0", "id": 5, "method": "shutdown" }));
    let _ = c.recv();
    c.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
    child.wait().unwrap();
}

#[test]
fn hovers_show_what_queries_return() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_yqlc")).args(["lsp"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut c = Client { stdin: child.stdin.take().unwrap(), stdout: BufReader::new(child.stdout.take().unwrap()) };
    c.send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": {} } }));
    let _ = c.recv();
    let uri = format!("file://{}/docs/hovers.yql", env!("CARGO_MANIFEST_DIR"));
    let text = "#Music = sqlite(\"../test_db/Chinook_Sqlite.sqlite\");\n#allow(unenforced_types, \"trusted\");\nlet long = Music.Track.where(.Milliseconds > 300000).select(.TrackId, .Name);\nlong.all_rows().order_by(.TrackId).select(.Name).first()!;\n";
    c.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "yql", "version": 1, "text": text } } }));
    let _ = c.recv();
    let hover = |c: &mut Client, id: i64, line: usize, character: usize| -> String {
        c.send(json!({ "jsonrpc": "2.0", "id": id, "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character } } }));
        c.recv()["result"]["contents"]["value"].as_str().unwrap_or("").to_string()
    };
    // a `let`: its source and its typed columns
    let md = hover(&mut c, 2, 3, 1);
    assert!(md.contains("let long =") && md.contains("TrackId: i64,") && md.contains("Name: String<200>,"), "{md}");
    // a method of a statement: what the statement returns
    let at = text.lines().nth(3).unwrap().find("order_by").unwrap() + 2;
    let md = hover(&mut c, 3, 3, at);
    assert!(md.contains("returns at most one row") && md.contains("Name: String<200>,"), "{md}");
    c.send(json!({ "jsonrpc": "2.0", "id": 9, "method": "shutdown" }));
    let _ = c.recv();
    c.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
    child.wait().unwrap();
}

#[test]
fn huge_content_length_ends_the_server_cleanly() {
    for len in ["18446744073709551615", "9000000000000000000"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_yqlc")).args(["lsp"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(format!("Content-Length: {len}\r\n\r\n{{}}").as_bytes()).unwrap();
        let status = child.wait().unwrap();
        assert!(status.code().is_some(), "killed by a signal: {status}");
    }
}
