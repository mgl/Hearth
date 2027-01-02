#!/usr/bin/env bash
# Install the desktop app's packages (scripts/package-desktop.sh), check what
# they put in place, then remove them:
#   scripts/package-smoke.sh <version> <platform> <dir>
# Linux: in Debian, Ubuntu and Fedora containers (Docker). Windows: installs
# for the current user, so only on a machine without Clos.
set -euo pipefail
version=${1:?usage: package-smoke.sh <version> <platform> <dir>}
platform=${2:?usage: package-smoke.sh <version> <platform> <dir>}
dir=$(cd "${3:?usage: package-smoke.sh <version> <platform> <dir>}" && pwd)
app=clos-$version-$platform
fail() { echo "FAILED: $*" >&2; exit 1; }

case $platform in
  linux-*)
    in_container() { # <image> <file> <install command> <remove command>
      docker run --rm -i -v "$dir:/p:ro" -e INSTALL="$3" -e REMOVE="$4" "$1" sh -e <<'SH' || fail "$2 on $1"
        sh -ec "$INSTALL" </dev/null >/dev/null
        # every library is found, those opened at run time included
        if ldd /usr/bin/clos | grep "not found"; then exit 1; fi
        ldconfig -p | grep -q libvulkan.so.1
        ldconfig -p | grep -q libwayland-client.so.0
        grep -q "x-scheme-handler/clos=app.clos.Clos.desktop" /usr/share/applications/mimeinfo.cache
        sh -ec "$REMOVE" </dev/null >/dev/null
        test ! -e /usr/bin/clos
        test ! -e /usr/share/applications/app.clos.Clos.desktop
SH
      echo "OK: $2 on $1"
    }
    # desktop systems have desktop-file-utils, containers do not
    for image in debian:13 ubuntu:24.04; do
      in_container "$image" "$app.deb" \
        "apt-get update -qq; apt-get install -y -qq --no-install-recommends desktop-file-utils /p/$app.deb" \
        "apt-get purge -y -qq clos"
    done
    in_container fedora:43 "$app.rpm" \
      "dnf install -y -q desktop-file-utils /p/$app.rpm" "dnf remove -y -q clos"
    ;;
  windows-*)
    dest=$(cygpath "$LOCALAPPDATA")/Programs/Clos
    link() { MSYS_NO_PATHCONV=1 reg query 'HKCU\Software\Classes\clos\shell\open\command' /ve; }
    quiet=(/VERYSILENT /SUPPRESSMSGBOXES /NORESTART)
    MSYS_NO_PATHCONV=1 "$dir/$app-setup.exe" "${quiet[@]}" || fail "the installer"
    [[ -f $dest/clos.exe ]] || fail "no clos.exe in $dest"
    grep -q 'Programs\\Clos\\clos.exe' <<< "$(link)" || fail "clos:// links"
    [[ -f $(cygpath "$APPDATA")/Microsoft/Windows/Start\ Menu/Programs/Clos.lnk ]] || fail "no entry in the Start menu"
    MSYS_NO_PATHCONV=1 "$dir/$app-setup.exe" "${quiet[@]}" || fail "installing over itself"
    # the uninstaller goes on after its first process ends
    MSYS_NO_PATHCONV=1 "$dest/unins000.exe" "${quiet[@]}" || fail "the uninstaller"
    for _ in $(seq 30); do [[ -e $dest/clos.exe ]] || break; sleep 1; done
    [[ ! -e $dest/clos.exe ]] || fail "clos.exe is still there"
    ! link 2>/dev/null || fail "clos:// links are still there"
    echo "OK: $app-setup.exe"
    ;;
  macos-*)
    work=$(mktemp -d)
    trap 'rm -rf "${work:?}"' EXIT
    ditto -x -k "$dir/$app.zip" "$work"
    codesign --verify --deep --strict "$work/Clos.app"
    [[ -x $work/Clos.app/Contents/MacOS/clos ]] || fail "no program in Clos.app"
    mkdir "$work/image"
    # the system may still be busy with the image that was just made
    for try in 1 2 3 4 5; do
      hdiutil attach -nobrowse -readonly -mountpoint "$work/image" "$dir/$app.dmg" >/dev/null && break
      [[ $try -lt 5 ]] || fail "$app.dmg does not open"
      sleep 5
    done
    ok=true
    codesign --verify --deep --strict "$work/image/Clos.app" || ok=false
    [[ $(readlink "$work/image/Applications") == /Applications ]] || ok=false
    hdiutil detach -quiet "$work/image" || hdiutil detach -force "$work/image"
    $ok || fail "$app.dmg"
    echo "OK: $app.zip, $app.dmg"
    ;;
  *) echo "unknown platform $platform" >&2; exit 1 ;;
esac
