#!/bin/bash
# Cross-build the four Windows payload files from a Mac. Used by both Setup and MSIX.
set -euo pipefail
cd "$(dirname "$0")/.."
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=~ --remap-path-prefix=$PWD=."
mkdir -p dist
manifest=$(mktemp "$PWD/dist/cargo.XXXXXX")
trap 'rm -f "$manifest"' EXIT
cargo build --locked --release --target x86_64-pc-windows-gnu --message-format=json-render-diagnostics > "$manifest"
# The layout of target/.../build changed in Cargo 1.100. Take the actual build's files,
# including the matching vendor DLL, even if other toolchains have built here before.
python3 - "$manifest" <<'PY'
import json, shutil, sys
from pathlib import Path

expected = {'magicinput.exe', 'magicinputw.exe', 'magicinput-app.exe', 'WebView2Loader.dll'}
files = set()
with open(sys.argv[1]) as messages:
    for event in map(json.loads, messages):
        if event['reason'] == 'compiler-artifact' and event.get('executable'):
            exe = Path(event['executable'])
            if exe.name in expected:
                files.add(exe)
        if event['reason'] == 'build-script-executed' and 'webview2-com-sys' in event['package_id']:
            files.add(Path(event['out_dir']) / 'x64/WebView2Loader.dll')
if len(files) != len(expected) or {p.name for p in files if p.is_file()} != expected:
    sys.exit('Expected three MagicInput executables and exactly one matching WebView2Loader.dll')
dest = Path('dist/windows')
dest.mkdir(exist_ok=True)
for src in files:
    shutil.copy2(src, dest / src.name)
print('Built dist/windows:', ', '.join(sorted(expected)))
PY
