#!/usr/bin/env bash
# Package the binaries of target/release (another folder: BIN) for one platform:
#   scripts/package-desktop.sh <version> <platform> <out-dir>
# platform: linux-x86_64 | windows-x86_64 | macos-arm64
# Writes to <out-dir>:
#   the desktop app, clos-<version>-<platform>:
#     Linux: .deb, .rpm (both need nfpm), and .tar.gz for the others, with
#            install.sh (~/.local)
#     macOS: .dmg to install, .zip for updates: Clos.app (ad-hoc signed; not
#            notarized)
#     Windows: -setup.exe, the installer (needs Inno Setup 6)
#   clos-relay-<version>-<platform>.tar.gz|.zip  clos-server and clos-web
#   clos-bot-<version>-<platform>.tar.gz|.zip    clos-bot and a sample bot
set -euo pipefail
cd "$(dirname "$0")/.."
version=${1:?usage: package-desktop.sh <version> <platform> <out-dir>}
platform=${2:?usage: package-desktop.sh <version> <platform> <out-dir>}
out=${3:?usage: package-desktop.sh <version> <platform> <out-dir>}
bin=${BIN:-target/release}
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

app=clos-$version-$platform
relay=clos-relay-$version-$platform
bot=clos-bot-$version-$platform
mkdir -p "$work/$app" "$work/$relay" "$work/$bot"
cp "${docs[@]}" "$work/$app/"
cp "${docs[@]}" "$work/$relay/"
cp LICENSE crates/bot/bot.toml crates/bot/examples/dice.py "$work/$bot/"

case $platform in
  linux-*)
    cp "$bin/clos" "$work/$app/"
    share=$work/$app/share
    install -Dm644 packaging/app.clos.Clos.desktop -t "$share/applications"
    install -Dm644 crates/app/icons/clos.svg "$share/icons/hicolor/scalable/apps/app.clos.Clos.svg"
    install -Dm644 crates/app/icons/clos.png "$share/icons/hicolor/1024x1024/apps/app.clos.Clos.png"
    for format in deb rpm; do
      VERSION=$version BIN=$bin nfpm package -f packaging/nfpm.yaml -p $format -t "$out/$app.$format"
    done
    cp packaging/install.sh "$work/$app/"
    cp "$bin/clos-server" "$bin/clos-web" "$work/$relay/"
    cp "$bin/clos-bot" "$work/$bot/"
    tgz "$app" "$app.tar.gz"
    tgz "$relay" "$relay.tar.gz"
    tgz "$bot" "$bot.tar.gz"
    ;;
  macos-*)
    bundle=$work/$app/Clos.app
    mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
    cp "$bin/clos" "$bundle/Contents/MacOS/clos"
    iconset=$work/clos.iconset
    mkdir -p "$iconset"
    for s in 16 32 128 256 512; do
      sips -z $s $s crates/app/icons/clos.png --out "$iconset/icon_${s}x${s}.png" >/dev/null
      sips -z $((s * 2)) $((s * 2)) crates/app/icons/clos.png --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
    done
    iconutil -c icns "$iconset" -o "$bundle/Contents/Resources/clos.icns"
    cat > "$bundle/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>CFBundleName</key>
<string>Clos</string>
<key>CFBundleDisplayName</key>
<string>Clos</string>
<key>CFBundleIdentifier</key>
<string>app.clos.desktop</string>
<key>CFBundleExecutable</key>
<string>clos</string>
<key>CFBundleIconFile</key>
<string>clos</string>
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
    (cd "$work/$app" && ditto -c -k --keepParent Clos.app "$out/$app.zip")
    # the disk image: drag one onto the other
    image=$work/image
    mkdir "$image"
    ditto "$bundle" "$image/Clos.app"
    ln -s /Applications "$image/Applications"
    # the system's indexer sometimes holds the volume
    for try in 1 2 3; do
      hdiutil create -quiet -ov -volname Clos -srcfolder "$image" -format ULFO "$out/$app.dmg" && break
      [[ $try != 3 ]] || exit 1
      sleep 5
    done
    cp "$bin/clos-server" "$bin/clos-web" "$work/$relay/"
    cp "$bin/clos-bot" "$work/$bot/"
    tgz "$relay" "$relay.tar.gz"
    tgz "$bot" "$bot.tar.gz"
    ;;
  windows-*)
    cp "$bin/clos.exe" "$work/$app/"
    cp "$bin/clos-server.exe" "$bin/clos-web.exe" "$work/$relay/"
    cp "$bin/clos-bot.exe" "$work/$bot/"
    # Windows paths, and options that MSYS must not take for paths
    MSYS_NO_PATHCONV=1 "/c/Program Files (x86)/Inno Setup 6/ISCC.exe" /Qp "/DVersion=$version" \
      "/DApp=$(cygpath -w "$work/$app")" "/O$(cygpath -w "$out")" "/F$app-setup" packaging/clos.iss
    zipdir "$relay" "$relay.zip"
    zipdir "$bot" "$bot.zip"
    ;;
  *) echo "unknown platform $platform" >&2; exit 1 ;;
esac
ls -l "$out"
