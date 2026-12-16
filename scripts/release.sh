#!/bin/sh
# Checks, tests and builds everything, and packs the downloads into dist/pack.
# Needs Linux with curl, xz, zip and python3, and bubblewrap for the sandbox tests; the
# compilers are fetched (scripts/toolchain.sh) and kept in target/toolchain.
#
#   scripts/release.sh [VERSION]
set -eu
cd "$(dirname "$0")/.."
export SPR_VERSION="${1:-dev-$(date -u +%Y%m%d.%H%M)}"
targets="x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin
  x86_64-pc-windows-gnu aarch64-pc-windows-gnullvm"
sh scripts/toolchain.sh target/toolchain --dev $targets
. target/toolchain/env

cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --target aarch64-apple-darwin --workspace --all-targets -- -D warnings
cargo clippy --locked --target x86_64-pc-windows-gnu -p spr -p fleet-node --all-targets -- -D warnings
cargo test --locked --workspace

rm -rf dist
mkdir -p dist/pack
out() { echo "${CARGO_TARGET_DIR:-target}/$1/release/$2"; }
build() { # target program...
  target=$1; shift
  for p in "$@"; do cargo build --locked --release --target "$target" -p "$p"; done
}
pack() { # name guide file...  (each file as PATH or PATH=NAME)
  name=$1; tmp=dist/tmp/$1; mkdir -p "$tmp"; cp "docs/$2" LICENSE "$tmp/"; shift 2
  cp dist/THIRD-PARTY-LICENSES.txt "$tmp/"
  for f in "$@"; do cp "${f%=*}" "$tmp/$(basename "${f#*=}")"; done
  case $name in fleet-*) cp -R infra examples "$tmp/" ;; esac
  case $name in
    *windows*) (cd "$tmp" && zip -q -r "../../pack/$name.zip" .) ;;
    *) tar -C "$tmp" --owner=0 --group=0 -czf "dist/pack/$name.tar.gz" . ;;
  esac
}
sh scripts/licenses.sh > dist/THIRD-PARTY-LICENSES.txt

build x86_64-unknown-linux-musl spr fleet-node fleet-server
build aarch64-unknown-linux-musl spr fleet-node fleet-server
build x86_64-apple-darwin spr
build aarch64-apple-darwin spr
build x86_64-pc-windows-gnu spr fleet-node
build aarch64-pc-windows-gnullvm spr

for a in amd64=x86_64 arm64=aarch64; do
  linux=${a#*=}-unknown-linux-musl
  pack spr-linux-${a%=*} user-guide.md "$(out $linux spr)"
  pack fleet-linux-${a%=*} admin-guide.md "$(out $linux fleet-node)" "$(out $linux fleet-server)"
done
pack spr-mac-intel user-guide.md "$(out x86_64-apple-darwin spr)"
pack spr-mac-apple-silicon user-guide.md "$(out aarch64-apple-darwin spr)"
# Windows runs secure mode in WSL2, with the Linux program that comes along.
pack spr-windows-amd64 user-guide.md "$(out x86_64-pc-windows-gnu spr.exe)" "$(out x86_64-unknown-linux-musl spr)=spr-linux"
pack spr-windows-arm64 user-guide.md "$(out aarch64-pc-windows-gnullvm spr.exe)" "$(out aarch64-unknown-linux-musl spr)=spr-linux"
pack fleet-node-windows-amd64 admin-guide.md "$(out x86_64-pc-windows-gnu fleet-node.exe)"
rm -rf dist/tmp
cd dist/pack && sha256sum * > SHA256SUMS && cat SHA256SUMS
