#!/bin/bash
# Optional local Authenticode signer. Use a password file outside the repo, or provide
# a hardware/cloud signer with the same in-place signing and verification contract.
set -euo pipefail
file=${1:?expected a Windows executable}
: "${MAGICINPUT_WINDOWS_PFX:?missing PKCS#12 path}"
: "${MAGICINPUT_WINDOWS_PASSWORD_FILE:?missing password file path}"
: "${MAGICINPUT_WINDOWS_CERT_SHA256:?missing expected publisher certificate fingerprint}"
: "${MAGICINPUT_WINDOWS_TIMESTAMP:?missing RFC 3161 timestamp server URL}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
osslsigncode sign -pkcs12 "$MAGICINPUT_WINDOWS_PFX" -readpass "$MAGICINPUT_WINDOWS_PASSWORD_FILE" \
  -h sha256 -ts "$MAGICINPUT_WINDOWS_TIMESTAMP" -n MagicInput -in "$file" -out "$work/signed.exe"
osslsigncode verify -require-leaf-hash "sha256:$MAGICINPUT_WINDOWS_CERT_SHA256" -in "$work/signed.exe"
mv "$work/signed.exe" "$file"
