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
