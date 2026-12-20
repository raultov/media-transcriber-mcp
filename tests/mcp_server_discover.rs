//! `media-transcriber-mcp` must answer a request it does not implement with a
//! JSON-RPC error, even before `initialize`. The Antigravity CLI (agy) and
//! opencode send `server/discover` first; a server that stays silent leaves
//! them waiting for it to connect. The handshake must then work on the same
//! connection.
//!
//! The public contract is checked here too: the `tools/list` result and the
//! command line, against the golden files under `tests/contracts/`. Record
//! them again with `MT_RECORD_GOLDEN=1` when a change is intended.
//!
//! Runs the built binary over stdio. The Whisper model is loaded on the first
//! tool call, so no model, GPU or network is needed.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::json;

use common::{StdioServer, check_golden};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);

/// Environment variables the server reads; cleared so the host's settings
/// cannot leak into the recorded command line.
const SERVER_ENV: [&str; 4] = [
    "WHISPER_MODEL_PATH",
    "WHISPER_NO_GPU",
    "WHISPER_GPU_DEVICE",
    "WHISPER_MODEL_IDLE_TIMEOUT",
];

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

/// The server binary with tool stubs on `PATH` and no server settings from
/// the environment.
fn server_command(stubs: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_media-transcriber-mcp"));
    with_tool_stubs(&mut command, stubs);
    for var in SERVER_ENV {
        command.env_remove(var);
    }
    command
}

fn contract(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("contracts")
        .join(name)
}

/// Standard output of the server run with `args`, which must succeed.
fn cli_output(args: &[&str]) -> String {
    let stubs = tempfile::tempdir().expect("temporary directory");
    let output = server_command(stubs.path())
        .args(args)
        .output()
        .expect("media-transcriber-mcp runs");
    assert!(output.status.success(), "{args:?}: {output:?}");
    // The usage line names the binary as invoked, `.exe` included on Windows.
    String::from_utf8(output.stdout)
        .expect("UTF-8 output")
        .replace("media-transcriber-mcp.exe", "media-transcriber-mcp")
}

#[test]
fn server_discover_before_initialize_gets_an_error_and_the_handshake_still_works() {
    let stubs = tempfile::tempdir().expect("temporary directory");
    let mut server = StdioServer::spawn(server_command(stubs.path()), RESPONSE_TIMEOUT);

    server.send(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": {}}
    }));
    let discover = server.response(1);
    assert_eq!(discover["error"]["code"], -32601, "{discover}");
    assert!(discover.get("result").is_none(), "{discover}");

    let initialize = server.handshake(2, "agy");
    assert_eq!(
        initialize["result"]["serverInfo"]["name"], "media-transcriber-mcp",
        "{initialize}"
    );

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

#[test]
fn tools_list_matches_the_recorded_contract() {
    let stubs = tempfile::tempdir().expect("temporary directory");
    let mut server = StdioServer::spawn(server_command(stubs.path()), RESPONSE_TIMEOUT);
    server.handshake(1, "contract-test");

    server.send(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}));
    let tools = server.response(2);
    let listed = serde_json::to_string_pretty(&tools["result"]).expect("serialise tools/list");
    check_golden(&contract("tools_list.json"), &format!("{listed}\n"))
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn command_line_matches_the_recorded_contract() {
    check_golden(&contract("cli_help.txt"), &cli_output(&["--help"]))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        cli_output(&["--version"]),
        format!("media-transcriber-mcp {}\n", env!("CARGO_PKG_VERSION"))
    );
}
