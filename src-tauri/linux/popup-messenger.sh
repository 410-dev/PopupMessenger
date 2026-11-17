#!/bin/sh
# Launcher installed by the .deb as /usr/bin/popup-messenger: runs the bundled AppImage.
APPIMAGE_FILE=/opt/popup-messenger/PopupMessenger.AppImage
# The AppImage runtime mounts itself with FUSE 2 (libfuse.so.2). Without it, extract
# to a temporary folder and run from there instead (slower start, same app).
if [ ! -e /dev/fuse ] || ! /sbin/ldconfig -p 2>/dev/null | grep -q 'libfuse\.so\.2'; then
  export APPIMAGE_EXTRACT_AND_RUN=1
fi
exec "$APPIMAGE_FILE" "$@"
