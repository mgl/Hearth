#!/usr/bin/env bash
# Package release binaries (cargo build --release) for one platform:
#   scripts/package-desktop.sh <version> <platform> <out-dir>
# platform: linux-x86_64 | windows-x86_64 | macos-arm64
# Writes to <out-dir>:
#   hearth-<version>-<platform>.tar.gz|.zip        the desktop app
#     Linux: binary, .desktop entry and icons (install.sh puts them in ~/.local)
#     macOS: Hearth.app (ad-hoc signed; not notarized)
#     Windows: hearth.exe
#   hearth-relay-<version>-<platform>.tar.gz|.zip  hearth-server and hearth-web
set -euo pipefail
cd "$(dirname "$0")/.."
version=${1:?usage: package-desktop.sh <version> <platform> <out-dir>}
platform=${2:?usage: package-desktop.sh <version> <platform> <out-dir>}
out=${3:?usage: package-desktop.sh <version> <platform> <out-dir>}
bin=target/release
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
docs=(LICENSE README.md)
for f in "${docs[@]}"; do [[ -f $f ]] || { echo "missing $f" >&2; exit 1; }; done

tgz() { # <dir-in-work> <archive>
  tar -C "$work" --owner=0 --group=0 -czf "$out/$2" "$1"
}
zipdir() { # <dir-in-work> <archive>
  if command -v 7z >/dev/null; then
    (cd "$work" && 7z a -tzip -mx=9 -bso0 "$out/$2" "$1")
  else
    (cd "$work" && zip -qr9 "$out/$2" "$1")
  fi
}

app=hearth-$version-$platform
relay=hearth-relay-$version-$platform
mkdir -p "$work/$app" "$work/$relay"
cp "${docs[@]}" "$work/$app/"
cp "${docs[@]}" "$work/$relay/"

case $platform in
  linux-*)
    cp "$bin/hearth" "$work/$app/"
    mkdir -p "$work/$app/share/applications" "$work/$app/share/icons/hicolor/scalable/apps" \
      "$work/$app/share/icons/hicolor/1024x1024/apps"
    cp crates/app/icons/hearth.svg "$work/$app/share/icons/hicolor/scalable/apps/app.hearth.Hearth.svg"
    cp crates/app/icons/hearth.png "$work/$app/share/icons/hicolor/1024x1024/apps/app.hearth.Hearth.png"
    cat > "$work/$app/share/applications/app.hearth.Hearth.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Hearth
GenericName=Encrypted chat and voice
Comment=End-to-end encrypted chat and voice calls, no account needed
Exec=hearth %u
Icon=app.hearth.Hearth
Terminal=false
Categories=Network;InstantMessaging;Chat;Telephony;
Keywords=chat;voice;call;encrypted;
StartupWMClass=app.hearth.Hearth
MimeType=x-scheme-handler/hearth;
DESKTOP
    cat > "$work/$app/install.sh" <<'INSTALL'
#!/bin/sh
# Install Hearth for the current user (~/.local), or elsewhere: PREFIX=/usr/local
set -eu
cd "$(dirname "$0")"
prefix=${PREFIX:-$HOME/.local}
install -Dm755 hearth "$prefix/bin/hearth"
install -Dm644 share/applications/app.hearth.Hearth.desktop "$prefix/share/applications/app.hearth.Hearth.desktop"
install -Dm644 share/icons/hicolor/scalable/apps/app.hearth.Hearth.svg "$prefix/share/icons/hicolor/scalable/apps/app.hearth.Hearth.svg"
install -Dm644 share/icons/hicolor/1024x1024/apps/app.hearth.Hearth.png "$prefix/share/icons/hicolor/1024x1024/apps/app.hearth.Hearth.png"
# hearth:// invite links open the app
if command -v update-desktop-database >/dev/null; then
  update-desktop-database "$prefix/share/applications" || true
fi
if command -v xdg-mime >/dev/null; then
  xdg-mime default app.hearth.Hearth.desktop x-scheme-handler/hearth || true
fi
echo "Hearth installed in $prefix/bin"
INSTALL
    chmod 755 "$work/$app/install.sh"
    cp "$bin/hearth-server" "$bin/hearth-web" "$work/$relay/"
    tgz "$app" "$app.tar.gz"
    tgz "$relay" "$relay.tar.gz"
    ;;
  macos-*)
    bundle=$work/$app/Hearth.app
    mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
    cp "$bin/hearth" "$bundle/Contents/MacOS/hearth"
    iconset=$work/hearth.iconset
    mkdir -p "$iconset"
    for s in 16 32 128 256 512; do
      sips -z $s $s crates/app/icons/hearth.png --out "$iconset/icon_${s}x${s}.png" >/dev/null
      sips -z $((s * 2)) $((s * 2)) crates/app/icons/hearth.png --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
    done
    iconutil -c icns "$iconset" -o "$bundle/Contents/Resources/hearth.icns"
    cat > "$bundle/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>CFBundleName</key>
<string>Hearth</string>
<key>CFBundleDisplayName</key>
<string>Hearth</string>
<key>CFBundleIdentifier</key>
<string>app.hearth.desktop</string>
<key>CFBundleExecutable</key>
<string>hearth</string>
<key>CFBundleIconFile</key>
<string>hearth</string>
<key>CFBundlePackageType</key>
<string>APPL</string>
<key>CFBundleShortVersionString</key>
<string>$version</string>
<key>CFBundleVersion</key>
<string>$version</string>
<key>LSMinimumSystemVersion</key>
<string>27.0</string>
<key>NSHighResolutionCapable</key>
<true/>
$(cat crates/app/macos/Info.plist.ext)
</dict>
</plist>
PLIST
    plutil -lint "$bundle/Contents/Info.plist" >/dev/null
    # ad-hoc signature: required to run on Apple Silicon; not notarized, so
    # Gatekeeper asks for confirmation on first launch
    codesign --force --deep --sign - "$bundle"
    (cd "$work/$app" && ditto -c -k --keepParent Hearth.app "$out/$app.zip")
    cp "$bin/hearth-server" "$bin/hearth-web" "$work/$relay/"
    tgz "$relay" "$relay.tar.gz"
    ;;
  windows-*)
    cp "$bin/hearth.exe" "$work/$app/"
    cp "$bin/hearth-server.exe" "$bin/hearth-web.exe" "$work/$relay/"
    zipdir "$app" "$app.zip"
    zipdir "$relay" "$relay.zip"
    ;;
  *) echo "unknown platform $platform" >&2; exit 1 ;;
esac
ls -l "$out"
