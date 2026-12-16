# Pictor / Sirius OS Video backlog

Updated 2026-12-16. This is the running list of unfinished work and follow-ups.

## Playback

- [x] Verify HEVC/VP9 playback on VP9 and 4K 10-bit x265 via the published AppImage.
- [ ] Test VA-API hardware decode selection versus software decode; keep a software fallback.
- [ ] Test audio-only files and audio-only playlists.
- [x] Debounce drag seeks and reconnect the display stream after seeking.
- [x] Seek the engine before reconnecting the display so drag-seek does not freeze the daemon.
- [ ] Add seek preview/grace handling and verify long seek sequences.
- [ ] Add playback speed controls.
- [ ] Add subtitle delay controls.
- [ ] Add external subtitle loading.
- [x] Audio/subtitle labels include language, codec and channel count.
- [x] Verify local playback clock sync over a long run.
- [ ] Add chapters/next/previous marker support (TOC is currently dropped at the GDP boundary).
- [ ] Resume prompt and visible resume indicator.

## Library and playlists

- [x] Persistent library roots and directory browsing.
- [x] Persistent playlist create/import/export and right-click add/remove.
- [x] Next/Previous playlist controls and end-of-stream auto-advance.
- [ ] Playlist rename UI polish and delete confirmation.
- [ ] Reorder playlist items with drag-and-drop or Up/Down buttons.
- [ ] Remove multiple selected items at once.
- [ ] Playlist search/filter.
- [ ] Recently played list.
- [ ] Refresh a library folder after files are added externally.
- [x] Clicking a playlist row loads the queue and switches playback (verify visually).
- [ ] Add a visible current queue/playlist indicator in the main window.
- [x] Add a header toggle to show/hide the main playlist.
- [x] F10/H, Hide panels button, or video double-click toggles all panels; hidden panels stay hidden until toggled.
- [x] Activating Pictor while open presents the existing window.

## Settings and desktop integration

- [x] Remember the last file/folder directory across launches.
- [ ] Settings dialog for volume, resume behavior, window size and output device.
- [ ] Window-size persistence is implemented; verify across multi-monitor/scale changes.
- [ ] Add a tray icon with Show/Hide/Quit.
- [ ] Add MPRIS media keys and now-playing metadata.
- [x] Add desktop file MIME associations (verify in GNOME Files).
- [ ] Verify Pictor appears in the GNOME app grid after Gearlever integration.
- [ ] Add an in-app update/restart prompt to make clear that a running AppImage is still the old version.
- [ ] Add file-manager Open With and default-player support.
- [ ] Single-instance enforcement and activation.

## AppImage and packaging

- [x] AppImage build script, CI workflow, zsync and sha256 artifacts.
- [x] Verified extraction and playback from the published AppImage.
- [x] AppImage uses the host GStreamer plugin stack.
- [ ] Document required host packages for Fedora, Ubuntu/Debian and Arch.
- [ ] Test on a clean machine without GStreamer plugins.
- [ ] Consider bundling a matching GStreamer runtime if AppImage portability is required.
- [ ] Add a release checklist and version source checks.
- [ ] Verify AppImage AppRun shuts down the daemon after all windows close.

## Codec compatibility matrix

Test before calling playback complete:

- [ ] H.264 1080p and 4K
- [ ] H.265/HEVC 8-bit, 10-bit, 1080p and 4K
- [ ] VP9 1080p and 4K
- [ ] AV1
- [ ] MKV with chapters, multiple audio tracks and subtitles
- [ ] MP4, WebM, AVI and TS containers
- [ ] Audio-only media
- [ ] Long-playback stability and seek near end-of-stream

## Engineering

- [x] Move UI playback into the Pictor process on the local GTK4 sink.
- [ ] Refactor the GStreamer player behind a `PlaybackBackend` trait.
- [ ] Add integration tests for protocol playlist and library operations.
- [ ] Add EOS and auto-advance tests.
- [ ] Add CI playback smoke tests with generated media.
- [ ] Review main-window and Library-window widget lifetimes and callback ownership.
- [ ] Reduce synchronous RPC calls from the GTK main thread.
