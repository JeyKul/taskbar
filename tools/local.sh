#!/bin/sh
# Local build (GNU toolchain: no MSVC on this machine) into C:\Users\admin\tblocal.
# GNU links cannot embed the manifest, so each exe gets it as an external
# <exe>.manifest (Common Controls 6, per-monitor DPI). Release builds still come from CI.
set -e
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/.."
cargo +stable-x86_64-pc-windows-gnu build --release --workspace --target-dir 'C:\Users\admin\tbgnu' "$@"
out=/c/Users/admin/tblocal
mkdir -p $out
for e in /c/Users/admin/tbgnu/release/tb-*.exe; do
  n=$(basename "$e")
  cp "$e" "$out/$n" 2>/dev/null || { echo "busy: $n"; continue; }
  cp crates/files/files.manifest "$out/$n.manifest"
done
echo "deployed to $out"
