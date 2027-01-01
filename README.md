# Sirius OS Video — Pictor

A local video player built on the same architecture as Sirius OS Audio.

- **Pictor** — GTK4 + libadwaita client
- **sirius-video** — headless Rust playback daemon
- **sirius-video-protocol** — shared JSON-RPC types
- **sirius-video-client** — shared Rust client
- **sirius-media** — shared media, M3U8, and tag library from the sibling `sirius-os-media` checkout

Playback is owned by the daemon. Video frames are sent to the client over
GStreamer's `intervideosink` / `intervideosrc` bridge, so the GTK client only
renders the frames and provides controls. The engine stays UI-independent.

The shared `sirius-media` crate lives in a sibling checkout:

```text
sirius-os-media/
sirius-os-video/
```

Keep both repositories cloned side by side. The AppImage workflow checks out
both automatically.

**Download:** [Pictor 0.8.23 AppImage](https://github.com/jonathonp3/sirius-os-video/releases/download/latest/Pictor-0.8.23.AppImage) · [Latest release](https://github.com/jonathonp3/sirius-os-video/releases/tag/latest)

## Stage 2

Implemented:

- Engine daemon over Unix-socket JSON-RPC
- Headless MCP stdio bridge (`sirius-video --mcp`) for agent control
- Persistent SQLite library roots, playlists and settings
- Directory browser with folder roots and media filtering
- Playlist create/rename/delete/import/export/add/remove/reorder in the engine
- Right-click add selected files to a playlist
- Ctrl/Shift-click and Shift+Arrow multi-selection
- Open local media files and folders
- Automatic Sweet and Space-dark libadwaita color overlays matched to GNOME’s GTK theme and light/dark mode
- Play, pause, stop, seek, volume
- Audio and subtitle stream selection
- Apple Lossless (ALAC) audio playback and codec reporting
- Audio-device picker
- Media information: video/audio codec, resolution, duration, bitrate
- GTK Pictor window with embedded `gtk4paintablesink` video surface
- GNOME-style icon header and main menu, icon transport controls, Adwaita Preferences and Library windows, and a native About window
- Fullscreen, About, keyboard transport shortcuts and window-size persistence
- Compact window mode: minimum window is 482×320 with icon header controls and horizontally scrollable lower control rows
- Volume persistence
- Display queue and single-source timing for smooth HEVC/VP9 playback
- Display pipeline reset when switching media, preventing stale frames
- Audio/subtitle labels with language, codec and channel count
- Debounced seek handling with display reconnect
- Last-used file/folder directory remembered across launches
- Playlist show/hide toggle in the header
- Save and clear the current playlist from the playlist header, with M3U8 export and Open in Library in the overflow menu
- Playlist rows show album, genre, and year alongside the track title
- Album art scales responsively and stays compact on wide windows
- Shared media, M3U8, and tag code via the `sirius-os-media` sibling crate
- Header Play/Pause button and windowed startup using the saved window size
- Inhibits idle screen blanking and suspend while media is playing
- F10/H, the Hide panels button, or double-clicking the video toggles all panels; hidden panels stay hidden until explicitly toggled
- Launching Pictor again presents the existing window instead of opening a hidden duplicate
- Correct audio/video clock sync in the in-process player
- Audio/subtitle stream labels refresh from real stream metadata
- Desktop MIME associations for common video/audio containers
- Adwaita preferences window for volume, output device, resume behavior, window size, default-player setup and update checks
- Resume positions with automatic resume and a visible resume status
- Tray icon with Show, Hide to tray, and Quit; closing the main window keeps music playing in the tray, with an optional Close window to tray setting for other media
- Album art from embedded tags, folder cover images, or an optional online art-only lookup, cached locally
- Right-click Properties & Tags editor in the music playlist and library for title, artist, album, album artist, track/disc number, year, and genre
- Opening new files while audio is playing appends to the current playlist instead of replacing it; playlist rows play in place
- MPRIS media keys and now-playing metadata
- Command-line file handling and Open With support for file managers
- In-app update check and restart prompt
- Tools menu with codec and metadata-tag details for the current file, plus a codec-support view for installed GStreamer decoders with Fedora Workstation and Silverblue install help
- Video decoding mode (Auto / Prefer hardware / Software only) with immediate switching, active-decoder reporting in Tools and automatic runtime fallback to software on a hardware-decoder error
- Playlist reorder with Up/Down buttons, multi-remove and search/filter
- Recently played list, folder refresh, delete confirmation and a visible queue indicator
- Audio, subtitle, output, speed, subtitle delay, chapter and external subtitle
  controls grouped in a header Playback menu
- Auto-load matching sidecar subtitles, with font-size, outline and background controls
- Seek preview shows the target time and chapter while scrubbing
- Chapter markers with previous/next navigation and a chapter picker

Still to do:

- Hardware decode verification across other GPU vendors
- Clean-machine GStreamer and packaging checks
- GNOME default-player verification
- Longer-duration playback stability beyond the tested 3-minute sample
- See [docs/TODO.md](docs/TODO.md) for the current backlog

## Theme integration

Pictor follows GNOME's GTK theme and light/dark color scheme and includes
bundled libadwaita overlays for the Sweet family and Space-dark. Selecting one
of those themes with the Quick Theme Switcher extension—or changing
`gtk-theme` or `color-scheme` another way—updates the open window without a
restart. There is no per-app switch to enable.

Themes without a bundled overlay use their own libadwaita CSS when present,
otherwise libadwaita's default colors. Per-user overrides live at
`~/.local/share/themes/<gtk-theme>/libadwaita/{light,dark}.css`.

See [App theme integration](https://github.com/jonathonp3/sirius-os-themes/blob/main/docs/app-theme-integration.md)
for the switch flow, bundled variants, and resolution order.

## AppImage

Gearlever is the supported way to install and update Pictor. See
[docs/gearlever-releases.md](docs/gearlever-releases.md) for the release
contract and update procedure.

The About window resolves its icon through the icon theme rather than the
desktop entry's `Icon=` path; see [docs/about-icon.md](docs/about-icon.md) if
it shows a missing-image placeholder after a GNOME/libadwaita change.

The Pictor AppImage is built by GitHub Actions and published on the `latest` release:

```text
Pictor-0.8.23.AppImage
Pictor-0.8.23.AppImage.zsync
Pictor-0.8.23.AppImage.sha256
```

For manual testing, download the AppImage, verify its checksum, make it
executable and run it:

```bash
chmod +x Pictor-0.8.23.AppImage
./Pictor-0.8.23.AppImage
```

The AppImage uses the host GStreamer plugin stack. The host needs the GTK4 paintablesink plugin, the GStreamer `shm` and `gdp` elements from plugins-bad, the usual runtime codecs, and GTK4/libadwaita libraries. Matching the plugin version to the host runtime avoids cross-version video negotiation errors.

The AppImage is built in GitHub Actions inside a Fedora 45 container with
Fedora's Rust, GTK4/libadwaita, and GStreamer development packages. The runtime
libraries and plugins still come from the host Fedora system; the build
container only ensures the compiled binary matches that stack.

## COPR RPM

Pictor is also available as the `sirius-os-video` RPM from the Sirius COPR
project:

```bash
sudo dnf copr enable jonathonp3/sirius-os
sudo dnf install sirius-os-video
```

The RPM pulls in the required GTK4, libadwaita, and GStreamer runtime
packages. The GStreamer `-devel` packages are build-time only and are not
installed into the base image.

## Codec installation help (Fedora)

The in-app **Tools → Codec support** dialog detects Fedora Silverblue/Atomic
and shows the matching copyable commands. Copy each step into a terminal and
run it in order. The required package set is:

```text
gstreamer1-plugins-base
gstreamer1-plugins-good
gstreamer1-plugins-bad-free
gstreamer1-plugin-gtk4
gstreamer1-plugin-libav
gstreamer1-plugin-dav1d
gstreamer1-plugin-openh264
gstreamer1-plugins-ugly
```

`gstreamer1-plugins-ugly` comes from RPM Fusion Free.

### Fedora Workstation

Step 1 — Enable RPM Fusion Free (skip if already enabled):

```bash
sudo dnf install \
  "https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm"
```

Step 2 — Install codec packages:

```bash
sudo dnf install \
  gstreamer1-plugins-base \
  gstreamer1-plugins-good \
  gstreamer1-plugins-bad-free \
  gstreamer1-plugin-gtk4 \
  gstreamer1-plugin-libav \
  gstreamer1-plugin-dav1d \
  gstreamer1-plugin-openh264 \
  gstreamer1-plugins-ugly
```

### Fedora Silverblue / Fedora Atomic

Step 1 — Enable RPM Fusion Free (skip if already enabled):

```bash
sudo rpm-ostree install \
  "https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm"
systemctl reboot
```

Step 2 — Install codec packages:

```bash
sudo rpm-ostree install \
  gstreamer1-plugins-base \
  gstreamer1-plugins-good \
  gstreamer1-plugins-bad-free \
  gstreamer1-plugin-gtk4 \
  gstreamer1-plugin-libav \
  gstreamer1-plugin-dav1d \
  gstreamer1-plugin-openh264 \
  gstreamer1-plugins-ugly
systemctl reboot
```

After install, restart Pictor. Reopen **Tools → Codec support** and confirm the
decoder rows show elements such as `avdec_h264`, `avdec_h265`, `dav1ddec`, or
`vah265dec` instead of `Missing`. Pictor uses hardware decoders when the GPU
exposes them.

### Hardware acceleration (AMD/Intel)

Hardware decoding is optional. Pictor uses it when the GPU driver and
GStreamer expose hardware decoders, and falls back to software decoding
otherwise.

- `mesa-va-drivers-freeworld` — VA-API drivers for AMD/Intel GPUs, including
  codec support omitted from Fedora's default Mesa build
- `mesa-vulkan-drivers-freeworld` — full Vulkan drivers for AMD/Intel GPUs,
  used by Vulkan-based rendering and video paths; not a codec by itself
- `gstreamer1-plugins-bad-free` — on GStreamer 1.28+, provides the VA-API
  plugin and current decoder names such as `vah264dec`, `vah265dec`,
  `vavp9dec`, and `vaav1dec`; older Fedora releases may use
  `gstreamer1-vaapi` for legacy `vaapi*dec` elements

AMD and Intel GPUs use the VA-API path above. NVIDIA GPUs use the
driver-provided NVDEC path instead of these Mesa packages.

Fedora Workstation:

```bash
sudo dnf install \
  mesa-va-drivers-freeworld \
  mesa-vulkan-drivers-freeworld
```

Fedora Silverblue / Fedora Atomic:

```bash
sudo rpm-ostree install \
  mesa-va-drivers-freeworld \
  mesa-vulkan-drivers-freeworld
systemctl reboot
```

Hardware decoder availability depends on the GPU, kernel driver, and installed
GStreamer plugins. The Mesa freeworld packages come from RPM Fusion Free.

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

## Agent support

The `sirius-video` daemon can be controlled headlessly through an MCP stdio
server:

```bash
./target/release/sirius-video --mcp
```

Start the daemon first; `--mcp` never starts one. The bridge speaks
newline-delimited JSON-RPC 2.0, lists tools while the daemon is closed, and
returns readable MCP errors when no daemon is reachable. Use
`--mcp --socket /tmp/sirius-video.sock` or `SIRIUS_VIDEO_SOCKET` to target a
non-default daemon. Tools cover player state, opening local media, playback
transport, seeking, volume, track and audio-device selection, media inspection,
playlists, and read-only library listing. No library-file deletion, settings RPCs,
playlist deletion, or raw RPC passthrough is exposed.

The Pictor AppImage exposes the same server through its wrapper:

```bash
/path/to/Pictor-<version>.AppImage --mcp
```

The wrapper starts the bundled daemon first if needed, then runs the MCP
server. The engine's `--mcp` mode itself never starts a daemon.

See [docs/AGENT.md](docs/AGENT.md) for the MCP command, daemon requirement,
tool list, path/URI and id semantics, playback behavior, and safety notes.

## Next

1. Hardware decode selection and codec-matrix verification
2. Audio-only, long-playback and seek-edge testing
3. Clean-machine GStreamer packaging verification
