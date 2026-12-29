#!/bin/sh
set -eu

DAEMON=/usr/libexec/sirius-video/sirius-video
SOCKET_DIR="${XDG_RUNTIME_DIR:-/tmp}"
SOCKET="$SOCKET_DIR/sirius-video.sock"

if ! "$DAEMON" --ping --socket "$SOCKET" >/dev/null 2>&1; then
  "$DAEMON" --socket "$SOCKET" \
    >"$SOCKET_DIR/sirius-video-daemon.log" 2>&1 &
  i=0
  while [ "$i" -lt 50 ]; do
    if "$DAEMON" --ping --socket "$SOCKET" >/dev/null 2>&1; then
      break
    fi
    sleep 0.1
    i=$((i + 1))
  done
fi

export SIRIUS_VIDEO_SOCKET="$SOCKET"
exec /usr/libexec/sirius-video/pictor "$@"
