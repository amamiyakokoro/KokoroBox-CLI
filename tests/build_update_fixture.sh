#!/bin/bash
# Reuse the CI crate cache to compile a real second CLI version. This fixture
# never enters either the tagged package or its published checksum file.
set -euo pipefail
cd -- "$(dirname "$0")/.."
output=$(realpath -m "$1")
stage=$(mktemp -d)
export CARGO_TARGET_DIR=$(realpath -m "${CARGO_TARGET_DIR:-target}")
trap 'rm -rf "$stage"' EXIT
cp -R Cargo.toml Cargo.lock src bin scripts version "$stage/"
cd "$stage"
old=$(<version)
IFS=. read -r major minor patch <<<"$old"
next="$major.$minor.$((patch+1))"
for path in Cargo.toml Cargo.lock; do
    sed -i "/^name = \"kokorobox\"$/ {n;s/^version = \".*\"$/version = \"$next\"/;}" "$path"
done
echo "$next" >version
# CI may package other formats from release/ after this test.
cargo build -q --locked --offline
install -m755 "$CARGO_TARGET_DIR/debug/kokorobox" "$output"
[[ $("$output" --version) == "kokorobox $next" ]]
