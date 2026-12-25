#!/bin/sh
set -eu
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$PWD/.build"
out="${OUTPUT_DIR:-$PWD/../dist}"
mkdir -p "$out"
cargo build --locked --release --target wasm32-unknown-unknown
file="$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/glyphix_mas.wasm"
if command -v wasm-opt >/dev/null; then
  wasm-opt --all-features -Os "$file" -o "$out/glyphix_mas.wasm"
else
  cp "$file" "$out/"
fi
