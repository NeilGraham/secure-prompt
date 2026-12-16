#!/bin/sh
# Installs spr for you, on macOS, Linux or inside WSL2. No administrator rights needed.
#
#   curl -fsSL https://raw.githubusercontent.com/NeilGraham/secure-prompt/main/install.sh | sh
#
# It downloads the newest release and checks it. If there is none for this computer, or
# with --build, it builds spr from source instead: the compilers are downloaded, checked,
# used once and deleted.
set -eu
REPO=https://github.com/NeilGraham/secure-prompt
BIN="$HOME/.local/bin"
say() { printf '%s\n' "$*"; }
stop() { say "$*" >&2; exit 1; }

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) file=spr-mac-apple-silicon ;;
  Darwin-x86_64) file=spr-mac-intel ;;
  Linux-x86_64 | Linux-amd64) file=spr-linux-amd64 ;;
  Linux-aarch64 | Linux-arm64) file=spr-linux-arm64 ;;
  *) stop "There is no spr for $(uname -s) on $(uname -m). On Windows, see the user guide." ;;
esac
command -v curl >/dev/null || stop "Please install curl first."

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

download() {
  say "Downloading spr..."
  for f in "$file.tar.gz" SHA256SUMS; do
    curl -fsSL --proto =https --retry 2 -o "$tmp/$f" "$REPO/releases/latest/download/$f" || return 1
  done
  want=$(grep " \*\{0,1\}$file.tar.gz\$" "$tmp/SHA256SUMS" | cut -d' ' -f1)
  got=$( (sha256sum "$tmp/$file.tar.gz" 2>/dev/null || shasum -a 256 "$tmp/$file.tar.gz") | cut -d' ' -f1)
  [ -n "$want" ] && [ "$got" = "$want" ] || stop "The download is damaged or was changed. Nothing was installed."
  tar -xzf "$tmp/$file.tar.gz" -C "$tmp" ./spr
}

build() {
  # Run from a pipe, "$0" is the shell, and the current folder is anything but ours.
  case "$0" in *install.sh) src=$(dirname "$0") ;; *) src= ;; esac
  if [ -z "$src" ] || [ ! -f "$src/scripts/toolchain.sh" ]; then
    say "Downloading the source..."
    mkdir "$tmp/source"
    curl -fsSL --proto =https "$REPO/archive/refs/heads/main.tar.gz" | tar -xzf - --strip-components 1 -C "$tmp/source"
    src=$tmp/source
  fi
  src=$(cd "$src" && pwd)
  [ "$(uname -s)" = Darwin ] || command -v xz >/dev/null || stop "Please install xz first (for example: sudo apt install xz-utils)."
  say "Downloading the compilers (about 200 MB, deleted afterwards)..."
  sh "$src/scripts/toolchain.sh" "$tmp/toolchain"
  . "$tmp/toolchain/env"
  say "Building spr. This takes a few minutes..."
  SPR_VERSION=source
  [ ! -e "$src/.git" ] || SPR_VERSION=$(git -C "$src" describe --tags --always 2>/dev/null || echo source)
  export SPR_VERSION CARGO_HOME="$tmp/cargo" CARGO_TARGET_DIR="$tmp/target"
  (cd "$src" && cargo build --quiet --locked --release -p spr)
  mv "$tmp/target/release/spr" "$tmp/spr"
}

if [ "${1:-}" = --build ]; then
  build
else
  download || { say "There is no ready-made version to download."; build; }
fi
mkdir -p "$BIN"
mv "$tmp/spr" "$BIN/spr.new" && mv "$BIN/spr.new" "$BIN/spr"
say "Installed spr $("$BIN/spr" version) in $BIN"

case ":$PATH:" in
  *":$BIN:"*) say "Start it with: spr" ;;
  *)
    rc="$HOME/.profile"
    case "${SHELL:-}" in
      */zsh) rc="$HOME/.zshrc" ;;
      */bash) [ "$(uname -s)" = Darwin ] && rc="$HOME/.bash_profile" || rc="$HOME/.bashrc" ;;
    esac
    grep -qs '.local/bin' "$rc" || printf '\nexport PATH="$HOME/.local/bin:$PATH"\n' >> "$rc"
    say "Open a new terminal window, then start it with: spr"
    ;;
esac
