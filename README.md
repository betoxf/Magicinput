<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/magicinput-logo-dark.png">
    <img src="assets/brand/magicinput-logo.png" alt="MagicInput — one keyboard and mouse for two computers" width="530">
  </picture>

  Move your pointer between **two Macs** or **a Mac and a Windows PC**. Your keyboard and whatever you copy follow.

  **No account or internet connection required.** Sharing stays on your local network.

  [Demo](images/demo.gif) · [Release notes](https://github.com/betoxf/Magicinput/releases/latest) · [Licensing](PRICING.md)
</div>

## Installation

Install MagicInput on **both computers** and connect them to the **same local network**. Personal use is free.

| Download | How to install |
| --- | --- |
| **[Mac&nbsp;·&nbsp;DMG](https://github.com/betoxf/Magicinput/releases/latest/download/MagicInput.dmg)** | **macOS 13 or later, Intel or Apple silicon.** Open the signed and notarized disk image, drag MagicInput to Applications, then open it from there. |
| **[Windows&nbsp;·&nbsp;EXE](https://github.com/betoxf/Magicinput/releases/latest/download/MagicInput-Setup.exe)** | **Windows 10 or 11 on x64, or Windows 11 on Arm.** The installer is unsigned. Verify its [checksum](https://github.com/betoxf/Magicinput/releases/latest/download/SHA256SUMS.txt), then run Setup and choose **Install**. |

<details>
<summary>Verify the Windows download</summary>

In PowerShell, open the folder containing the download and run this command.

```powershell
Get-FileHash .\MagicInput-Setup.exe -Algorithm SHA256
```

Compare the hash to the `MagicInput-Setup.exe` line in [SHA256SUMS.txt](https://github.com/betoxf/Magicinput/releases/latest/download/SHA256SUMS.txt). Stop if they differ.

</details>

<details>
<summary>Install on Mac with Homebrew</summary>

```sh
brew install --cask betoxf/tap/magicinput
```

For an existing Homebrew installation, run `brew update` followed by `brew upgrade --cask magicinput`. **Then open MagicInput again.** Homebrew stops it during the upgrade, and sharing resumes once you open it.

</details>

<details>
<summary>Update an existing installation</summary>

Update **both computers to 0.10.0 or later** to pin inputs. Automatic edge switching still works with 0.9.x and 0.8.0. Replace the Mac app or rerun Windows Setup to keep your settings. If the old Mac app is still running, sign out and back in to restart sharing.

</details>

## Quick start

1. On each Mac, open **System Settings → Privacy & Security** and allow MagicInput under **Accessibility** and **Input Monitoring**.
2. Open MagicInput on both computers. Click the **link icon** on one, then enter its code on the other and click **Pair**.
3. Once the panel says **Connected**, push the pointer firmly past the left or right edge. For a precise crossing point, drag the other computer into position under **Displays**.

Bring the pointer home with **Control + Option + Esc** on Mac or **Ctrl + Alt + Esc** on Windows. If the connection stalls, [shaking the mouse or swiping the trackpad side to side](docs/USAGE.md#if-the-pointer-gets-stuck) also works.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/hero-dark.png">
    <img src="images/hero-light.png" alt="MagicInput display arrangement with a MacBook, Sidecar iPad and Windows PC" width="880">
  </picture>
</p>

## Using MagicInput

- **[Pin inputs](docs/USAGE.md#pin-inputs)** lets you leave a mouse plugged into your PC and use it only on your Mac, or use your Mac trackpad and keyboard only on Windows. Open **Inputs** on the computer they're attached to. Both computers need a build with this feature.
- **Two Macs** keep their usual shortcuts. If Universal Control competes for the same edge, turn off pointer sharing in **System Settings → Displays → Advanced** on both Macs.
- **Mac and Windows** translate ⌘ to Ctrl for shortcuts such as copy and paste. Toggle **⌘ as Ctrl** to change this. When you control the PC, files AirDropped to your Mac can continue to the PC’s Downloads folder.
- **[iPhone and iPad](docs/USAGE.md#copy-and-paste-with-an-iphone-or-ipad)** work with the PC, too, through the Mac. Copy on one and paste on the other, or AirDrop files either way.
- **Displays** includes Sidecar iPads. Private UCU desktops stay outside the pointer path. **Show agents** lists them separately under **Agents UCU**.
- **Offline** means MagicInput can’t reach the other computer. Make sure both computers are awake and on the same subnet. A VPN or guest network can prevent discovery. [Troubleshooting](docs/AI_SETUP.md#troubleshooting)
- **Drag files to the edge** and they fly to the other computer's Downloads. Copied pictures, screenshots and files come along like text, up to 25 MB.
- **Pause** at the top of the panel stops sharing on both computers, and either one resumes it. Clipboard, shortcut and update settings also stay the same on both.
- **Update both** downloads a new version on both computers while you keep working, and **Restart both** switches them over. MagicInput checks once a day and shows a small notice when there's one. Turn that off, or turn on **Update on restart**, under **Check for updates**.

[Display and keyboard settings](docs/USAGE.md) · [Command line](docs/USAGE.md#command-line) · [Setup with an AI assistant](docs/AI_SETUP.md)

## Privacy and security

Pairing and sharing work over local Wi-Fi or Ethernet, even when your internet is down. Keystrokes, pointer movements, clipboard text and forwarded files travel directly between your computers over an encrypted connection.

**This release sends no usage counts.** The personal edition includes a Spotlight card below the speed controls. All artwork and text are bundled with MagicInput. A project page opens only when you click its card. Business licenses and store installs hide Spotlight.

Spotlight cycles through Usagebar, Universal Computer Use, xAtlas and Teams Chat Backup. Use the dots to pick a project or the pause button to stop rotation. Click **×** to hide Spotlight until MagicInput restarts. Choose **Never show again** to keep it hidden across restarts. You can restore it under **Privacy**.

Update checks contact GitHub once a day, unless you turn them off, and when you ask. A note under **Report a problem** goes to Bullfighter Studio when you send it. Business subscriptions check for renewal with Bullfighter Studio. [Security policy](SECURITY.md) · [How the connection works](docs/ARCHITECTURE.md)

## Build from source

Install [Rust](https://rustup.rs), then run the following in a terminal.

```sh
git clone https://github.com/betoxf/Magicinput.git magicinput
cd magicinput
cargo test --locked
cargo build --release --locked
```

[Build the app and contribute](CONTRIBUTING.md) · [Package installers](docs/RELEASING.md) · [Changelog](CHANGELOG.md)

MagicInput is [source-available](LICENSE) under the PolyForm Noncommercial License 1.0.0. [Business use requires a license](PRICING.md). © 2026 Bullfighter Studio.
