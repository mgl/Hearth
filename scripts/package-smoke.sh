#!/usr/bin/env bash
# Install the desktop app's packages (scripts/package-desktop.sh), check what
# they put in place, then remove them, with the app's own uninstaller where it
# has one: the profile stays unless it is asked to go, and nothing else does:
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
    # the archive, for one user: on this machine, in a home of its own
    work=$(mktemp -d)
    trap 'rm -rf "${work:?}"' EXIT
    tar -xzf "$dir/$app.tar.gz" -C "$work"
    home=$work/home
    run() { env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u CLOS_DATA HOME="$home" "$@"; }
    profile() { # a profile, and what is beside it
      mkdir -p "$home/.local/share/clos/logs" "$home/.local/share/clos/updates" "$home/Documents"
      touch "$home/.local/share/clos/state.clos" "$home/.local/share/clos/logs/clos.log" \
        "$home/.local/share/clos/updates/trial" "$home/Documents/clos-backup.clos"
    }
    # not the list that the desktop makes anew of the applications left
    left() { (cd "$home" && find . -type f ! -name mimeinfo.cache | sort | tr '\n' ' '); }
    mkdir -p "$home/.config/autostart" "$home/.local/share/applications"
    touch "$home/.config/autostart/app.clos.Clos.desktop" "$home/.local/share/applications/other.desktop"
    printf '[Default Applications]\nx-scheme-handler/clos=app.clos.Clos.desktop\n' > "$home/.config/mimeapps.list"
    run sh "$work/$app/install.sh" >/dev/null 2>&1 || fail "install.sh"
    [[ -x $home/.local/bin/clos ]] || fail "no program in ~/.local/bin"
    profile
    run "$home/.local/bin/clos" --uninstall=keep >/dev/null || fail "clos --uninstall=keep"
    kept="./.config/mimeapps.list ./.local/share/applications/other.desktop ./.local/share/clos/state.clos ./Documents/clos-backup.clos "
    [[ $(left) == "$kept" ]] || fail "uninstalling left: $(left)"
    ! grep -q clos "$home/.config/mimeapps.list" || fail "clos:// links are still there"
    run sh "$work/$app/install.sh" >/dev/null 2>&1 || fail "install.sh, again"
    profile
    run "$home/.local/bin/clos" --uninstall=erase >/dev/null || fail "clos --uninstall=erase"
    gone="./.config/mimeapps.list ./.local/share/applications/other.desktop ./Documents/clos-backup.clos "
    [[ $(left) == "$gone" ]] || fail "uninstalling with the profile left: $(left)"
    echo "OK: $app.tar.gz"

    in_container() { # <image> <file> <install command> <remove command> <what the app says>
      docker run --rm -i -v "$dir:/p:ro" -e INSTALL="$3" -e REMOVE="$4" -e SAYS="$5" "$1" sh -e <<'SH' || fail "$2 on $1"
        sh -ec "$INSTALL" </dev/null >/dev/null
        # every library is found, those opened at run time included
        if ldd /usr/bin/clos | grep "not found"; then exit 1; fi
        ldconfig -p | grep -q libvulkan.so.1
        ldconfig -p | grep -q libwayland-client.so.0
        grep -q "x-scheme-handler/clos=app.clos.Clos.desktop" /usr/share/applications/mimeinfo.cache
        # the app removes what is the user's, and says how to remove the rest
        mkdir -p ~/.local/share/clos/logs
        touch ~/.local/share/clos/state.clos ~/.local/share/clos/logs/clos.log
        clos --uninstall=keep | grep -q "$SAYS"
        test -e ~/.local/share/clos/state.clos
        test ! -e ~/.local/share/clos/logs
        test -e /usr/bin/clos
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
        "apt-get purge -y -qq clos" "sudo apt remove clos"
    done
    in_container fedora:43 "$app.rpm" \
      "dnf install -y -q desktop-file-utils /p/$app.rpm" "dnf remove -y -q clos" "sudo dnf remove clos"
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
    data=$(cygpath "$LOCALAPPDATA")/clos
    profile() { # a profile, and what is beside it
      mkdir -p "$data/logs" "$data/updates"
      touch "$data/state.clos" "$data/logs/clos.log" "$data/updates/trial"
    }
    gone() { # the uninstaller goes on after its first process ends
      for _ in $(seq 30); do
        [[ -e $dest || -e $data/logs || -e $data/updates ]] || break
        sleep 1
      done
      [[ ! -e $dest/clos.exe ]] || fail "clos.exe is still there"
      [[ ! -e $dest ]] || fail "$dest is still there"
      ! link 2>/dev/null || fail "clos:// links are still there"
      [[ ! -e $data/logs && ! -e $data/updates ]] || fail "logs or updates are still there"
    }
    # quiet, it keeps the profile
    profile
    MSYS_NO_PATHCONV=1 "$dest/unins000.exe" "${quiet[@]}" || fail "the uninstaller"
    gone
    [[ -f $data/state.clos ]] || fail "the uninstaller deleted the profile"
    # the app asks the uninstaller, here with the profile
    MSYS_NO_PATHCONV=1 "$dir/$app-setup.exe" "${quiet[@]}" || fail "installing again"
    profile
    "$dest/clos.exe" --uninstall=erase || fail "clos.exe --uninstall=erase"
    gone
    for _ in $(seq 10); do [[ -e $data ]] || break; sleep 1; done
    [[ ! -e $data ]] || fail "the profile is still there"
    echo "OK: $app-setup.exe"
    ;;
  macos-*)
    work=$(mktemp -d)
    trap 'rm -rf "${work:?}"' EXIT
    ditto -x -k "$dir/$app.zip" "$work"
    codesign --verify --deep --strict "$work/Clos.app"
    [[ -x $work/Clos.app/Contents/MacOS/clos ]] || fail "no program in Clos.app"
    # the app uninstalls itself: here a copy, in a home of its own
    home=$work/home
    support="$home/Library/Application Support/clos"
    mkdir -p "$home/Applications" "$support/logs" "$home/Library/LaunchAgents" "$home/Documents"
    ditto "$work/Clos.app" "$home/Applications/Clos.app"
    touch "$support/state.clos" "$support/logs/clos.log" "$home/Documents/clos-backup.clos" \
      "$home/Library/LaunchAgents/app.clos.desktop.login.plist"
    HOME="$home" "$home/Applications/Clos.app/Contents/MacOS/clos" --uninstall=keep >/dev/null \
      || fail "clos --uninstall=keep"
    left=$(cd "$home" && find . -type f | sort | tr '\n' ' ')
    kept="./Documents/clos-backup.clos ./Library/Application Support/clos/state.clos "
    [[ $left == "$kept" ]] || fail "uninstalling left: $left"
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
