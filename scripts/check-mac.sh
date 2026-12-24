#!/bin/bash
# The Mac checks every change must pass before merging: ./scripts/check-mac.sh
# GitHub CI runs the same steps on Windows only.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --locked
cargo build --release --locked
echo "All Mac checks passed."
