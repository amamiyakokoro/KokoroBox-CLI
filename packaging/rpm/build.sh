#!/bin/bash
# Run inside the native builder. Only the final RPM and checksum are published.
set -euo pipefail
cd "$(dirname "$0")/../.."
core=$(realpath "${1:?Path to the pinned Mihomo archive}")
out=$(realpath -m "${2:?Path to the output directory}")
cargo test --locked -q
cargo build --locked --release -q
cli="${CARGO_TARGET_DIR:-target}/release/kokorobox"
KOKOROBOX_RPM_RELEASE=0 bash tools/package-rpm.sh "$cli" "$core" "$out/previous"
bash tools/package-rpm.sh "$cli" "$core" "$out"
