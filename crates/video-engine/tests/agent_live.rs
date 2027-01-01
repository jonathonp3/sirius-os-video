//! Live MCP test against the real sirius-video daemon on an isolated socket.
//!
//! The daemon needs GStreamer and the `shmsink` element from
//! gstreamer1-plugins-bad-free just to create its video sink. When those are
//! unavailable in the test environment the test exits successfully without
//! exercising the daemon; the unit tests cover the MCP and path logic without
//! GStreamer initialization.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sirius_video_client::Client;
use sirius_video_protocol::{EmptyParams, PlaylistCreateParams, PlaylistGetResult};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("sirius-video-live-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct DaemonGuard {
    child: Child,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct McpProcess {
    child: Child,
    stdin: std::process::ChildStdin,
    responses: mpsc::Receiver<String>,
}

impl McpProcess {
    fn start(binary: &Path, socket: &Path) -> Self {
        let mut child = Command::new(binary)
            .arg("--mcp")
            .arg("--socket")
            .arg(socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawning sirius-video --mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, responses) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let _ = sender.send(line);
            }
        });
        Self {
            child,
            stdin,
            responses,
        }
    }

    fn request(&mut self, request: Value) -> Value {
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
        let line = self
            .responses
            .recv_timeout(Duration::from_secs(20))
            .expect("MCP server did not answer");
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_wav(path: &Path) {
    let samples: u32 = 8_000;
    let data_len = samples * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8_000u32.to_le_bytes());
    bytes.extend_from_slice(&16_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(44 + data_len as usize, 0);
    fs::write(path, bytes).unwrap();
}

fn tool_json(response: &Value) -> Value {
    let result = &response["result"];
    assert!(
        result.get("isError").is_none(),
        "tool failed: {}",
        serde_json::to_string(result).unwrap()
    );
    let text = result["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text)
        .unwrap_or_else(|error| panic!("tool did not return JSON: {text} ({error})"))
}

#[test]
fn live_mcp_daemon_state_and_playlists() {
    let directory = TempDir::new();
    let root = directory.path();
    let runtime = root.join("runtime");
    let data = root.join("data");
    let cache = root.join("cache");
    let home = root.join("home");
    for path in [&runtime, &data, &cache, &home] {
        fs::create_dir_all(path).unwrap();
    }
    let socket = root.join("daemon.sock");
    let frame_socket = root.join("frame.sock");
    let database = root.join("video.db");
    let media = root.join("tone.wav");
    write_wav(&media);

    let binary = Path::new(env!("CARGO_BIN_EXE_sirius-video"));
    let daemon_log = fs::File::create(root.join("daemon.log")).unwrap();
    let child = Command::new(binary)
        .arg("--socket")
        .arg(&socket)
        .arg("--db")
        .arg(&database)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_CACHE_HOME", &cache)
        .env("HOME", &home)
        .env("SIRIUS_VIDEO_FRAME_SOCKET", &frame_socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(daemon_log))
        .spawn()
        .expect("spawning sirius-video daemon");
    let mut daemon = DaemonGuard { child };
    // Connecting also performs system.hello. Wait for a daemon that is ready
    // to answer, not merely for the socket file to appear: Player::new can
    // still fail after binding when GStreamer's shmsink is unavailable.
    let mut client = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Ok(connection) = Client::connect(&socket) {
            client = Some(connection);
            break;
        }
        if let Ok(Some(_)) = daemon.child.try_wait() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let Some(client) = client else {
        eprintln!(
            "skipping live daemon test: sirius-video did not start (GStreamer/shmsink unavailable?)"
        );
        return;
    };

    let playlist: PlaylistGetResult = client
        .call(
            "playlist.create",
            &PlaylistCreateParams {
                name: "Live Queue".into(),
            },
        )
        .expect("creating a playlist through the daemon RPC");
    assert_eq!(playlist.name, "Live Queue");
    drop(client);

    let mut mcp = McpProcess::start(binary, &socket);
    let initialize = mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "live-test", "version": "0.0.1" }
        }
    }));
    assert_eq!(initialize["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(
        initialize["result"]["capabilities"]["tools"]["listChanged"],
        false
    );

    let listed = mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list"
    }));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().all(|tool| tool.get("outputSchema").is_none()));
    assert!(tools.iter().any(|tool| tool["name"] == "get_state"));

    let state = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "get_state", "arguments": {} }
    })));
    assert!(state["state"].is_string(), "{state}");
    assert!(state["devices"].is_array(), "{state}");
    assert!(state["pending_errors"].is_array(), "{state}");

    let playlists = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": { "name": "list_playlists", "arguments": {} }
    })));
    assert!(
        playlists["playlists"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == playlist.id && entry["name"] == "Live Queue"),
        "{playlists}"
    );

    let added = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "add_to_playlist",
            "arguments": {
                "id": playlist.id,
                "path": media.to_string_lossy()
            }
        }
    })));
    let items = added["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{added}");
    let entry_id = items[0]["entry_id"].as_i64().unwrap();
    assert_eq!(
        items[0]["path"].as_str().unwrap(),
        media.canonicalize().unwrap().to_string_lossy()
    );

    let fetched = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": { "name": "get_playlist", "arguments": { "id": playlist.id } }
    })));
    assert_eq!(fetched["items"][0]["entry_id"], entry_id);

    let info = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {
            "name": "get_media_info",
            "arguments": { "path": media.to_string_lossy() }
        }
    })));
    assert_eq!(
        info["uri"],
        format!("file://{}", media.canonicalize().unwrap().display())
    );

    let opened = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {
            "name": "open_media",
            "arguments": { "path": media.to_string_lossy() }
        }
    })));
    assert_eq!(opened["ok"], true);
    assert_eq!(opened["started"], false);
    assert_eq!(opened["uri"], info["uri"]);

    let after_open = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": { "name": "get_state", "arguments": {} }
    })));
    assert_eq!(
        after_open["current_path"].as_str().unwrap(),
        media.canonicalize().unwrap().to_string_lossy()
    );

    let played = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": { "name": "play_playlist", "arguments": { "id": playlist.id } }
    })));
    assert_eq!(played["ok"], true);
    assert_eq!(played["entry"]["entry_id"], entry_id);
    assert_eq!(played["queue_supported"], false);

    let removed = tool_json(&mcp.request(json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": {
            "name": "remove_from_playlist",
            "arguments": { "id": playlist.id, "entry_ids": [entry_id] }
        }
    })));
    assert!(removed["items"].as_array().unwrap().is_empty(), "{removed}");

    let shutdown: Value = client_shutdown(&socket);
    assert_eq!(shutdown["ok"], true);
}

fn client_shutdown(socket: &Path) -> Value {
    let client = Client::connect(socket).expect("reconnecting to the test daemon");
    client
        .call_value(
            "system.shutdown",
            serde_json::to_value(EmptyParams {}).unwrap(),
        )
        .expect("shutting down the test daemon")
}
