#!/bin/sh
# Install Clos for the current user (~/.local), or elsewhere: PREFIX=/usr/local
# The app runs it too, to update itself. To remove what this puts in place:
# "Uninstall" in the app's settings, or clos --uninstall.
set -eu
cd "$(dirname "$0")"
prefix=${PREFIX:-$HOME/.local}
mkdir -p "$prefix/bin" "$prefix/share"
cp -R share/. "$prefix/share/"
# beside the program, then in its place: it is the old one or the new one,
# whatever stops this
new=$prefix/bin/.clos.new
install -m755 clos "$new"
sync "$new" 2>/dev/null || sync
mv -f "$new" "$prefix/bin/clos"
# clos:// invite links open the app
if command -v update-desktop-database >/dev/null; then
  update-desktop-database "$prefix/share/applications" || true
fi
if command -v xdg-mime >/dev/null; then
  xdg-mime default app.clos.Clos.desktop x-scheme-handler/clos || true
fi
echo "Clos installed in $prefix/bin"
