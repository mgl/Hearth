#!/usr/bin/env bash
# Install the desktop app's packages (scripts/package-desktop.sh), check what
# they put in place, then remove them:
#   scripts/package-smoke.sh <version> <platform> <dir>
# Linux: in Debian, Ubuntu and Fedora containers (Docker). Windows: installs
# for the current user, so only on a machine without Hearth.
set -euo pipefail
version=${1:?usage: package-smoke.sh <version> <platform> <dir>}
platform=${2:?usage: package-smoke.sh <version> <platform> <dir>}
dir=$(cd "${3:?usage: package-smoke.sh <version> <platform> <dir>}" && pwd)
app=hearth-$version-$platform
fail() { echo "FAILED: $*" >&2; exit 1; }

case $platform in
  linux-*)
    # desktop systems have desktop-file-utils, containers do not; every
    # library is found, those opened at run time included
    check='
      ldd /usr/bin/hearth | grep "not found" && exit 1
      for l in libvulkan.so.1 libwayland-client.so.0; do ldconfig -p | grep -q "$l" || { echo "no $l"; exit 1; }; done
      grep -q "^Exec=hearth %u" /usr/share/applications/app.hearth.Hearth.desktop
      grep -q "x-scheme-handler/hearth=app.hearth.Hearth.desktop" /usr/share/applications/mimeinfo.cache'
    removed='test ! -e /usr/bin/hearth && test ! -e /usr/share/applications/app.hearth.Hearth.desktop'
    for image in debian:13 ubuntu:24.04; do
      docker run --rm -v "$dir:/p:ro" "$image" sh -ec "
        apt-get update -qq
        apt-get install -y -qq --no-install-recommends desktop-file-utils /p/$app.deb >/dev/null
        $check
        apt-get purge -y -qq hearth >/dev/null
        $removed" || fail "$image"
      echo "OK: $app.deb on $image"
    done
    docker run --rm -v "$dir:/p:ro" fedora:43 sh -ec "
      dnf install -y -q desktop-file-utils /p/$app.rpm >/dev/null
      $check
      dnf remove -y -q hearth >/dev/null
      $removed" || fail fedora
    echo "OK: $app.rpm on Fedora"
    ;;
  windows-*)
    dest=$(cygpath "$LOCALAPPDATA")/Programs/Hearth
    link() { MSYS_NO_PATHCONV=1 reg query 'HKCU\Software\Classes\hearth\shell\open\command' /ve; }
    quiet=(/VERYSILENT /SUPPRESSMSGBOXES /NORESTART)
    MSYS_NO_PATHCONV=1 "$dir/$app-setup.exe" "${quiet[@]}" || fail "the installer"
    [[ -f $dest/hearth.exe ]] || fail "no hearth.exe in $dest"
    link | grep -q 'Programs\\Hearth\\hearth.exe' || fail "hearth:// links"
    [[ -f $(cygpath "$APPDATA")/Microsoft/Windows/Start\ Menu/Programs/Hearth.lnk ]] || fail "no entry in the Start menu"
    MSYS_NO_PATHCONV=1 "$dir/$app-setup.exe" "${quiet[@]}" || fail "installing over itself"
    # the uninstaller goes on after its first process ends
    MSYS_NO_PATHCONV=1 "$dest/unins000.exe" "${quiet[@]}" || fail "the uninstaller"
    for _ in $(seq 30); do [[ -e $dest/hearth.exe ]] || break; sleep 1; done
    [[ ! -e $dest/hearth.exe ]] || fail "hearth.exe is still there"
    ! link 2>/dev/null || fail "hearth:// links are still there"
    echo "OK: $app-setup.exe"
    ;;
  macos-*)
    work=$(mktemp -d)
    trap 'rm -rf "${work:?}"' EXIT
    ditto -x -k "$dir/$app.zip" "$work"
    codesign --verify --deep --strict "$work/Hearth.app"
    [[ -x $work/Hearth.app/Contents/MacOS/hearth ]] || fail "no program in Hearth.app"
    echo "OK: $app.zip"
    ;;
  *) echo "unknown platform $platform" >&2; exit 1 ;;
esac
