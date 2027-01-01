# Agent support

Sirius OS Video (Pictor) has a headless control path for agents. The
`sirius-video` daemon already owns playback, and `sirius-video --mcp` exposes a
stdio MCP server that talks to that daemon through its existing Unix-socket
JSON-RPC API. The daemon RPC protocol is unchanged; only the MCP bridge is new.

This first release is intentionally narrow. It can inspect and control
playback, select tracks and output devices, add or remove saved playlist
entries, and read the library. It cannot delete files, change settings through
a settings API, modify library roots, create or delete playlists, or send
arbitrary daemon RPCs.

## Requirements

- A running `sirius-video` daemon for tool calls. `tools/list` and the MCP
  handshake work while the daemon is closed, but every tool call returns a
  readable MCP `isError` result until a daemon is listening.
- The MCP server and the daemon run as the same user and use the same socket.
- GStreamer, the media codecs, and any audio/video output resources needed by
  the daemon. The MCP bridge itself handles `--mcp` before GStreamer starts, so
  it works without a display, but it cannot play media without the daemon's
  GStreamer stack.

The MCP server **never starts a daemon automatically**. Start one first, for
example:

```bash
sirius-video
```

or use a private socket for an isolated session:

```bash
sirius-video --socket /tmp/sirius-video.sock
```

Pictor's AppImage exposes this server directly:

```bash
/path/to/Pictor-<version>.AppImage --mcp
```

The AppImage wrapper starts the bundled daemon if it is not already running,
then replaces itself with the engine's MCP server. The engine's MCP mode itself
still never starts a daemon.

## MCP command and transport

Run the engine binary in MCP mode instead of starting a daemon:

```bash
sirius-video --mcp
```

The MCP process speaks newline-delimited JSON-RPC 2.0 over standard input and
standard output. Standard output is protocol only; diagnostics go to standard
error. It exits when standard input closes.

Use `--socket` to choose which daemon the bridge controls:

```bash
sirius-video --mcp --socket /tmp/sirius-video.sock
```

Without `--socket`, the bridge uses `SIRIUS_VIDEO_SOCKET`, then
`$XDG_RUNTIME_DIR/sirius-video.sock`, then `/tmp/sirius-video.sock`. The normal
daemon, `--version`, `--ping`, `--socket`, and `--db` behavior is unchanged.
`--version` still takes precedence if it is also present. The bridge does not
create a socket, database, or daemon.

Configure an MCP host to run the binary with the `--mcp` argument. A typical
stdio entry is:

```json
{
  "serverName": "sirius-video",
  "transport": "stdio",
  "command": "/absolute/path/to/sirius-video",
  "args": ["--mcp"]
}
```

Add `"--socket", "/tmp/sirius-video.sock"` to `args` when controlling a
non-default daemon. Tool names are normally namespaced by the host as
`mcp__sirius-video__<tool>` when that convention is used.

The bridge implements the classic MCP handshake:

- `initialize` echoes the requested `protocolVersion`, advertises the `tools`
  capability, and identifies the server as `sirius-video`.
- `tools/list` returns `{ "tools": [...] }` and does not require a daemon.
- `tools/call` returns MCP text content containing JSON. Failures return
  `isError: true` with a readable message.
- `server/discover` is answered promptly with JSON-RPC error `-32601`
  ("Method not found"), so clients such as DeepSeek Harness fall back to the
  classic handshake.
- Tool definitions do not include `outputSchema`.
- `ping` returns `{}`; notifications receive no response.

The bridge keeps one daemon connection for the lifetime of the MCP process and
reconnects on the next call after that connection closes. No daemon is started
while reconnecting.

## Tools

All successful tools return JSON in MCP text content. Arguments are validated
before the daemon is called, unknown arguments are rejected, and tools require
a running daemon. The daemon connection is not attempted for argument errors or
for `tools/list`.

| Tool | Arguments | Purpose |
| --- | --- | --- |
| `get_state` | none | Current media, playback state, position, duration, volume, tracks, devices, end-of-stream, and non-fatal state errors. |
| `open_media` | `path` or `uri` | Validate and load local media without starting playback. |
| `play` | none | Start or resume playback. |
| `pause` | none | Pause playback. |
| `stop` | none | Stop playback and clear the current media. |
| `seek` | `position_ms` | Seek to an absolute position in milliseconds (>= 0). |
| `set_volume` | `volume` | Set linear volume from `0.0` to `1.0`. |
| `get_media_info` | optional `path` or `uri` | Inspect a file, or the current media when no argument is given. |
| `select_audio_track` | `index` | Select an audio track (0-based, `-1` disables audio). |
| `select_subtitle_track` | `index` | Select a subtitle track (0-based, `-1` disables subtitles). |
| `list_audio_devices` | none | List GStreamer audio output devices. |
| `set_audio_device` | `index` | Select an audio output device from the current list. |
| `list_playlists` | none | List saved playlists with stable id, name, and item count. |
| `get_playlist` | `id` | Return a playlist with stable entry ids and local paths. |
| `add_to_playlist` | `id`, and `path` or `paths` | Validate local files and append them to a playlist. |
| `remove_from_playlist` | `id`, `entry_ids` | Remove playlist rows by stable entry id; never deletes files. |
| `play_playlist` | `id`, optional `entry_id` | Open and play one playlist entry (first by default). No queue is implied. |
| `list_library_roots` | none | Read-only library root list. |
| `list_library` | optional `path` | Read-only folder listing; defaults to the first root. |

### State and media inspection

`get_state` returns the daemon's `PlayerState` fields directly:

- `state` — `playing`, `paused`, `ready`, or `stopped`
- `uri` and `current_path` — current media URI and its local path, if any
- `position_ms` and `duration_ms`
- `volume` — linear value from `0.0` to `1.0`
- `audio_tracks`, `subtitle_tracks` — track objects with `index`, `label`,
  `language`, and `codec`
- `current_audio`, `current_subtitle` — selected track indexes (`-1` when
  disabled or unavailable)
- `eos` — end-of-stream flag
- `video_caps` — current video sink caps, if present
- `devices` — the same list returned by `list_audio_devices`
- `pending_errors` — non-fatal errors encountered while composing `get_state`

The daemon has no separate queue of playback errors: GStreamer bus errors are
not part of `PlayerState`. A failed state request or malformed daemon result
becomes an MCP `isError` result. `pending_errors` currently reports non-fatal
problems such as failing to enumerate audio devices; it does not mean playback
succeeded.

`get_media_info` calls the daemon's existing `media.info` RPC. It returns the
resolved `path` and `uri` plus an `info` object containing duration, codecs,
dimensions, bitrate, frame rate, sample rate, tracks, and tags. It discovers
files read-only and does not add them to the library or a playlist.

### Path and URI semantics

Media tools accept a local `path` or a `file://` `uri`:

- `path` may be absolute, relative to the MCP process's current directory, or
  start with `~/`. It may also be a `file://` URI.
- `uri` must be a `file://` URI.
- Remote schemes such as `http://`, `https://`, and `smb://` are rejected.
- The file must exist and be a regular file. Directories and missing paths are
  rejected with a readable error.
- Paths are canonicalized, then converted with GLib's `filename_to_uri`, which
  is the same conversion Pictor uses before calling the daemon. Spaces and
  other characters are percent-encoded in the returned URI.
- Symlinks are resolved by canonicalization, so the daemon sees the target
  path.
- No media extension filter is applied; the daemon's GStreamer stack decides
  whether a file can be played.

`open_media` uses the `player.open` RPC. It does not start playback. The
daemon's normal resume behavior still applies: opening a file can seek to a
saved resume position. Call `play` afterward.

Playlist files are stored as local paths, not URIs. `add_to_playlist` accepts
local paths or `file://` URIs, validates every file first, and sends absolute
canonical local paths to `playlist.add`. One invalid path rejects the whole
call before anything is changed. The daemon permits duplicate paths; this
release does not deduplicate them.

### Track and device ids

Track indexes are GStreamer's stream indexes reported by the daemon for the
current media. They are 0-based and are not stable across different files,
reloads, or media changes. Call `get_state` again after opening media before
selecting a track. `select_audio_track` and `select_subtitle_track` call
`player.select_audio` and `player.select_subtitle`; `-1` disables that kind of
track.

Audio device indexes are positions in the list returned by
`list_audio_devices` (and `get_state.devices`). They are not persistent ids and
can change when devices appear or disappear. `set_audio_device` changes the
daemon's runtime audio sink through `player.set_device`; it does not change a
saved preference and the daemon does not report which listed device is
currently active.

### Playlist and library ids

Playlist ids are stable SQLite ids assigned by the daemon's `playlist.create`
or `playlist.import` paths. Entry `entry_id` values are stable for the life of
a playlist row; `position` values are 0-based and can change when entries are
removed. `get_playlist` returns both. `remove_from_playlist` removes only rows
from the playlist and reorders positions; it never deletes a media file.

`play_playlist` is composed from existing `playlist.get`, `player.open`, and
`player.play` calls. It opens and starts either the specified `entry_id` or the
first entry. The daemon has no queue RPC; this does not enqueue the remaining
entries or advance to them automatically, and the result reports
`"queue_supported": false`. A missing or unplayable selected file returns an
error.

Library tools are read-only wrappers over `library.roots` and `library.list`.
`list_library` without `path` asks the daemon for its first root and fails if
none is configured. Adding/removing roots, scanning, deleting files, and other
library mutations are not exposed.

### Omitted APIs

- **Recents:** Pictor's recently played list is client state in the GTK app;
  the daemon has no recents RPC. Resume positions exist in the daemon but have
  no list API, so there is no recents tool.
- **Queue:** Pictor's playback queue is client state in the GTK app; the daemon
  has no queue RPC. `play_playlist` only opens one entry as described above.
- **Playlist creation/deletion/rename/import/export:** these are intentionally
  not exposed in this first release. Use the Pictor UI, then list and inspect
  the resulting stable playlist ids with these tools.
- **Settings and library roots:** no `settings.get`/`settings.set`,
  `library.add_root`, or `library.remove_root` tools.
- **Raw RPC:** there is no passthrough tool. Each tool maps to a specific
  existing daemon method and validates its own arguments.

## Playback behavior

Playback belongs to the daemon and depends on the daemon's GStreamer sink,
codecs, and display/audio resources. In particular:

- `open_media` validates and loads the file but leaves playback paused/ready.
- `play`, `pause`, and `stop` map to the daemon's existing player commands.
  `stop` clears the current media.
- `seek` uses an absolute `position_ms` value and the daemon's normal seek and
  resume handling.
- `set_volume` accepts a linear value from `0.0` to `1.0`. The daemon persists
  that value in its `volume` setting, so this is a persistent side effect, not
  just a per-call change.
- The daemon updates resume positions as part of its normal open, pause, stop,
  and seek handling. Agents cannot set resume positions directly.
- Media inspection and playback can fail when decoders, the GStreamer shared
  memory sink, an audio output device, or a display resource is unavailable.
  The daemon may accept a file and still report a `ready` or `stopped` state if
  its pipeline cannot play. Agents should call `get_state` after commands and
  treat an `isError` tool result as a daemon or validation failure.

Headless tests cover state, media inspection, opening, and playlist RPC
behavior with an isolated daemon and generated WAV media. Audio/video output
itself still needs a real GStreamer environment and may need a display or
speaker device.

## Safety

- No tool deletes a library file, playlist, or media file.
- No tool changes settings through a settings API, library roots, playlist
  names, export/import files, or other configuration. The one persistent
  settings side effect is `set_volume`, which uses the daemon's existing volume
  setting update.
- Playlist tools only add validated existing files to, or remove entries from,
  a saved playlist. They never write to media files or create files on disk
  beyond the daemon's normal database behavior.
- Paths and URIs are restricted to local regular files and `file://` URIs.
  Remote URIs and directories are rejected before any RPC.
- The MCP server never launches a daemon, a player, or a display. It connects
  only to the socket selected by `--socket`, `SIRIUS_VIDEO_SOCKET`, or the
  default socket.
- All tools run as the invoking user and are subject to the same Unix
  permissions as Pictor itself.
- Playback and playlist operations are mutating by nature. Read-only tools are
  `get_state`, `get_media_info`, `list_audio_devices`, `list_playlists`,
  `get_playlist`, `list_library_roots`, and `list_library`.
