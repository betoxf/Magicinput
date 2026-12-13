#!/bin/bash
# Produce signed Mac downloads without publishing. --notarize submits to Apple and
# staples both the app and the finished image. Requires a Developer ID Application.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
  ""|--notarize) ;;
  *) echo "usage: package-macos.sh [--notarize]" >&2; exit 1 ;;
esac

UNIVERSAL=1 ./scripts/bundle-mac.sh
app=dist/MagicInput.app
image=dist/MagicInput.dmg
codesign --verify --strict --deep "$app"
identity=$(codesign -dvv "$app" 2>&1 | sed -n 's/^Authority=\(Developer ID Application.*\)/\1/p' | head -1)
[ -n "$identity" ] || { echo "Missing Developer ID Application signature" >&2; exit 1; }

notarize() {
  xcrun notarytool submit "$1" --key "$KEY" --key-id "$KEY_ID" --issuer "$ISSUER" --wait --output-format json |
    python3 -c 'import json,sys; status=json.load(sys.stdin)["status"]; print("Apple notarization:", status); sys.exit(status != "Accepted")'
  xcrun stapler staple "$2"
  xcrun stapler validate "$2"
}

if [ "${1:-}" = --notarize ]; then
read -r KEY KEY_ID ISSUER < <(python3 - <<'PY'
import json, os
e = os.environ
if e.get("MAGICINPUT_NOTARY_KEY"):
    print(e["MAGICINPUT_NOTARY_KEY"], e["MAGICINPUT_NOTARY_KEY_ID"], e["MAGICINPUT_NOTARY_ISSUER"])
else:
    c = json.load(open(os.path.expanduser("~/.asc/config.json")))
    print(os.path.expanduser(c["private_key_path"]), c["key_id"], c["issuer_id"])
PY
)
  stage=$(mktemp -d "$PWD/dist/notary.XXXXXX")
  trap 'rm -rf "$stage"' EXIT
  ditto -c -k --keepParent "$app" "$stage/app.zip"
  notarize "$stage/app.zip" "$app"
  spctl --assess --type execute "$app"
fi

# The Homebrew archive and the Finder image must contain the very same app.
rm -f dist/MagicInput-macOS.zip "$image"
ditto -c -k --keepParent "$app" dist/MagicInput-macOS.zip
uv run --quiet --with dmgbuild python -m dmgbuild -s installer/macos/dmg.py -D app="$app" MagicInput "$image"
codesign --force --timestamp --sign "$identity" "$image"
codesign --verify --strict "$image"
if [ "${1:-}" = --notarize ]; then
  notarize "$image" "$image"
  spctl --assess --type open --context context:primary-signature "$image"
fi
hdiutil verify "$image" >/dev/null
echo "Verified $image"
