#!/bin/bash
# Builds, notarizes and publishes a release: ./scripts/release.sh 0.1.0
# Needs: Developer ID certificate, App Store Connect API key (MAGICINPUT_NOTARY_KEY,
# MAGICINPUT_NOTARY_KEY_ID, MAGICINPUT_NOTARY_ISSUER, or the asc CLI config), gh, mingw-w64,
# makensis and uv (for dmgbuild).
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION="${1:?usage: release.sh X.Y.Z}"
TAG="v$VERSION"

grep -q "^version = \"$VERSION\"" Cargo.toml || { echo "Cargo.toml version is not $VERSION"; exit 1; }
[ -f "docs/releases/$TAG.md" ] || { echo "Missing docs/releases/$TAG.md"; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "Working tree not clean"; exit 1; }

# Make unsigned distribution an explicit decision. Never fall back after a signer error.
windows=""
if [ "${MAGICINPUT_UNSIGNED_WINDOWS:-0}" = 1 ]; then
  [ -z "${MAGICINPUT_WINDOWS_SIGNER:-}" ] || { echo "Conflicting Windows signing settings" >&2; exit 1; }
  windows=--unsigned
else
  : "${MAGICINPUT_WINDOWS_SIGNER:?choose a Windows signing executable or explicitly set MAGICINPUT_UNSIGNED_WINDOWS=1}"
fi
cargo test --quiet --locked
./scripts/setup-windows.sh ${windows:+"$windows"}
./scripts/package-macos.sh --notarize

(cd dist && shasum -a 256 MagicInput.dmg MagicInput-Setup.exe MagicInput-macOS.zip | tee SHA256SUMS.txt)

git tag -a "$TAG" -m "MagicInput $VERSION"
git push origin "$TAG"
gh release create "$TAG" --title "MagicInput $VERSION" --notes-file "docs/releases/$TAG.md" \
  dist/MagicInput.dmg dist/MagicInput-Setup.exe dist/MagicInput-macOS.zip dist/SHA256SUMS.txt
echo "Released $TAG. Now update the Homebrew cask (docs/RELEASING.md)."
