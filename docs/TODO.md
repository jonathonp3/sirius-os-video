# Pictor / Sirius OS Video backlog

Updated 2026-12-22. This is the running list of unfinished work and follow-ups.

## Playback

- [x] Verify HEVC/VP9 playback on VP9 and 4K 10-bit x265 via the published AppImage.
- [x] Add hardware/software decoder selection with Auto fallback and active-decoder reporting; verified VA-API vs software for H.264 and H.265.
- [x] Add runtime hardware-decoder failure fallback; verified with a controlled hardware-source error.
- [ ] Verify hardware decode across other GPU vendors.
- [x] Test audio-only files and audio-only playlists.
- [x] Add Apple Lossless (ALAC) audio playback support.
- [x] Debounce drag seeks and reconnect the display stream after seeking.
- [x] Seek the engine before reconnecting the display so drag-seek does not freeze the daemon.
- [x] Add seek preview/grace handling for the target time and chapter while scrubbing.
- [x] Verify long seek sequences and near-end-of-stream behavior (180-second sample).
- [x] Add subtitle appearance controls (font size, outline, background) and matching sidecar auto-loading.
- [x] Add playback speed controls.
- [x] Add subtitle delay controls.
- [x] Add external subtitle loading.
- [x] Audio/subtitle labels include language, codec and channel count.
- [x] Verify local playback clock sync over a long run.
- [x] Add chapters/next/previous marker support (TOC is currently dropped at the GDP boundary).
- [x] Resume playback with a visible resume status.

## Library and playlists

- [x] Persistent library roots and directory browsing.
- [x] Persistent playlist create/import/export and right-click add/remove.
- [x] Next/Previous playlist controls and end-of-stream auto-advance.
- [x] Playlist rename UI polish and delete confirmation.
- [x] Reorder playlist items with drag-and-drop or Up/Down buttons.
- [x] Remove multiple selected items at once.
- [x] Playlist search/filter.
- [x] Recently played list.
- [x] Refresh a library folder after files are added externally.
- [x] Clicking a playlist row loads the queue and switches playback (verify visually).
- [x] Add a visible current queue/playlist indicator in the main window.
- [x] Add a Tools menu for current-file codec/tag details and installed codec support.
- [x] Add a header toggle to show/hide the main playlist.
- [x] F10/H, Hide panels button, or video double-click toggles all panels; hidden panels stay hidden until toggled.
- [x] Activating Pictor while open presents the existing window.
- [x] Show album art from embedded tags and folder images, with optional online art-only download and caching.
- [x] Add playlist Property & Tags editing, update stored playlist titles, and keep music playing in the tray when the window closes.
- [x] Append newly opened files to the current playlist without interrupting playback, and make main-playlist rows play in place.
- [x] Save and clear the current playlist from the playlist header, with M3U8 export and Open in Library in an overflow menu.
- [x] Move shared tag, media detection, and M3U8 code to `sirius-os-media`, and make album art responsive with a compact maximum size.

## Settings and desktop integration

- [x] Remember the last file/folder directory across launches.
- [x] Settings dialog for volume, resume behavior, window size and output device.
- [x] Window-size persistence with a Remember window size setting.
- [x] Tray icon with Show/Hide/Quit; window close keeps music playing in the tray, with an optional close-to-tray setting for other media.
- [x] Add MPRIS media keys and now-playing metadata.
- [x] Add desktop file MIME associations (verify in GNOME Files).
- [ ] Verify Pictor appears in the GNOME app grid after Gearlever integration.
- [x] Add an in-app update check and restart prompt.
- [x] Add file-manager Open With and default-player support.
- [x] Single-instance enforcement and activation.

## AppImage and packaging

- [x] AppImage build script, CI workflow, zsync and sha256 artifacts.
- [x] Verified extraction and playback from the published AppImage.
- [x] AppImage uses the host GStreamer plugin stack.
- [ ] Document required host packages for Fedora, Ubuntu/Debian and Arch.
- [ ] Test on a clean machine without GStreamer plugins.
- [ ] Consider bundling a matching GStreamer runtime if AppImage portability is required.
- [ ] Add a release checklist and version source checks.
- [x] Verify AppImage AppRun shuts down the daemon after all windows close.

## Codec compatibility matrix

Test before calling playback complete:

- [x] H.264 1080p and 4K
- [x] H.265/HEVC 8-bit, 10-bit, 1080p and 4K
- [x] VP9 1080p and 4K
- [x] AV1
- [x] MKV with chapters, multiple audio tracks and subtitles
- [x] MP4, WebM, AVI and TS containers
- [x] Audio-only media
- [x] Long-playback stability and seek near-end-of-stream (180-second sample)

## Engineering

- [x] Move UI playback into the Pictor process on the local GTK4 sink.
- [ ] Refactor the GStreamer player behind a `PlaybackBackend` trait.
- [ ] Add integration tests for protocol playlist and library operations.
- [ ] Add EOS and auto-advance tests.
- [ ] Add CI playback smoke tests with generated media.
- [ ] Review main-window and Library-window widget lifetimes and callback ownership.
- [ ] Reduce synchronous RPC calls from the GTK main thread.
