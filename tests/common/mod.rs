//! Helpers shared by the integration tests: a `media-transcriber-mcp` process
//! driven over stdio, and golden files to compare its output with.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

/// Set to rewrite golden files with the current output instead of comparing.
pub const RECORD_ENV: &str = "MT_RECORD_GOLDEN";

/// A `media-transcriber-mcp` process driven over its stdin/stdout.
pub struct StdioServer {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
    timeout: Duration,
}

impl StdioServer {
    /// Starts `command`; every response must arrive within `timeout`.
    pub fn spawn(mut command: Command, timeout: Duration) -> Self {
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
            timeout,
        }
    }

    pub fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("write to media-transcriber-mcp");
        self.stdin
            .flush()
            .expect("flush media-transcriber-mcp stdin");
    }

    /// The response to request `id`, skipping any notification before it.
    pub fn response(&self, id: u64) -> Value {
        loop {
            let message = self
                .messages
                .recv_timeout(self.timeout)
                .unwrap_or_else(|_| panic!("no response to request {id}"));
            if message["id"] == id {
                return message;
            }
        }
    }

    /// Sends `initialize` as request `id` and then `notifications/initialized`,
    /// returning the `initialize` response.
    pub fn handshake(&mut self, id: u64, client_name: &str) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": client_name, "version": "1.5.31"}
            }
        }));
        let initialize = self.response(id);
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        initialize
    }
}

impl Drop for StdioServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Compares `actual` with the golden file at `path`.
///
/// With [`RECORD_ENV`] set, writes `actual` there instead. Line endings are
/// normalised first, so a checkout with CRLF endings still compares equal.
pub fn check_golden(path: &Path, actual: &str) -> Result<(), String> {
    if std::env::var_os(RECORD_ENV).is_some() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).expect("create the golden directory");
        }
        std::fs::write(path, actual).expect("write the golden file");
        return Ok(());
    }
    let expected = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read golden {path:?} ({e}); record it with {RECORD_ENV}=1"))?;
    if expected.replace("\r\n", "\n") == actual.replace("\r\n", "\n") {
        Ok(())
    } else {
        Err(format!(
            "{path:?} differs.\n--- expected\n{expected}\n--- actual\n{actual}\n\
             If the change is intended, record it again with {RECORD_ENV}=1"
        ))
    }
}
