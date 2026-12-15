#!/bin/bash
set -euo pipefail
APP=pictor
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
APPDIR=$(mktemp -d)
chmod 755 "$APPDIR"
trap 'rm -rf "$APPDIR"' EXIT
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/lib/sirius-video" "$APPDIR/usr/lib/gstreamer-1.0" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/icons/hicolor/scalable/apps" "$APPDIR/usr/share/icons/hicolor/256x256/apps" "$APPDIR/usr/share/metainfo"
install -m755 "$TARGET/release/$APP" "$APPDIR/usr/bin/$APP"
install -m755 "$TARGET/release/sirius-video" "$APPDIR/usr/lib/sirius-video/sirius-video"
install -m644 "$ROOT/apps/$APP/packaging/org.siriusos.Pictor.desktop" "$APPDIR/usr/share/applications/org.siriusos.Pictor.desktop"
install -m644 "$ROOT/apps/$APP/packaging/org.siriusos.Pictor.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/org.siriusos.Pictor.svg"
install -m644 "$ROOT/apps/$APP/packaging/org.siriusos.Pictor.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/org.siriusos.Pictor.png"
install -m644 "$ROOT/apps/$APP/packaging/org.siriusos.Pictor.metainfo.xml" "$APPDIR/usr/share/metainfo/org.siriusos.Pictor.metainfo.xml"
cp "$APPDIR/usr/share/applications/org.siriusos.Pictor.desktop" "$APPDIR/org.siriusos.Pictor.desktop"
cp "$APPDIR/usr/share/icons/hicolor/scalable/apps/org.siriusos.Pictor.svg" "$APPDIR/org.siriusos.Pictor.svg"
cp "$APPDIR/usr/share/icons/hicolor/256x256/apps/org.siriusos.Pictor.png" "$APPDIR/org.siriusos.Pictor.png"
cp "$APPDIR/usr/share/icons/hicolor/256x256/apps/org.siriusos.Pictor.png" "$APPDIR/.DirIcon"
# Bundle the two GStreamer plugins that are not part of the core runtime:
# gtk4paintablesink and the intervideosink/intervideosrc bridge.
for plugin in libgstgtk4.so libgstshm.so libgstgdp.so; do
  found=$(find /usr/lib /usr/local/lib -name "$plugin" 2>/dev/null | head -1 || true)
  if [ -n "$found" ]; then
    install -m644 "$found" "$APPDIR/usr/lib/gstreamer-1.0/$plugin"
  fi
done
cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
SOCKET_DIR="${XDG_RUNTIME_DIR:-/tmp}"
SOCKET="$SOCKET_DIR/sirius-video.sock"
if [ -d "$HERE/usr/lib/gstreamer-1.0" ]; then
  export GST_PLUGIN_PATH="$HERE/usr/lib/gstreamer-1.0${GST_PLUGIN_PATH:+:$GST_PLUGIN_PATH}"
fi
if ! "$HERE/usr/lib/sirius-video/sirius-video" --ping --socket "$SOCKET" >/dev/null 2>&1; then
  "$HERE/usr/lib/sirius-video/sirius-video" --socket "$SOCKET" >/tmp/sirius-video-daemon.log 2>&1 &
  i=0
  while [ $i -lt 50 ]; do
    "$HERE/usr/lib/sirius-video/sirius-video" --ping --socket "$SOCKET" >/dev/null 2>&1 && break
    sleep 0.1
    i=$((i + 1))
  done
fi
export SIRIUS_VIDEO_SOCKET="$SOCKET"
exec "$HERE/usr/bin/pictor" "$@"
RUN
chmod +x "$APPDIR/AppRun"
chmod -R a+rX "$APPDIR"
TOOL="${APPIMAGETOOL:-}"
if [ -z "$TOOL" ] || [ ! -x "$TOOL" ]; then
  TOOL="$APPDIR/appimagetool"
  curl -fsSL -o "$TOOL" https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  chmod +x "$TOOL"
fi
mkdir -p "$ROOT/dist"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" -n -u "gh-releases-zsync|jonathonp3|sirius-os-video|latest|Pictor-*.AppImage.zsync" "$APPDIR" "$ROOT/dist/Pictor-$VERSION.AppImage"
IMAGE="$ROOT/dist/Pictor-$VERSION.AppImage"
if command -v zsyncmake >/dev/null 2>&1; then
  zsyncmake -u "gh-releases-zsync|jonathonp3|sirius-os-video|latest|Pictor-*.AppImage.zsync" -o "$IMAGE.zsync" "$IMAGE"
fi
