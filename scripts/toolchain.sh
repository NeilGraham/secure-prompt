#!/bin/sh
# Puts the exact compilers this project is built with into a folder, and nothing
# anywhere else: Rust, and Zig as the C compiler and linker for every system.
#
#   scripts/toolchain.sh FOLDER [--dev] [TARGET...]
#   . FOLDER/env
#
# Without targets it can build for this computer only; --dev adds rustfmt and clippy.
# Downloads must match scripts/toolchain.sums. To move to another version, change the
# numbers below and the sums (they come from static.rust-lang.org/dist/channel-rust-
# VERSION.toml and ziglang.org/download/index.json).
set -eu
RUST=1.100.1
ZIG=0.17.1
sums=$(cd "$(dirname "$0")" && pwd)/toolchain.sums
mkdir -p "$1"
dir=$(cd "$1" && pwd)
shift
dev=
[ "${1:-}" = --dev ] && { dev=1; shift; }

case "$(uname -s)" in
  Linux) os=linux rust_os=unknown-linux-gnu ;;
  Darwin) os=macos rust_os=apple-darwin ;;
  *) echo "Run this on macOS, Linux or WSL2."; exit 1 ;;
esac
case "$(uname -m)" in
  arm64 | aarch64) cpu=aarch64 ;;
  x86_64 | amd64) cpu=x86_64 ;;
  *) echo "Unsupported processor: $(uname -m)"; exit 1 ;;
esac
host=$cpu-$rust_os

get() { # address file
  curl -fsSL --proto =https --retry 2 -o "$dir/$2" "$1/$2"
  want=$(grep " $2\$" "$sums" | cut -d' ' -f1)
  got=$( (sha256sum "$dir/$2" 2>/dev/null || shasum -a 256 "$dir/$2") | cut -d' ' -f1)
  [ -n "$want" ] && [ "$got" = "$want" ] || { echo "$2 is damaged or was changed. Stopping."; exit 1; }
  tar -xJf "$dir/$2" -C "$dir"
  rm "$dir/$2"
}
rust() { # component target
  name=$1-$RUST-$2
  [ -e "$dir/rust/has-$name" ] && return
  get https://static.rust-lang.org/dist "$name.tar.xz"
  sh "$dir/$name/install.sh" --prefix="$dir/rust" --disable-ldconfig >/dev/null
  rm -rf "${dir:?}/$name"
  touch "$dir/rust/has-$name"
}
for c in rustc cargo rust-std; do rust $c "$host"; done
# rust-objcopy, which strips the programs, looks for this one beside itself.
(cd "$dir/rust/lib/rustlib/$host/lib" && ln -sf ../../../libLLVM* .)
[ -z "$dev" ] || for c in rustfmt clippy; do rust $c "$host"; done
for t in "$@"; do rust rust-std "$t"; done
zig=zig-$cpu-$os-$ZIG
[ -d "$dir/$zig" ] || get "https://ziglang.org/download/$ZIG" "$zig.tar.xz"

# Cargo is told, for each target, to use these small programs that call Zig.
mkdir -p "$dir/cc"
{
  echo "export PATH=\"$dir/rust/bin:\$PATH\""
  echo "export ZIG_GLOBAL_CACHE_DIR=\"$dir/zig-cache\""
  echo "export WINAPI_NO_BUNDLED_LIBRARIES=1" # Zig has its own, under the usual names
} > "$dir/env"
tool() { # name command
  printf '#!/bin/sh\nexec "%s" %s "$@"\n' "$dir/$zig/zig" "$2" > "$dir/cc/$1"
  chmod +x "$dir/cc/$1"
}
tool ar ar
tool dlltool dlltool
for t in "$host" "$@"; do
  flags=
  more=
  case $t in
    *-linux-gnu) z=${t%%-*}-linux-gnu.2.28 ;; # runs on every distribution since 2018
    *-linux-musl) z=${t%%-*}-linux-musl flags="-Clink-self-contained=no -Ctarget-feature=+crt-static" ;;
    *-apple-darwin) z=${t%%-*}-macos ;;
    *-windows-*) z=${t%%-*}-windows-gnu flags="-Cdlltool=$dir/cc/dlltool" more=-lunwind ;;
  esac
  # Rust's arguments are meant for GCC; a few have other names in Zig, or none.
  cat > "$dir/cc/$t" <<E
#!/bin/sh
for a do
  shift
  case \$a in
    --target=* | -nolibc | -lgcc | -l:libpthread.a | -liconv | -lmsvcrt) ;;
    -Wl,-O1 | -Wl,--disable-auto-image-base | -Wl,--fix-cortex-a53-843419) ;;
    -lgcc_s | -lgcc_eh) set -- "\$@" -lunwind ;;
    -lsynchronization) set -- "\$@" -lapi-ms-win-core-synch-l1-2-0 ;;
    *) set -- "\$@" "\$a" ;;
  esac
done
case " \$* " in *" -c "*) more= ;; *) more=$more ;; esac
exec "$dir/$zig/zig" cc -target $z -fno-sanitize=undefined "\$@" \$more
E
  chmod +x "$dir/cc/$t"
  u=$(echo "$t" | tr - _)
  U=$(echo "$u" | tr '[:lower:]' '[:upper:]')
  {
    echo "export CC_$u=\"$dir/cc/$t\" AR_$u=\"$dir/cc/ar\" CARGO_TARGET_${U}_LINKER=\"$dir/cc/$t\""
    [ -z "$flags" ] || echo "export CARGO_TARGET_${U}_RUSTFLAGS=\"$flags\""
  } >> "$dir/env"
done
