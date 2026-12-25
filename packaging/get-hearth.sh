#!/bin/sh
# Install the latest Hearth for the current user, on Linux or macOS:
#   curl -fsSL https://github.com/mgl/hearth/releases/latest/download/get-hearth.sh | sh
# Linux: in ~/.local (another place: PREFIX). macOS: in /Applications, or
# ~/Applications without the right to write there. No administrator rights.
# Hearth then keeps itself up to date.
set -eu

# all in a function: a download cut short runs nothing
main() {
  releases=${HEARTH_RELEASES:-https://github.com/mgl/hearth/releases}
  case $(uname -s)-$(uname -m) in
    Linux-x86_64) suffix=-linux-x86_64.tar.gz ;;
    Darwin-arm64) suffix=-macos-arm64.zip ;;
    *) fail "there is no Hearth for $(uname -s) on $(uname -m): build it from source" ;;
  esac
  command -v curl >/dev/null || fail "curl is missing"
  work=$(mktemp -d)
  trap 'rm -rf "${work:?}"' EXIT

  get "$releases/latest/download/SHA256SUMS" "$work/SHA256SUMS"
  # <hash>  hearth-<version><suffix>, not hearth-relay-…
  line=$(grep -E "  hearth-[0-9][0-9.]*$suffix\$" "$work/SHA256SUMS") \
    || fail "the latest release has no file for this system"
  file=${line#*  }
  version=${file#hearth-}
  version=${version%"$suffix"}
  echo "Downloading Hearth $version"
  get "$releases/download/v$version/$file" "$work/$file"
  [ "$(hash "$work/$file")" = "${line%% *}" ] || fail "$file is damaged: try again"

  case $suffix in
    *.tar.gz) linux ;;
    *) macos ;;
  esac
}

linux() {
  tar -xzf "$work/$file" -C "$work"
  app=$work/${file%.tar.gz}
  if ! missing=$("$app/hearth" --version 2>&1 >/dev/null); then
    echo "$missing" >&2
    fail "Hearth cannot run here. It needs glibc 2.39 or later (Debian 13, Ubuntu 24.04,
Fedora 40), and the libraries of PipeWire, ALSA, Wayland, xkbcommon and Vulkan."
  fi
  sh "$app/install.sh"
  echo "Open Hearth from your applications, or run ${PREFIX:-$HOME/.local}/bin/hearth"
}

macos() {
  apps=/Applications
  [ -w "$apps" ] || apps=$HOME/Applications
  mkdir -p "$apps"
  ! pgrep -qx hearth || fail "quit Hearth first"
  ditto -x -k "$work/$file" "$work/app"
  # beside the one there first: the exchange is quick
  new=$apps/.Hearth.new
  rm -rf "$new"
  ditto "$work/app/Hearth.app" "$new"
  rm -rf "$apps/Hearth.app"
  mv "$new" "$apps/Hearth.app"
  echo "Hearth is in $apps"
  open "$apps/Hearth.app"
}

get() { # <url> <file>
  curl -fsSL --retry 3 -o "$2" "$1" || fail "could not download $1"
}

hash() { # <file>
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

fail() {
  echo "Hearth: $*" >&2
  exit 1
}

main
