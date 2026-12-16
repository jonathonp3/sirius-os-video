# Sirius OS Video — Pictor

A local video player built on the same architecture as Sirius OS Audio.

- **Pictor** — GTK4 + libadwaita client
- **sirius-video** — headless Rust playback daemon
- **sirius-video-protocol** — shared JSON-RPC types
- **sirius-video-client** — shared Rust client

Playback is owned by the daemon. Video frames are sent to the client over
GStreamer's `intervideosink` / `intervideosrc` bridge, so the GTK client only
renders the frames and provides controls. The engine stays UI-independent.

## Stage 2

Implemented:

- Engine daemon over Unix-socket JSON-RPC
- Persistent SQLite library roots, playlists and settings
- Directory browser with folder roots and media filtering
- Playlist create/rename/delete/import/export/add/remove/reorder in the engine
- Right-click add selected files to a playlist
- Ctrl/Shift-click and Shift+Arrow multi-selection
- Open local media files and folders
- Play, pause, stop, seek, volume
- Audio and subtitle stream selection
- Audio-device picker
- Media information: video/audio codec, resolution, duration, bitrate
- Resume positions stored per media path
- GTK Pictor window with embedded `gtk4paintablesink` video surface
- Fullscreen, About, keyboard transport shortcuts and window-size persistence
- Volume persistence
- Display queue and single-source timing for smooth HEVC/VP9 playback
- Display pipeline reset when switching media, preventing stale frames
- Audio/subtitle labels with language, codec and channel count
- Debounced seek handling with display reconnect
- Last-used file/folder directory remembered across launches
- Playlist show/hide toggle in the header
- Header Play/Pause button and fullscreen-by-default startup
- F10/H, the Hide panels button, or double-clicking the video toggles all panels; hidden panels stay hidden until explicitly toggled
- Launching Pictor again presents the existing window instead of opening a hidden duplicate
- Correct audio/video clock sync in the in-process player
- Audio/subtitle stream labels refresh from real stream metadata
- Desktop MIME associations for common video/audio containers

Still to do:

- Settings dialog and window-size persistence
- Full playlist remove/reorder UI in the Library window
- Subtitle language labels and external subtitle files
- Tray integration and MPRIS
- Playback speed, subtitle delay and search
- File-manager Open With integration and GNOME menu verification
- See [docs/TODO.md](docs/TODO.md) for the current backlog

## AppImage

The first Pictor AppImage is built by GitHub Actions and published on the `latest` release:

```text
Pictor-0.4.9.AppImage
Pictor-0.4.9.AppImage.zsync
Pictor-0.4.9.AppImage.sha256
```

Download the AppImage, verify its checksum, make it executable and run it:

```bash
chmod +x Pictor-0.4.9.AppImage
./Pictor-0.4.9.AppImage
```

The AppImage uses the host GStreamer plugin stack. The host needs the GTK4 paintablesink plugin, the GStreamer `shm` and `gdp` elements from plugins-bad, the usual runtime codecs, and GTK4/libadwaita libraries. Matching the plugin version to the host runtime avoids cross-version video negotiation errors.

## Build dependencies (Fedora)

```bash
sudo dnf install gstreamer1-devel gstreamer1-plugins-base-devel \
  gstreamer1-plugins-bad-free gstreamer1-plugins-good \
  gstreamer1-plugin-gtk4 gtk4-devel libadwaita-devel
```

The `gstreamer1-plugin-gtk4` package provides `gtk4paintablesink` used by the in-process player. GStreamer codec plugins are still required for the formats you play.

## Build

```bash
cargo build --release -p pictor -p sirius-video-engine
```

## Run

Start the daemon:

```bash
./target/release/sirius-video
```

Start the client in another terminal:

```bash
./target/release/pictor
```

Use a custom socket:

```bash
./target/release/sirius-video --socket /tmp/sirius-video.sock
SIRIUS_VIDEO_SOCKET=/tmp/sirius-video.sock ./target/release/pictor
```

The default socket is:

```text
$XDG_RUNTIME_DIR/sirius-video.sock
```

## Next

1. Persistent playlist save/rename and directory browser
2. Audio-device picker and full stream labels
3. Settings/About
4. Resume position, fullscreen, MPRIS and tray
5. AppImage release pipeline
