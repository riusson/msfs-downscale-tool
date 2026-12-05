#!/bin/sh
# Build the CPU worker from locked sources before embedding it in the CLI/GUI.
set -eu
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
mkdir -p "$CARGO_TARGET_DIR"
CARGO_TARGET_DIR=$(cd "$CARGO_TARGET_DIR" && pwd)
cargo build --locked --release --manifest-path linux-encoder/Cargo.toml
export MSFS_LINUX_ENCODER="$CARGO_TARGET_DIR/release/msfs-linux-encoder"
cargo build --locked --release --features gui,linux-encoder
