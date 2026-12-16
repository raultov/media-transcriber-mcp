//! `media-transcriber-mcp` must answer a request it does not implement with a
//! JSON-RPC error, even before `initialize`. The Antigravity CLI (agy) and
//! opencode send `server/discover` first; a server that stays silent leaves
//! them waiting for it to connect. The handshake must then work on the same
//! connection.
//!
//! Runs the built binary over stdio. The Whisper model is loaded on the first
//! tool call, so no model, GPU or network is needed.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);

/// A `media-transcriber-mcp` process driven over its stdin/stdout.
struct StdioServer {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
}

impl StdioServer {
    fn spawn(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("media-transcriber-mcp starts");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (sender, messages) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            messages,
        }
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("write to media-transcriber-mcp");
        self.stdin
            .flush()
            .expect("flush media-transcriber-mcp stdin");
    }

    /// The response to request `id`, skipping any notification before it.
    fn response(&self, id: u64) -> Value {
        loop {
            let message = self
                .messages
                .recv_timeout(RESPONSE_TIMEOUT)
                .unwrap_or_else(|_| panic!("no response to request {id}"));
            if message["id"] == id {
                return message;
            }
        }
    }
}

impl Drop for StdioServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The server checks at startup that `ffmpeg` and `yt-dlp` start, and
/// `tools/list` never runs them. On Unix, stubs first on `PATH` stand in for
/// them, so the test does not need them installed; elsewhere the real tools
/// must be on `PATH`, as they must for the server itself.
#[cfg(unix)]
fn with_tool_stubs(command: &mut Command, dir: &Path) {
    use std::os::unix::fs::PermissionsExt;

    for tool in ["ffmpeg", "yt-dlp"] {
        let stub = dir.join(tool);
        std::fs::write(&stub, "#!/bin/sh\nexit 0\n").expect("write tool stub");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))
            .expect("make tool stub executable");
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&path));
    command.env("PATH", std::env::join_paths(dirs).expect("PATH entries"));
}

#[cfg(not(unix))]
fn with_tool_stubs(_command: &mut Command, _dir: &Path) {}

#[test]
fn server_discover_before_initialize_gets_an_error_and_the_handshake_still_works() {
    let stubs = tempfile::tempdir().expect("temporary directory");
    let mut command = Command::new(env!("CARGO_BIN_EXE_media-transcriber-mcp"));
    with_tool_stubs(&mut command, stubs.path());
    let mut server = StdioServer::spawn(command);

    server.send(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": {}}
    }));
    let discover = server.response(1);
    assert_eq!(discover["error"]["code"], -32601, "{discover}");
    assert!(discover.get("result").is_none(), "{discover}");

    server.send(&json!({
        "jsonrpc": "2.0", "id": 2, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "agy", "version": "1.5.31"}
        }
    }));
    let initialize = server.response(2);
    assert_eq!(
        initialize["result"]["serverInfo"]["name"], "media-transcriber-mcp",
        "{initialize}"
    );

    server.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    server.send(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}}));
    let tools = server.response(3);
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("tools/list result: {tools}"))
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"transcribe_media"), "{names:?}");
}
