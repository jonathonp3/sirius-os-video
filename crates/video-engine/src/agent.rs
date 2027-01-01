use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use gstreamer as gst;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sirius_video_client::{Client, ClientError, default_socket};
use sirius_video_protocol::*;

const JSON_RPC_VERSION: &str = "2.0";
const SERVER_NAME: &str = "sirius-video";
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

type ToolResult<T> = Result<T, String>;

struct McpSession {
    socket: Option<PathBuf>,
    client: Option<Client>,
}

impl McpSession {
    fn new(socket: Option<PathBuf>) -> Self {
        Self {
            socket,
            client: None,
        }
    }

    fn client(&mut self) -> ToolResult<&Client> {
        if self
            .client
            .as_ref()
            .is_some_and(|client| !client.is_connected())
        {
            self.client = None;
        }
        if self.client.is_none() {
            let path = self.socket.clone().unwrap_or_else(default_socket);
            let client = Client::connect(&path).map_err(|error| {
                format!(
                    "cannot connect to the sirius-video daemon at {}: {error}. Start the daemon first by running `sirius-video` (or launching Pictor) and make sure it is listening on that socket. The MCP server never starts a daemon automatically.",
                    path.display()
                )
            })?;
            self.client = Some(client);
        }
        Ok(self
            .client
            .as_ref()
            .expect("daemon client was just connected"))
    }

    fn forget_disconnected_client(&mut self) {
        if self
            .client
            .as_ref()
            .is_some_and(|client| !client.is_connected())
        {
            self.client = None;
        }
    }
}

pub fn run_mcp(socket: Option<PathBuf>) -> anyhow::Result<()> {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    let mut session = McpSession::new(socket);
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => {
                return Err(anyhow::anyhow!("mcp: could not read stdin: {error}"));
            }
        }
        if line.trim().is_empty() {
            continue;
        }
        let Some(response) = handle_mcp_line(&line, &mut session) else {
            continue;
        };
        if writeln!(output, "{response}").is_err() || output.flush().is_err() {
            break;
        }
    }
    Ok(())
}

fn handle_mcp_line(line: &str, session: &mut McpSession) -> Option<String> {
    let request: Value = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => {
            return Some(rpc_error(
                Value::Null,
                -32700,
                format!("parse error: {error}"),
            ));
        }
    };
    let id = request.get("id").cloned()?;
    let method = request.get("method").and_then(Value::as_str);
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        Some("initialize") => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION)
                .to_string();
            Ok(json!({
                "protocolVersion": protocol_version,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": "Controls the live Sirius OS Video (Pictor) playback daemon. Start the sirius-video daemon first; this MCP server never starts one. Tools read and control the running player and saved playlists. No library-file deletion, settings RPCs, playlist deletion, or raw RPC passthrough is exposed."
            }))
        }
        Some("ping") => Ok(json!({})),
        Some("server/discover") => Err((-32601, "Method not found".into())),
        Some("tools/list") => Ok(json!({ "tools": tool_definitions() })),
        Some("tools/call") => Ok(mcp_call_tool(session, &params)),
        Some(other) => Err((-32601, format!("unknown method `{other}`"))),
        None => Err((-32600, "missing method".into())),
    };
    Some(match result {
        Ok(result) => rpc_result(id, result),
        Err((code, message)) => rpc_error(id, code, message),
    })
}

fn rpc_result(id: Value, result: Value) -> String {
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": id,
        "result": result,
    })
    .to_string()
}

fn rpc_error(id: Value, code: i64, message: String) -> String {
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": id,
        "error": { "code": code, "message": message },
    })
    .to_string()
}

fn mcp_call_tool(session: &mut McpSession, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return tool_error("tools/call requires a tool `name`".into());
    };
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(arguments) if arguments.is_object() => arguments.clone(),
        Some(_) => return tool_error("tool arguments must be a JSON object".into()),
    };
    match call_tool(session, name, &arguments) {
        Ok(result) => tool_result(result),
        Err(message) => tool_error(message),
    }
}

fn tool_result(value: Value) -> Value {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
    })
}

fn tool_error(message: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true,
    })
}

fn call_tool(session: &mut McpSession, name: &str, arguments: &Value) -> ToolResult<Value> {
    let result = call_tool_inner(session, name, arguments);
    session.forget_disconnected_client();
    result
}

fn call_tool_inner(session: &mut McpSession, name: &str, arguments: &Value) -> ToolResult<Value> {
    match name {
        "get_state" => {
            ensure_only(arguments, &[])?;
            let client = session.client()?;
            tool_get_state(client)
        }
        "open_media" => {
            ensure_only(arguments, &["path", "uri"])?;
            let target = media_target_from_args(arguments)?;
            let client = session.client()?;
            let result: OkResult = rpc(
                client,
                "player.open",
                &OpenParams {
                    uri: target.uri.clone(),
                },
            )?;
            Ok(json!({
                "ok": result.ok,
                "path": target.path,
                "uri": target.uri,
                "started": false,
            }))
        }
        "play" => simple_player_command(session, arguments, "player.play"),
        "pause" => simple_player_command(session, arguments, "player.pause"),
        "stop" => simple_player_command(session, arguments, "player.stop"),
        "seek" => {
            ensure_only(arguments, &["position_ms"])?;
            let position_ms = required_i64(arguments, "position_ms", 0)?;
            let client = session.client()?;
            let result: OkResult = rpc(client, "player.seek", &SeekParams { position_ms })?;
            Ok(json!({ "ok": result.ok, "position_ms": position_ms }))
        }
        "set_volume" => {
            ensure_only(arguments, &["volume"])?;
            let volume = required_volume(arguments)?;
            let client = session.client()?;
            let result: OkResult = rpc(client, "player.volume", &VolumeParams { volume })?;
            Ok(json!({ "ok": result.ok, "volume": volume }))
        }
        "get_media_info" => {
            ensure_only(arguments, &["path", "uri"])?;
            let target = if arguments.get("path").is_some() || arguments.get("uri").is_some() {
                Some(media_target_from_args(arguments)?)
            } else {
                None
            };
            let client = session.client()?;
            let target = match target {
                Some(target) => target,
                None => {
                    let state: PlayerState = rpc(client, "player.state", &EmptyParams {})?;
                    let uri = state.uri.ok_or_else(|| {
                        "no media is loaded; pass `path` or `uri` to inspect a file".to_string()
                    })?;
                    normalize_media_target(&uri).map_err(|error| {
                        format!("current media URI cannot be inspected: {error}")
                    })?
                }
            };
            let info: MediaInfo = rpc(
                client,
                "media.info",
                &MediaInfoParams {
                    uri: target.uri.clone(),
                },
            )?;
            Ok(json!({
                "path": target.path,
                "uri": target.uri,
                "info": info,
            }))
        }
        "select_audio_track" => select_track(session, arguments, "player.select_audio"),
        "select_subtitle_track" => select_track(session, arguments, "player.select_subtitle"),
        "list_audio_devices" => {
            ensure_only(arguments, &[])?;
            let client = session.client()?;
            let result: PlayerDevicesResult = rpc(client, "player.devices", &EmptyParams {})?;
            Ok(json!({ "devices": result.devices }))
        }
        "set_audio_device" => {
            ensure_only(arguments, &["index"])?;
            let index = required_i64(arguments, "index", 0)?;
            let client = session.client()?;
            let result: OkResult = rpc(client, "player.set_device", &SetDeviceParams { index })?;
            Ok(json!({ "ok": result.ok, "index": index }))
        }
        "list_playlists" => {
            ensure_only(arguments, &[])?;
            let client = session.client()?;
            let result: PlaylistListResult = rpc(client, "playlist.list", &EmptyParams {})?;
            Ok(json!({ "playlists": result.playlists }))
        }
        "get_playlist" => {
            ensure_only(arguments, &["id"])?;
            let id = required_i64(arguments, "id", 0)?;
            let client = session.client()?;
            let result: PlaylistGetResult = rpc(client, "playlist.get", &PlaylistGetParams { id })?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        "add_to_playlist" => {
            ensure_only(arguments, &["id", "path", "paths"])?;
            let id = required_i64(arguments, "id", 0)?;
            let paths = playlist_paths_from_args(arguments)?;
            let client = session.client()?;
            let result: PlaylistGetResult =
                rpc(client, "playlist.add", &PlaylistAddParams { id, paths })?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        "remove_from_playlist" => {
            ensure_only(arguments, &["id", "entry_ids"])?;
            let id = required_i64(arguments, "id", 0)?;
            let entry_ids = required_integer_array(arguments, "entry_ids")?;
            let client = session.client()?;
            let result: PlaylistGetResult = rpc(
                client,
                "playlist.remove",
                &PlaylistRemoveParams { id, entry_ids },
            )?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        "play_playlist" => {
            ensure_only(arguments, &["id", "entry_id"])?;
            let id = required_i64(arguments, "id", 0)?;
            let entry_id = optional_i64(arguments, "entry_id", 0)?;
            let client = session.client()?;
            tool_play_playlist(client, id, entry_id)
        }
        "list_library_roots" => {
            ensure_only(arguments, &[])?;
            let client = session.client()?;
            let result: LibraryRootsResult = rpc(client, "library.roots", &EmptyParams {})?;
            Ok(json!({ "roots": result.roots }))
        }
        "list_library" => {
            ensure_only(arguments, &["path"])?;
            let path = match arguments.get("path") {
                Some(value) => {
                    let raw = value
                        .as_str()
                        .ok_or_else(|| "`path` must be a string".to_string())?;
                    Some(
                        resolve_local_path(raw, PathKind::Directory)?
                            .to_string_lossy()
                            .to_string(),
                    )
                }
                None => None,
            };
            let client = session.client()?;
            let result: DirectoryListResult =
                rpc(client, "library.list", &DirectoryListParams { path })?;
            Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
        }
        other => Err(format!("unknown tool `{other}`")),
    }
}

fn simple_player_command(
    session: &mut McpSession,
    arguments: &Value,
    method: &str,
) -> ToolResult<Value> {
    ensure_only(arguments, &[])?;
    let client = session.client()?;
    let result: OkResult = rpc(client, method, &EmptyParams {})?;
    Ok(json!({ "ok": result.ok }))
}

fn select_track(session: &mut McpSession, arguments: &Value, method: &str) -> ToolResult<Value> {
    ensure_only(arguments, &["index"])?;
    let index = required_i64(arguments, "index", -1)?;
    if i32::try_from(index).is_err() {
        return Err("`index` must fit in a 32-bit signed integer".into());
    }
    let client = session.client()?;
    let result: OkResult = rpc(client, method, &SelectTrackParams { index })?;
    Ok(json!({ "ok": result.ok, "index": index }))
}

fn tool_get_state(client: &Client) -> ToolResult<Value> {
    let state: PlayerState = rpc(client, "player.state", &EmptyParams {})?;
    let mut pending_errors = Vec::new();
    let devices = match client.call::<PlayerDevicesResult>("player.devices", &EmptyParams {}) {
        Ok(result) => result.devices,
        Err(error) => {
            pending_errors.push(format!(
                "could not list audio devices: {}",
                daemon_error(error)
            ));
            Vec::new()
        }
    };
    let mut value = serde_json::to_value(&state).map_err(|error| error.to_string())?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| "player.state did not return a JSON object".to_string())?;
    let current_path = state.uri.as_deref().and_then(|uri| {
        gst::glib::filename_from_uri(uri)
            .ok()
            .map(|(path, _)| path.to_string_lossy().to_string())
    });
    object.insert("current_path".into(), json!(current_path));
    object.insert("devices".into(), json!(devices));
    object.insert("pending_errors".into(), json!(pending_errors));
    Ok(value)
}

fn tool_play_playlist(client: &Client, id: i64, entry_id: Option<i64>) -> ToolResult<Value> {
    let playlist: PlaylistGetResult = rpc(client, "playlist.get", &PlaylistGetParams { id })?;
    let item = match entry_id {
        Some(entry_id) => playlist
            .items
            .iter()
            .find(|item| item.entry_id == entry_id)
            .ok_or_else(|| format!("playlist {id} has no entry with id {entry_id}"))?,
        None => playlist
            .items
            .first()
            .ok_or_else(|| format!("playlist {id} is empty"))?,
    };
    let target = normalize_media_target(&item.path)
        .map_err(|error| format!("playlist entry {} cannot be played: {error}", item.entry_id))?;
    let _: OkResult = rpc(
        client,
        "player.open",
        &OpenParams {
            uri: target.uri.clone(),
        },
    )?;
    let result: OkResult = rpc(client, "player.play", &EmptyParams {})?;
    Ok(json!({
        "ok": result.ok,
        "playlist": {
            "id": playlist.id,
            "name": playlist.name,
        },
        "entry": {
            "entry_id": item.entry_id,
            "position": item.position,
            "title": item.title,
            "path": target.path,
            "uri": target.uri,
        },
        "queue_supported": false,
        "note": "This opened and started one playlist entry. The daemon has no queue RPC, so later entries are not advanced automatically."
    }))
}

fn daemon_error(error: ClientError) -> String {
    match error {
        ClientError::Io(message) => format!("daemon I/O error: {message}"),
        ClientError::Protocol(message) => format!("daemon error: {message}"),
        ClientError::Closed => "daemon connection closed".into(),
        ClientError::Timeout => "daemon request timed out after 15 seconds".into(),
    }
}

fn rpc<T: DeserializeOwned>(
    client: &Client,
    method: &str,
    params: &impl Serialize,
) -> ToolResult<T> {
    client
        .call(method, params)
        .map_err(|error| format!("daemon request `{method}` failed: {}", daemon_error(error)))
}

fn ensure_only(arguments: &Value, allowed: &[&str]) -> ToolResult<()> {
    let Some(object) = arguments.as_object() else {
        return Err("tool arguments must be a JSON object".into());
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown argument `{key}` for this tool"));
        }
    }
    Ok(())
}

fn required_i64(arguments: &Value, key: &str, minimum: i64) -> ToolResult<i64> {
    let value = arguments
        .get(key)
        .ok_or_else(|| format!("missing required argument `{key}`"))?;
    let number = value
        .as_i64()
        .ok_or_else(|| format!("`{key}` must be an integer"))?;
    if number < minimum {
        return Err(format!("`{key}` must be at least {minimum}"));
    }
    Ok(number)
}

fn optional_i64(arguments: &Value, key: &str, minimum: i64) -> ToolResult<Option<i64>> {
    match arguments.get(key) {
        None => Ok(None),
        Some(_) => required_i64(arguments, key, minimum).map(Some),
    }
}

fn required_volume(arguments: &Value) -> ToolResult<f64> {
    let value = arguments
        .get("volume")
        .ok_or_else(|| "missing required argument `volume`".to_string())?;
    let volume = value
        .as_f64()
        .ok_or_else(|| "`volume` must be a number".to_string())?;
    if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
        return Err("`volume` must be between 0.0 and 1.0".into());
    }
    Ok(volume)
}

fn required_integer_array(arguments: &Value, key: &str) -> ToolResult<Vec<i64>> {
    let value = arguments
        .get(key)
        .ok_or_else(|| format!("missing required argument `{key}`"))?;
    let array = value
        .as_array()
        .ok_or_else(|| format!("`{key}` must be an array of integers"))?;
    if array.is_empty() {
        return Err(format!("`{key}` must contain at least one integer"));
    }
    let mut numbers = Vec::with_capacity(array.len());
    for item in array {
        let number = item
            .as_i64()
            .ok_or_else(|| format!("`{key}` must contain only integers"))?;
        if number < 0 {
            return Err(format!("`{key}` values must be non-negative"));
        }
        numbers.push(number);
    }
    Ok(numbers)
}

fn playlist_paths_from_args(arguments: &Value) -> ToolResult<Vec<String>> {
    let path = arguments.get("path");
    let paths = arguments.get("paths");
    let raw: Vec<&str> = match (path, paths) {
        (Some(_), Some(_)) => {
            return Err("provide either `path` or `paths`, not both".into());
        }
        (Some(value), None) => vec![
            value
                .as_str()
                .ok_or_else(|| "`path` must be a string".to_string())?,
        ],
        (None, Some(value)) => {
            let array = value
                .as_array()
                .ok_or_else(|| "`paths` must be an array of strings".to_string())?;
            if array.is_empty() {
                return Err("`paths` must contain at least one path".into());
            }
            let mut values = Vec::with_capacity(array.len());
            for item in array {
                values.push(
                    item.as_str()
                        .ok_or_else(|| "`paths` must contain only strings".to_string())?,
                );
            }
            values
        }
        (None, None) => return Err("provide a local `path` or a `paths` array".into()),
    };
    let mut normalized = Vec::with_capacity(raw.len());
    for value in raw {
        let target = normalize_media_target(value)?;
        normalized.push(target.path);
    }
    Ok(normalized)
}

fn media_target_from_args(arguments: &Value) -> ToolResult<MediaTarget> {
    let path = arguments.get("path");
    let uri = arguments.get("uri");
    match (path, uri) {
        (Some(_), Some(_)) => Err("provide either `path` or `uri`, not both".into()),
        (Some(value), None) => {
            let value = value
                .as_str()
                .ok_or_else(|| "`path` must be a string".to_string())?;
            normalize_media_target(value)
        }
        (None, Some(value)) => {
            let value = value
                .as_str()
                .ok_or_else(|| "`uri` must be a string".to_string())?;
            if !is_file_uri(value) {
                return Err("`uri` must be a file:// URI; use `path` for a local path".into());
            }
            normalize_media_target(value)
        }
        (None, None) => Err("provide a local `path` or a file:// `uri`".into()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MediaTarget {
    path: String,
    uri: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathKind {
    File,
    Directory,
}

fn normalize_media_target(input: &str) -> ToolResult<MediaTarget> {
    let path = resolve_local_path(input, PathKind::File)?;
    let uri = gst::glib::filename_to_uri(&path, None)
        .map_err(|error| format!("cannot convert `{}` to a file URI: {error}", path.display()))?;
    Ok(MediaTarget {
        path: path.to_string_lossy().to_string(),
        uri: uri.to_string(),
    })
}

fn resolve_local_path(input: &str, kind: PathKind) -> ToolResult<PathBuf> {
    if input.trim().is_empty() {
        return Err("path or URI is empty".into());
    }
    let raw_path = if is_file_uri(input) {
        let scheme = &input[..5];
        let normalized = if scheme == "file:" {
            input.to_string()
        } else {
            format!("file:{}", &input[5..])
        };
        let (path, _) = gst::glib::filename_from_uri(&normalized)
            .map_err(|_| format!("invalid file URI `{input}`"))?;
        path
    } else if Path::new(input).exists() {
        expand_tilde(input)?
    } else if input.contains("://") {
        return Err(format!(
            "only local files and file:// URIs are supported; `{input}` is not local"
        ));
    } else {
        expand_tilde(input)?
    };
    let absolute = if raw_path.is_absolute() {
        raw_path
    } else {
        std::env::current_dir()
            .map_err(|error| format!("cannot determine the current directory: {error}"))?
            .join(raw_path)
    };
    let canonical = std::fs::canonicalize(&absolute).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("local file not found: `{input}`")
        } else {
            format!("cannot resolve local path `{input}`: {error}")
        }
    })?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|error| format!("cannot inspect `{}`: {error}", canonical.display()))?;
    match kind {
        PathKind::File if !metadata.is_file() => {
            return Err(format!("not a file: `{input}`"));
        }
        PathKind::Directory if !metadata.is_dir() => {
            return Err(format!("not a folder: `{input}`"));
        }
        _ => {}
    }
    Ok(canonical)
}

fn expand_tilde(input: &str) -> ToolResult<PathBuf> {
    if input == "~" || input.starts_with("~/") {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| "cannot expand `~` because HOME is not set".to_string())?;
        let mut path = PathBuf::from(home);
        if let Some(rest) = input.strip_prefix("~/") {
            path.push(rest);
        }
        return Ok(path);
    }
    Ok(PathBuf::from(input))
}

fn is_file_uri(input: &str) -> bool {
    input
        .as_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"file:"))
}

fn tool_definitions() -> Vec<Value> {
    vec![
        definition(
            "get_state",
            "Read live daemon state: current media path/URI, playback state, position, duration, volume, audio/subtitle tracks, audio devices, end-of-stream, and non-fatal errors encountered while composing the state. Requires a running daemon.",
            json!({}),
            &[],
        ),
        definition(
            "open_media",
            "Open a local media file in the running daemon without starting playback. Accepts a local `path` (absolute, relative, or `~`) or a file:// `uri`; the file is validated, canonicalized, and converted to the file URI the daemon expects. Call `play` to begin playback.",
            json!({
                "path": { "type": "string", "description": "Local file path or file:// URI." },
                "uri": { "type": "string", "description": "file:// URI of an existing local file." }
            }),
            &[],
        ),
        definition(
            "play",
            "Start or resume playback in the running daemon.",
            json!({}),
            &[],
        ),
        definition(
            "pause",
            "Pause playback in the running daemon.",
            json!({}),
            &[],
        ),
        definition(
            "stop",
            "Stop playback and clear the current media in the daemon.",
            json!({}),
            &[],
        ),
        definition(
            "seek",
            "Seek to an absolute position. `position_ms` is an integer number of milliseconds from the start (>= 0).",
            json!({
                "position_ms": { "type": "integer", "minimum": 0, "description": "Milliseconds from the start of the media." }
            }),
            &["position_ms"],
        ),
        definition(
            "set_volume",
            "Set playback volume. `volume` is a number from 0.0 to 1.0 (not a percentage).",
            json!({
                "volume": { "type": "number", "minimum": 0.0, "maximum": 1.0, "description": "Linear volume from 0.0 (silent) to 1.0 (full)." }
            }),
            &["volume"],
        ),
        definition(
            "get_media_info",
            "Inspect media with the daemon's GStreamer discoverer. Pass a local `path` or file:// `uri`, or omit both to inspect the currently loaded media. Returns duration, codecs, dimensions, bitrate, tracks, and tags.",
            json!({
                "path": { "type": "string", "description": "Optional local file path or file:// URI." },
                "uri": { "type": "string", "description": "Optional file:// URI of an existing local file." }
            }),
            &[],
        ),
        definition(
            "select_audio_track",
            "Select an audio track by the daemon `index` reported in get_state (0-based; -1 disables audio).",
            json!({
                "index": { "type": "integer", "minimum": -1, "description": "Audio track index from get_state, or -1 to disable." }
            }),
            &["index"],
        ),
        definition(
            "select_subtitle_track",
            "Select a subtitle track by the daemon `index` reported in get_state (0-based; -1 disables subtitles).",
            json!({
                "index": { "type": "integer", "minimum": -1, "description": "Subtitle track index from get_state, or -1 to disable." }
            }),
            &["index"],
        ),
        definition(
            "list_audio_devices",
            "List audio output devices known to GStreamer in the running daemon.",
            json!({}),
            &[],
        ),
        definition(
            "set_audio_device",
            "Select an audio output device by `index` from list_audio_devices. Does not change saved preferences.",
            json!({
                "index": { "type": "integer", "minimum": 0, "description": "Device index from list_audio_devices." }
            }),
            &["index"],
        ),
        definition(
            "list_playlists",
            "List saved playlists with their stable id, name, and item count.",
            json!({}),
            &[],
        ),
        definition(
            "get_playlist",
            "Get a saved playlist by stable `id`, including entries with stable `entry_id`, position, path, title, and duration.",
            json!({
                "id": { "type": "integer", "minimum": 0, "description": "Playlist id from list_playlists." }
            }),
            &["id"],
        ),
        definition(
            "add_to_playlist",
            "Add existing local files to a saved playlist. Provide `id` and either `path` or `paths`; local paths or file:// URIs are validated and normalized to absolute local paths. Returns the updated playlist with stable ids; files are never created or removed.",
            json!({
                "id": { "type": "integer", "minimum": 0, "description": "Playlist id from list_playlists." },
                "path": { "type": "string", "description": "One local file path or file:// URI." },
                "paths": { "type": "array", "items": { "type": "string" }, "description": "Local file paths or file:// URIs." }
            }),
            &["id"],
        ),
        definition(
            "remove_from_playlist",
            "Remove playlist entries by stable `entry_id`. Removes playlist rows only; media files are never deleted. Returns the updated playlist.",
            json!({
                "id": { "type": "integer", "minimum": 0, "description": "Playlist id from list_playlists." },
                "entry_ids": { "type": "array", "items": { "type": "integer", "minimum": 0 }, "description": "Entry ids from get_playlist." }
            }),
            &["id", "entry_ids"],
        ),
        definition(
            "play_playlist",
            "Open and play one entry of a playlist using existing player RPCs. Uses the first entry unless `entry_id` is given. The daemon has no queue RPC, so this does not enqueue or auto-advance later entries.",
            json!({
                "id": { "type": "integer", "minimum": 0, "description": "Playlist id from list_playlists." },
                "entry_id": { "type": "integer", "minimum": 0, "description": "Optional entry id from get_playlist; defaults to the first entry." }
            }),
            &["id"],
        ),
        definition(
            "list_library_roots",
            "List read-only library roots configured in the daemon.",
            json!({}),
            &[],
        ),
        definition(
            "list_library",
            "List a library folder read-only. Without `path`, uses the first library root. Returns entries with path, name, is_dir, is_media, and size.",
            json!({
                "path": { "type": "string", "description": "Optional local folder path or file:// URI." }
            }),
            &[],
        ),
    ]
}

fn definition(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    use super::*;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "sv-agent-{}-{}-{}",
                std::process::id(),
                label,
                id
            ));
            let _ = fs::remove_dir_all(&path);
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

    fn media_file(directory: &TempDir, name: &str) -> PathBuf {
        let path = directory.path().join(name);
        fs::write(&path, b"test media").unwrap();
        path
    }

    fn audio_track() -> TrackInfo {
        TrackInfo {
            index: 0,
            label: "English · AAC · 2 ch".into(),
            language: Some("en".into()),
            codec: Some("AAC".into()),
        }
    }

    fn start_fake_daemon(
        socket: &Path,
        responses: HashMap<String, Value>,
    ) -> thread::JoinHandle<Vec<(String, Value)>> {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let reader = BufReader::new(stream);
            let expected = responses.len();
            let mut served = 0;
            let mut seen = Vec::new();
            for line in reader.lines() {
                let line = line.unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                let method = request["method"].as_str().unwrap().to_string();
                let id = request["id"].clone();
                seen.push((method.clone(), request["params"].clone()));
                let response = if method == "system.hello" {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "engine": "fake", "version": "test", "protocol": 1 }
                    })
                } else {
                    served += 1;
                    let result = responses
                        .get(&method)
                        .cloned()
                        .unwrap_or_else(|| panic!("unexpected daemon method `{method}`"));
                    if let Some(message) = result.get("__rpc_error").and_then(Value::as_str) {
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32000, "message": message }
                        })
                    } else {
                        json!({ "jsonrpc": "2.0", "id": id, "result": result })
                    }
                };
                writeln!(writer, "{}", response).unwrap();
                writer.flush().unwrap();
                if served == expected {
                    break;
                }
            }
            seen
        })
    }

    fn mcp_response(line: &str, session: &mut McpSession) -> Value {
        let response = handle_mcp_line(line, session).expect("expected a JSON-RPC response");
        serde_json::from_str(&response).unwrap()
    }

    #[test]
    fn normalizes_local_paths_and_file_uris() {
        let directory = TempDir::new("uri");
        let file = media_file(&directory, "clip one.mp3");
        let target = normalize_media_target(file.to_str().unwrap()).unwrap();
        assert_eq!(
            target.path,
            fs::canonicalize(&file).unwrap().to_string_lossy()
        );
        assert!(target.uri.starts_with("file://"), "{}", target.uri);
        assert!(target.uri.contains("%20"), "{}", target.uri);

        let roundtrip = normalize_media_target(&target.uri).unwrap();
        assert_eq!(roundtrip, target);

        let from_path_uri = media_target_from_args(&json!({ "path": target.uri })).unwrap();
        assert_eq!(from_path_uri, target);
    }

    #[test]
    fn rejects_missing_directories_and_remote_uris() {
        let directory = TempDir::new("reject");
        let file = media_file(&directory, "track.mp3");
        let missing = directory.path().join("missing.mp4");

        let error = normalize_media_target(missing.to_str().unwrap()).unwrap_err();
        assert!(error.contains("not found"), "{error}");

        let error = normalize_media_target(directory.path().to_str().unwrap()).unwrap_err();
        assert!(error.contains("not a file"), "{error}");

        let error = normalize_media_target("https://example.com/clip.mp4").unwrap_err();
        assert!(error.contains("only local"), "{error}");

        let resolved =
            resolve_local_path(directory.path().to_str().unwrap(), PathKind::Directory).unwrap();
        assert_eq!(resolved, fs::canonicalize(directory.path()).unwrap());

        let error = resolve_local_path(file.to_str().unwrap(), PathKind::Directory).unwrap_err();
        assert!(error.contains("not a folder"), "{error}");
    }

    #[test]
    fn validates_tool_arguments_before_connecting() {
        let directory = TempDir::new("args");
        let socket = directory.path().join("none.sock");
        let mut session = McpSession::new(Some(socket));
        let missing = directory.path().join("missing.mp4");

        let error = call_tool(&mut session, "seek", &json!({ "position_ms": "12" })).unwrap_err();
        assert!(
            error.contains("`position_ms` must be an integer"),
            "{error}"
        );

        let error = call_tool(&mut session, "seek", &json!({ "position_ms": -1 })).unwrap_err();
        assert!(error.contains("at least 0"), "{error}");

        let error = call_tool(&mut session, "set_volume", &json!({ "volume": 1.5 })).unwrap_err();
        assert!(error.contains("between 0.0 and 1.0"), "{error}");

        let error =
            call_tool(&mut session, "set_volume", &json!({ "volume": "loud" })).unwrap_err();
        assert!(error.contains("must be a number"), "{error}");

        let error =
            call_tool(&mut session, "get_state", &json!({ "unexpected": true })).unwrap_err();
        assert!(error.contains("unknown argument `unexpected`"), "{error}");

        let error = call_tool(
            &mut session,
            "open_media",
            &json!({ "path": "/tmp/a", "uri": "file:///tmp/a" }),
        )
        .unwrap_err();
        assert!(error.contains("either `path` or `uri`"), "{error}");

        let error = call_tool(
            &mut session,
            "open_media",
            &json!({ "path": missing.to_str().unwrap() }),
        )
        .unwrap_err();
        assert!(error.contains("not found"), "{error}");

        let error = call_tool(
            &mut session,
            "add_to_playlist",
            &json!({ "id": 1, "paths": [missing.to_str().unwrap()] }),
        )
        .unwrap_err();
        assert!(error.contains("not found"), "{error}");

        let error = call_tool(&mut session, "get_playlist", &json!({ "id": "1" })).unwrap_err();
        assert!(error.contains("`id` must be an integer"), "{error}");

        let error = call_tool(
            &mut session,
            "remove_from_playlist",
            &json!({ "id": 1, "entry_ids": [] }),
        )
        .unwrap_err();
        assert!(error.contains("at least one integer"), "{error}");

        let error = call_tool(&mut session, "drop_everything", &json!({})).unwrap_err();
        assert!(error.contains("unknown tool `drop_everything`"), "{error}");

        assert!(session.client.is_none());
    }

    #[test]
    fn maps_media_arguments_and_playlist_paths() {
        let directory = TempDir::new("map");
        let first = media_file(&directory, "one.mp3");
        let second = media_file(&directory, "two.flac");
        let second_target = normalize_media_target(second.to_str().unwrap()).unwrap();

        let arguments = json!({
            "id": 3,
            "paths": [first.to_str().unwrap(), second_target.uri]
        });
        let paths = playlist_paths_from_args(&arguments).unwrap();
        assert_eq!(
            paths,
            vec![
                fs::canonicalize(&first)
                    .unwrap()
                    .to_string_lossy()
                    .to_string(),
                fs::canonicalize(&second)
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            ]
        );

        let error = media_target_from_args(&json!({
            "uri": "https://example.com/clip.mp4"
        }))
        .unwrap_err();
        assert!(error.contains("must be a file:// URI"), "{error}");

        let error = media_target_from_args(&json!({ "path": "/tmp/a", "uri": "file:///tmp/a" }))
            .unwrap_err();
        assert!(error.contains("either `path` or `uri`"), "{error}");
    }

    #[test]
    fn mcp_initialize_echoes_protocol_and_advertises_tools() {
        let directory = TempDir::new("init");
        let mut session = McpSession::new(Some(directory.path().join("none.sock")));
        let response = mcp_response(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"0.0.1"}}}"#,
            &mut session,
        );
        assert_eq!(response["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(
            response["result"]["capabilities"]["tools"]["listChanged"],
            false
        );
        assert_eq!(response["result"]["serverInfo"]["name"], "sirius-video");
        assert_eq!(
            response["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert!(session.client.is_none());
    }

    #[test]
    fn mcp_rejects_server_discover_with_method_not_found() {
        let directory = TempDir::new("discover");
        let mut session = McpSession::new(Some(directory.path().join("none.sock")));
        let response = mcp_response(
            r#"{"jsonrpc":"2.0","id":"probe-1","method":"server/discover","params":{}}"#,
            &mut session,
        );
        assert_eq!(response["error"]["code"], -32601);
        assert_eq!(response["error"]["message"], "Method not found");
        assert_eq!(response["id"], "probe-1");
    }

    #[test]
    fn mcp_lists_tools_without_schema_or_daemon() {
        let directory = TempDir::new("list");
        let mut session = McpSession::new(Some(directory.path().join("none.sock")));
        let response = mcp_response(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            &mut session,
        );
        let tools = response["result"]["tools"].as_array().unwrap();
        let expected = [
            "get_state",
            "open_media",
            "play",
            "pause",
            "stop",
            "seek",
            "set_volume",
            "get_media_info",
            "select_audio_track",
            "select_subtitle_track",
            "list_audio_devices",
            "set_audio_device",
            "list_playlists",
            "get_playlist",
            "add_to_playlist",
            "remove_from_playlist",
            "play_playlist",
            "list_library_roots",
            "list_library",
        ];
        assert_eq!(tools.len(), expected.len());
        for name in expected {
            assert!(
                tools.iter().any(|tool| tool["name"].as_str() == Some(name)),
                "missing tool {name}"
            );
        }
        for tool in tools {
            assert!(tool.get("outputSchema").is_none());
            assert_eq!(tool["inputSchema"]["type"], "object");
        }
        assert!(session.client.is_none());
    }

    #[test]
    fn mcp_tool_call_reports_unreachable_daemon_and_validates_first() {
        let directory = TempDir::new("unreachable");
        let socket = directory.path().join("none.sock");
        let mut session = McpSession::new(Some(socket.clone()));

        let response = mcp_response(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_state","arguments":{}}}"#,
            &mut session,
        );
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("cannot connect to the sirius-video daemon"),
            "{text}"
        );
        assert!(text.contains("never starts a daemon"), "{text}");
        assert!(!socket.exists());

        let response = mcp_response(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"seek","arguments":{"position_ms":"soon"}}}"#,
            &mut session,
        );
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("`position_ms` must be an integer"), "{text}");
        assert!(!text.contains("cannot connect"), "{text}");
        assert!(session.client.is_none());

        let response = mcp_response(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"missing_tool","arguments":{}}}"#,
            &mut session,
        );
        assert_eq!(response["result"]["isError"], true);
        assert!(
            response["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("unknown tool")
        );
    }

    #[test]
    fn mcp_handles_ping_notifications_and_bad_methods() {
        let directory = TempDir::new("rpc");
        let mut session = McpSession::new(Some(directory.path().join("none.sock")));
        let ping = mcp_response(r#"{"jsonrpc":"2.0","id":6,"method":"ping"}"#, &mut session);
        assert_eq!(ping["result"], json!({}));

        assert!(
            handle_mcp_line(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                &mut session
            )
            .is_none()
        );

        let response = mcp_response(
            r#"{"jsonrpc":"2.0","id":7,"method":"resources/list"}"#,
            &mut session,
        );
        assert_eq!(response["error"]["code"], -32601);

        let response = handle_mcp_line("{not json", &mut session).unwrap();
        let response: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(response["error"]["code"], -32700);
    }

    #[test]
    fn get_state_merges_player_state_and_devices() {
        let directory = TempDir::new("state");
        let socket = directory.path().join("state.sock");
        let state = PlayerState {
            state: "paused".into(),
            uri: Some("file:///tmp/movie.mp4".into()),
            position_ms: 1200,
            duration_ms: 60_000,
            volume: 0.5,
            audio_tracks: vec![audio_track()],
            subtitle_tracks: vec![],
            current_audio: 0,
            current_subtitle: -1,
            eos: false,
            video_caps: Some("video/x-raw".into()),
        };
        let mut responses = HashMap::new();
        responses.insert("player.state".into(), serde_json::to_value(&state).unwrap());
        responses.insert(
            "player.devices".into(),
            json!({ "devices": [
                { "index": 0, "name": "Built-in Audio", "is_default": true }
            ] }),
        );
        let handle = start_fake_daemon(&socket, responses);
        let mut session = McpSession::new(Some(socket));
        let value = call_tool(&mut session, "get_state", &json!({})).unwrap();
        assert_eq!(value["state"], "paused");
        assert_eq!(value["uri"], "file:///tmp/movie.mp4");
        assert_eq!(value["current_path"], "/tmp/movie.mp4");
        assert_eq!(value["position_ms"], 1200);
        assert_eq!(value["volume"], 0.5);
        assert_eq!(value["audio_tracks"][0]["language"], "en");
        assert_eq!(value["current_subtitle"], -1);
        assert_eq!(value["devices"][0]["name"], "Built-in Audio");
        assert_eq!(value["pending_errors"], json!([]));
        drop(session);

        let seen = handle.join().unwrap();
        let methods: Vec<&str> = seen.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(methods, ["system.hello", "player.state", "player.devices"]);
    }

    #[test]
    fn get_state_surfaces_non_fatal_device_errors() {
        let directory = TempDir::new("state-error");
        let socket = directory.path().join("state-error.sock");
        let state = PlayerState {
            state: "ready".into(),
            uri: None,
            position_ms: 0,
            duration_ms: 0,
            volume: 0.8,
            audio_tracks: vec![],
            subtitle_tracks: vec![],
            current_audio: -1,
            current_subtitle: -1,
            eos: false,
            video_caps: None,
        };
        let mut responses = HashMap::new();
        responses.insert("player.state".into(), serde_json::to_value(&state).unwrap());
        responses.insert(
            "player.devices".into(),
            json!({ "__rpc_error": "no audio device monitor" }),
        );
        let handle = start_fake_daemon(&socket, responses);
        let mut session = McpSession::new(Some(socket));
        let value = call_tool(&mut session, "get_state", &json!({})).unwrap();
        assert_eq!(value["devices"], json!([]));
        let errors = value["pending_errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        let error = errors[0].as_str().unwrap();
        assert!(error.contains("could not list audio devices"), "{error}");
        assert!(error.contains("no audio device monitor"), "{error}");
        drop(session);
        let seen = handle.join().unwrap();
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn open_media_sends_the_normalized_file_uri() {
        let directory = TempDir::new("open");
        let media = media_file(&directory, "clip one.mp4");
        let target = normalize_media_target(media.to_str().unwrap()).unwrap();
        let socket = directory.path().join("open.sock");
        let mut responses = HashMap::new();
        responses.insert("player.open".into(), json!({ "ok": true }));
        let handle = start_fake_daemon(&socket, responses);
        let mut session = McpSession::new(Some(socket));
        let value = call_tool(
            &mut session,
            "open_media",
            &json!({ "path": media.to_str().unwrap() }),
        )
        .unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["uri"], target.uri);
        assert_eq!(value["path"], target.path);
        assert_eq!(value["started"], false);
        drop(session);

        let seen = handle.join().unwrap();
        assert_eq!(seen[1].0, "player.open");
        assert_eq!(seen[1].1["uri"], target.uri);
    }

    #[test]
    fn forwards_seek_volume_and_track_selection() {
        let directory = TempDir::new("commands");
        let socket = directory.path().join("commands.sock");
        let mut responses = HashMap::new();
        for method in [
            "player.seek",
            "player.volume",
            "player.select_audio",
            "player.select_subtitle",
        ] {
            responses.insert(method.into(), json!({ "ok": true }));
        }
        let handle = start_fake_daemon(&socket, responses);
        let mut session = McpSession::new(Some(socket));
        let value = call_tool(&mut session, "seek", &json!({ "position_ms": 1500 })).unwrap();
        assert_eq!(value["ok"], true);
        let value = call_tool(&mut session, "set_volume", &json!({ "volume": 0.25 })).unwrap();
        assert_eq!(value["ok"], true);
        let value = call_tool(&mut session, "select_audio_track", &json!({ "index": 1 })).unwrap();
        assert_eq!(value["ok"], true);
        let value = call_tool(
            &mut session,
            "select_subtitle_track",
            &json!({ "index": -1 }),
        )
        .unwrap();
        assert_eq!(value["ok"], true);
        drop(session);

        let seen = handle.join().unwrap();
        let methods: Vec<&str> = seen.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(
            methods,
            [
                "system.hello",
                "player.seek",
                "player.volume",
                "player.select_audio",
                "player.select_subtitle"
            ]
        );
        assert_eq!(seen[1].1["position_ms"], 1500);
        assert_eq!(seen[2].1["volume"], 0.25);
        assert_eq!(seen[3].1["index"], 1);
        assert_eq!(seen[4].1["index"], -1);
    }

    #[test]
    fn add_to_playlist_uses_canonical_paths_and_stable_ids() {
        let directory = TempDir::new("playlist-add");
        let first = media_file(&directory, "one.mp3");
        let second = media_file(&directory, "two.flac");
        let first_path = fs::canonicalize(&first)
            .unwrap()
            .to_string_lossy()
            .to_string();
        let second_path = fs::canonicalize(&second)
            .unwrap()
            .to_string_lossy()
            .to_string();
        let second_target = normalize_media_target(second.to_str().unwrap()).unwrap();
        let socket = directory.path().join("playlist.sock");
        let updated = PlaylistGetResult {
            id: 4,
            name: "Queue".into(),
            items: vec![
                PlaylistItem {
                    entry_id: 10,
                    position: 0,
                    path: first_path.clone(),
                    title: "one.mp3".into(),
                    duration_ms: 0,
                },
                PlaylistItem {
                    entry_id: 11,
                    position: 1,
                    path: second_path.clone(),
                    title: "two.flac".into(),
                    duration_ms: 0,
                },
            ],
        };
        let mut responses = HashMap::new();
        responses.insert(
            "playlist.add".into(),
            serde_json::to_value(&updated).unwrap(),
        );
        let handle = start_fake_daemon(&socket, responses);
        let mut session = McpSession::new(Some(socket));
        let value = call_tool(
            &mut session,
            "add_to_playlist",
            &json!({
                "id": 4,
                "paths": [first.to_str().unwrap(), second_target.uri]
            }),
        )
        .unwrap();
        assert_eq!(value["id"], 4);
        assert_eq!(value["items"][0]["entry_id"], 10);
        assert_eq!(value["items"][1]["entry_id"], 11);
        assert_eq!(value["items"][1]["position"], 1);
        drop(session);

        let seen = handle.join().unwrap();
        assert_eq!(seen[1].0, "playlist.add");
        assert_eq!(seen[1].1["id"], 4);
        assert_eq!(seen[1].1["paths"], json!([first_path, second_path]));
    }

    #[test]
    fn play_playlist_opens_and_starts_the_first_entry() {
        let directory = TempDir::new("play-playlist");
        let media = media_file(&directory, "track one.mp3");
        let target = normalize_media_target(media.to_str().unwrap()).unwrap();
        let socket = directory.path().join("play.sock");
        let playlist = PlaylistGetResult {
            id: 7,
            name: "Queue".into(),
            items: vec![PlaylistItem {
                entry_id: 11,
                position: 0,
                path: target.path.clone(),
                title: "Track".into(),
                duration_ms: 1000,
            }],
        };
        let mut responses = HashMap::new();
        responses.insert(
            "playlist.get".into(),
            serde_json::to_value(&playlist).unwrap(),
        );
        responses.insert("player.open".into(), json!({ "ok": true }));
        responses.insert("player.play".into(), json!({ "ok": true }));
        let handle = start_fake_daemon(&socket, responses);
        let mut session = McpSession::new(Some(socket));
        let value = call_tool(&mut session, "play_playlist", &json!({ "id": 7 })).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["playlist"]["id"], 7);
        assert_eq!(value["entry"]["entry_id"], 11);
        assert_eq!(value["entry"]["uri"], target.uri);
        assert_eq!(value["queue_supported"], false);
        drop(session);

        let seen = handle.join().unwrap();
        let methods: Vec<&str> = seen.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(
            methods,
            ["system.hello", "playlist.get", "player.open", "player.play"]
        );
        assert_eq!(seen[2].1["uri"], target.uri);
    }
}
