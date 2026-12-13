#!/bin/bash
# Build the standalone setup without tagging or publishing. No certificate is needed
# for an explicit --unsigned build. Store packages use package-msix.sh instead.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
signer=${MAGICINPUT_WINDOWS_SIGNER:-}
case "${1:-}" in
  --unsigned) signer=""; echo "Building unsigned Windows setup" >&2 ;;
  "") [[ "$signer" = /* && -x "$signer" ]] || {
        echo "Set MAGICINPUT_WINDOWS_SIGNER to a signing executable or pass --unsigned" >&2; exit 1; } ;;
  *) echo "usage: setup-windows.sh [--unsigned]" >&2; exit 1 ;;
esac
./scripts/package-windows.sh
stage=$(mktemp -d "$PWD/dist/setup.XXXXXX")
trap 'rm -rf "$stage"' EXIT
cp dist/windows/{magicinput.exe,magicinputw.exe,magicinput-app.exe,WebView2Loader.dll} "$stage/"
options=("-DVERSION=$version" "-DDIST=$stage" "-DOUTFILE=$stage/MagicInput-Setup.exe")
if [ -n "$signer" ]; then
  for exe in "$stage"/*.exe; do "$signer" "$exe"; done
  options+=("-DSIGNER=$signer")
fi
LANG=C.UTF-8 makensis -V2 "${options[@]}" installer/windows/magicinput.nsi
if [ -n "$signer" ]; then "$signer" "$stage/MagicInput-Setup.exe"; fi
mv "$stage/MagicInput-Setup.exe" dist/MagicInput-Setup.exe
echo "Built dist/MagicInput-Setup.exe"
