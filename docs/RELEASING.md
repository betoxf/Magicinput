# Releasing MagicInput

Releases are built on a Mac with a Developer ID certificate, an App Store Connect API key for notarization, `gh`, `mingw-w64`, `makensis` and `uv` (it runs `dmgbuild`).

## 1. Prepare

- Update `version` in `Cargo.toml`.
- Add the changes to `CHANGELOG.md` and write `docs/releases/vX.Y.Z.md`.
- If the UI changed, re-render the README images (see `docs/media-src/README.md`).
- Commit on `main`, run `./scripts/check-mac.sh`, and make sure the Windows CI is green.

## Build installers locally

These commands do not create a tag or publish a download.

- `./scripts/package-macos.sh` builds a signed universal app, Homebrew ZIP and signed DMG. Use `--notarize` to submit both the app and DMG to Apple, staple each ticket, and check Gatekeeper. Generate the two background sizes with `swift installer/macos/Background.swift`. The title, arrow and Finder icon positions in `installer/macos/dmg.py` use points.
- `./scripts/setup-windows.sh --unsigned` builds the standalone Windows installer. It reads the payload paths from Cargo's build messages. Confirm that installing over the previous version preserves pairing and test uninstallation in Windows Settings.
- For a signed Setup, set `MAGICINPUT_WINDOWS_SIGNER` to the absolute path of an executable that signs and verifies its single file argument in place. Run `./scripts/setup-windows.sh` without flags. The signer must return nonzero on failure. It runs on all three app executables, the NSIS uninstaller and the finished wizard. The Microsoft WebView2 loader keeps its original signature.
- The included `scripts/sign-windows.sh` uses `osslsigncode` with `MAGICINPUT_WINDOWS_PFX`, `MAGICINPUT_WINDOWS_PASSWORD_FILE`, `MAGICINPUT_WINDOWS_CERT_SHA256` (hex) and `MAGICINPUT_WINDOWS_TIMESTAMP` (RFC 3161 URL). Keep the certificate and password files outside the checkout. A hardware or cloud provider can supply its own signing executable. For a signed release, confirm the expected publisher and run `signtool verify /pa /all /tw` on Setup, each installed executable and the uninstaller. Treat any warning or error as a failed check.
- Leave `MAGICINPUT_USAGE` unset for normal builds. The optional [daily counter](../usage/README.md) is disabled until separately configured and enabled.

## 2. Release

```bash
./scripts/release.sh X.Y.Z
```

The script requires either a configured Windows signer or an explicit `MAGICINPUT_UNSIGNED_WINDOWS=1` for unsigned distribution. If a signer fails, the release stops. Check that the release notes match the signing choice.

The script runs the tests and builds:

- a universal `MagicInput.app`, signed, notarized and stapled, zipped as `MagicInput-macOS.zip` (the free Homebrew download);
- `MagicInput.dmg` (artwork in `installer/macos`), signed, notarized and stapled;
- `MagicInput-Setup.exe` from `installer/windows/magicinput.nsi`;
- `SHA256SUMS.txt` for all three.

Then it tags `vX.Y.Z` and publishes the GitHub release with the notes, the disk image, the setup, the zip and the checksums. The README and bullfighterstudio.com link to `releases/latest/download/MagicInput.dmg` and `MagicInput-Setup.exe`, so they always get the newest version.

**Update** in the app downloads `MagicInput-macOS.zip` or `MagicInput-Setup.exe` and checks it against `SHA256SUMS.txt`, so every release needs all three under these names. The Mac app must be signed with the same Developer ID team and bundle identifier, or installed copies refuse it.

The notarization key is read from `MAGICINPUT_NOTARY_KEY`, `MAGICINPUT_NOTARY_KEY_ID` and `MAGICINPUT_NOTARY_ISSUER`, or from the `asc` CLI configuration. Never commit keys.

## 3. Homebrew

Update `version` and `sha256` of `MagicInput-macOS.zip` (from `SHA256SUMS.txt`) in `Casks/magicinput.rb` here and in `betoxf/homebrew-tap`. From the first release with in-app **Update**, the cask also needs `auto_updates true`. Then check:

```bash
brew update && brew upgrade --cask magicinput   # or install
brew style Casks/magicinput.rb
```

## 4. Microsoft Store

The Store version is an MSIX package that Microsoft signs. Windows starts the service at sign-in (the package's startup task), applies its firewall rules and updates it; the app notices it's packaged and skips its own installer.

```bash
MSIX_NAME=... MSIX_PUBLISHER="CN=..." MSIX_PUBLISHER_DISPLAY="..." \
MSIX_PACK_HOST=<windows ssh host> MSIX_MAKEAPPX='C:\...\makeappx.exe' ./scripts/package-msix.sh
```

The identity values are on Partner Center's Product identity page. `makeappx.exe` comes with the Windows SDK, or the `Microsoft.Windows.SDK.BuildTools` NuGet package. Upload `dist/MagicInput.msix` in a new submission, with the listing in `docs/store/LISTING.md`.

## 5. Check

Download `MagicInput.dmg` and `MagicInput-Setup.exe` from the release and confirm they match `SHA256SUMS.txt`. To check business licenses, open a download page from a test purchase (a 100%-off promotion code on a subscription works; one-time payments can't be discounted to $0) and activate its key.

Never move a tag after its release is published.
