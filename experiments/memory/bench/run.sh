#!/bin/sh
# Builds and runs the benchmark. Needs rustc. Usage: ./run.sh
out=$(mktemp -d) || exit 1
trap 'rm -rf "$out"' EXIT
rustc --edition 2024 -C opt-level=3 -o "$out/bench" "$(dirname "$0")/bench.rs" && "$out/bench"
