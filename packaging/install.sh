#!/bin/sh
# Install Hearth for the current user (~/.local), or elsewhere: PREFIX=/usr/local
set -eu
cd "$(dirname "$0")"
prefix=${PREFIX:-$HOME/.local}
install -Dm755 hearth "$prefix/bin/hearth"
mkdir -p "$prefix/share"
cp -R share/. "$prefix/share/"
# hearth:// invite links open the app
if command -v update-desktop-database >/dev/null; then
  update-desktop-database "$prefix/share/applications" || true
fi
if command -v xdg-mime >/dev/null; then
  xdg-mime default app.hearth.Hearth.desktop x-scheme-handler/hearth || true
fi
echo "Hearth installed in $prefix/bin"
