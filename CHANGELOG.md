# Changelog

All notable changes to MagicInput are documented here. The project follows [Semantic Versioning](https://semver.org).

## [Unreleased]

### Added

- The Mac's menu bar icon moves: its two squares slide together when MagicInput starts, and when sharing pauses or resumes, from either computer. With **Reduce motion** on in the Mac's Accessibility settings, it stays still.

## [0.13.1] - 2027-01-02

### Added

- **More from Bullfighter Studio** has a card for Teams Chat Backup, which opens its Chrome Web Store page.

## [0.13.0] - 2027-01-02

### Added

- **Copy on your iPhone, paste on the PC.** While you're working on the PC, text and pictures copied on a nearby iPhone, iPad or other Mac go on to the PC's clipboard.
- **Copy on the PC, paste on your iPhone.** What you copy on the PC while the Mac controls it reaches the Mac at once, and from there your other Apple devices through Universal Clipboard.
- **The PC in AirDrop.** The PC has a place of its own in the AirDrop sheet of your iPhone and iPad and in the Mac's AirDrop window. Choose it, and the files drop in from the top of the PC's screen, into Downloads. Your own devices are asked about once and then get straight through. Anyone else has to be accepted every time, and sees the PC only if the Mac's AirDrop is set to Everyone.
- **AirDrop from the PC.** Right-click files in Explorer and choose **Send with AirDrop**. The window shows your Mac and everyone the Mac finds nearby, and the Mac's own AirDrop does the sending.
- Files dragged to the Mac, and screenshots of the PC, have an **AirDrop** button on their card in the corner.
- **Send to PC.** An AirDropped file that stays on the Mac shows up in the corner for a few seconds, where one click sends it on.

### Changed

- Photos AirDropped to the Mac together move on to the PC together, and arrive from the top of the screen.

## [0.12.0] - 2027-01-02

### Added

- **Drag files to the other computer.** Drag them towards the edge that leads there: light comes up as you get closer. Let go, and they fly across to Downloads, which opens with the file selected. Works in both directions, with folders, and while one computer controls the other.
- **Copied pictures, screenshots and files** come along when the pointer crosses, like text, up to 25 MB. Bigger ones can be dragged.
- **Screenshots of the other computer** with the keys you know. While the Mac's keyboard controls the PC, ⌘⇧3 takes the screen, ⌘⇧4 an area and ⌘⇧5 opens the recorder there. From a PC's keyboard, PrtSc, Win+Shift+S and Win+Shift+R do the same on the Mac. The picture is saved in Downloads there and with your own screenshots here, and shows up in the corner, where you can open it or drag it into any app.
- **Report a problem**, at the bottom of the panel and in the menu bar / tray menu, sends a short note to Bullfighter Studio. No account needed, and an email address only if you'd like an answer. It carries the MagicInput and system versions, and nothing else (no names, pairing code or logs). GitHub is still one click away.
- **Update both** downloads a new version on both computers while you keep working. **Restart both** then switches them over, and they reconnect by themselves. Either computer can start it, and each one downloads and verifies its own copy. A Mac update must carry the same Developer ID signature, and a Windows one must match the release's checksum.
- **Pause** replaces the power button while MagicInput runs. It pauses both computers, and either one resumes them. To stop MagicInput from starting at login, right-click its icon.
- Pause, clipboard, the ⌘/Ctrl swap and the update settings are now shared: changing one changes it on both computers.
- A small notice next to the icon tells you about a new version. MagicInput now checks once a day, not only when you open the panel. Checks are on for new installations; existing ones keep their setting.
- **Update on restart** (off by default) installs a new version by itself the next time you sign in. It waits for the following restart if you're using the other computer at that moment.
- `magicinput update` does the same from the command line.
- The service log shows the time (UTC) of each line.

### Fixed

- Moving the pointer quickly from side to side on the other computer no longer sends it home. That gesture now only works when the connection has stalled. Control+Option+Esc (Ctrl+Alt+Esc) always works.
- A mouse sensor that trembles, or a program that moves the pointer or clicks, no longer takes control back from the other computer. Moving or clicking this computer's own mouse still does.
- The Windows panel no longer has pale strips at its sides or ends under the taskbar.
- Settings can no longer be lost if the panel and the service save them at the same moment.

## [0.11.2] - 2026-12-30

Thanks to [@nmb0725](https://github.com/nmb0725), who found, diagnosed and fixed these.

### Fixed

- The background service on a Mac no longer uses a little more memory with every movement, click and key it receives.
- The pointer comes straight back from a Mac whose displays are asleep, instead of getting stuck there. The displays stay off.
- Modifier keys no longer stick when a held key repeats, when both computers cross over at once, or with keyboards and input methods that report modifiers differently. AltGr on a Windows keyboard no longer reaches the Mac as Ctrl and Alt together.
- The Windows panel is readable in light and dark mode, and stays open when you reopen it from the tray.
- A hidden settings panel no longer redraws every second.

## [0.11.1] - 2026-12-28

### Fixed

- Closed settings sheets no longer cast a dark band over the bottom of the Mac and Windows panels.

### Changed

- The panel shows the return shortcut as individual keys and marks an active Business license with a checkmark.
- Spotlight cards on free direct downloads now identify Bullfighter Studio. Business licenses and Microsoft Store installs remain ad-free.

## [0.11.0] - 2026-12-25

### Changed

- A small gap now separates the two computers' screens. Touching the edge or sliding along it no longer switches computers; keep moving and the pointer still crosses instantly. Each computer decides when the pointer leaves its own screen, so update both.
- **The keyboard follows a pointer that crosses back.** Bring the PC's mouse to the Mac and back, and the Mac's keyboard now types on the PC, too (and the other way round). Click or move the Mac's own mouse or trackpad to bring its keyboard back. Both computers need this version. `keyboard_follows_click = false` in the config file turns it off.

### Fixed

- Typing on a computer no longer sends the other computer's mouse home, so you can play or work with the Mac's keyboard and the PC's mouse together. A palm on the trackpad while holding a key doesn't either. Clicking, moving this computer's own mouse, or Control+Option+Esc (Ctrl+Alt+Esc) still does.

## [0.10.1] - 2026-12-20

### Fixed

- Right-click the menu bar or tray icon to quit MagicInput, even while offline. Quitting stops sharing on this computer and preserves pairing and the start-at-login setting.

## [0.10.0] - 2026-12-15

### Added

- Pin **Mouse & trackpad**, **Keyboard**, or both to the paired computer from **Inputs**. Either computer can return them. Both need 0.10.0 or later.
- Personal downloads show a dismissible Spotlight for Usagebar, Universal Computer Use and xAtlas. Hide it for the session or permanently. The artwork ships with the app.

### Fixed

- A held modifier now releases correctly when a borrowed keyboard follows the pointer across the same edge. Delayed input requests can no longer immediately undo a return.
- Recover control with the emergency shortcut or a pointer shake, even when the other computer is unresponsive. Windows clipboard sharing retries when another app briefly holds the clipboard.

## [0.9.1] - 2026-12-14

### Fixed

- MagicInput skips reading or replacing clipboard items that macOS marks as coming from another Apple device. Text received from a paired computer stays on the Mac instead of being relayed through Handoff.
- Clipboard sharing drops stale work after switching computers, disconnecting or turning sharing off.

## [0.9.0] - 2026-12-13

### Added

- Offline display previews and reconnect status, iPad artwork, and an optional **Agents UCU** row. Private agent screens are always excluded from pointer sharing.
- **Check for updates** with optional reminders, a dismissible studio link for personal use and a Privacy sheet. Standard builds send no usage counts.
- A redesigned Mac disk image and an optional Authenticode signing step for the Windows installer.

### Fixed

- Pairing while macOS waits for permissions, including when connecting two Macs. Known Mac peers keep their artwork and shortcuts in Auto and after disconnecting.
- Faster reconnects, separate input queues per session, restored keyboard focus after handoff and a 16 ms limit on late pointer replay.
- Avoid registering a Mac login item on the mounted installer. Build Windows Setup with the correct WebView2 loader on newer Rust toolchains.

### Compatibility

- Connects to 0.8.0. Update machines on 0.7.0 or earlier.

## [0.8.0] - 2026-12-07

### Changed

- **Post-quantum encryption.** Each connection adds an ML-KEM-768 key exchange to the pairing exchange, so traffic recorded today can't be decrypted later with a quantum computer.
- **Hardened device pairing; both computers need this version.** `magicinput status` can't tell whether a nearby computer uses the same code until it connects, so its `nearby` entries drop `same_code` and gain `compatible` (same protocol version).

### Compatibility

- Both computers need this version: it doesn't connect to 0.7.0 or older, and says to update MagicInput on both computers.

## [0.7.0] - 2026-12-02

### Added

- **Two Macs.** MagicInput now links two Macs as well as a Mac and a PC, for when Universal Control won't connect them. Install it on both and pair them the usual way. Between two Macs Ctrl and ⌘ aren't swapped and the "⌘ as Ctrl" tile is hidden, AirDrops stay on the Mac they were sent to (unless `airdrop = "always"`), and `magicinput status` says how to keep Universal Control off the same edge.

### Fixed

- **Settings copied to another Mac** (Migration Assistant, a restored backup) no longer make the two Macs ignore each other as "itself": MagicInput now notices it's on a different Mac and gives it its own id.

## [0.6.2] - 2026-10-25

### Changed

- **Easier to tell the screens apart in the panel.** The other computer shows a look-alike picture instead of a black box: a blue Windows desktop with a taskbar, or a Mac desktop with a menu bar and Dock, with its name small at the bottom. The Mac's main screen shows its Dock, and a PC's own screens get the Windows look too.

## [0.6.1] - 2026-10-25

### Changed

- **New icon:** two overlapping squares, simpler and clearer at small sizes, in the Dock, the menu bar, the Windows tray and the installers.

## [0.6.0] - 2026-10-25

### Changed

- **Each keyboard stays on its own computer.** Once a computer's own keyboard has been used, clicking it with its own mouse no longer pulls the other computer's keyboard over, so clicking on the PC doesn't interrupt typing on the Mac (and the other way round). The keyboards only move with the pointer when it crosses the edge. A computer without a keyboard still borrows the other one's when clicked.
- Opening MagicInput (Spotlight, Finder, the Start menu) brings back a hidden menu bar / tray icon, until it's hidden again from its menu.

### Added

- **AirDrop to the PC.** Files AirDropped to the Mac move on to the PC's Downloads folder (and show in Explorer) when you were working on the PC: the pointer is there, or the PC's own keyboard or mouse was used more recently than the Mac's. Set `airdrop = "always"` or `"never"` in the Mac's config file to change that. They travel encrypted over a connection of their own, so the pointer stays smooth. The first time, macOS asks to let MagicInput access the Downloads folder. Both computers need this version.

### Compatibility

- Connects to computers running 0.5.0 and 0.4.0. They just don't receive AirDrops: files stay on the Mac.

## [0.5.0] - 2026-10-19

### Changed

- **Free for personal use, with every feature.** The trial and the lock from 0.4.0 are gone. The Mac disk image and the Windows setup are on the GitHub releases again, next to the Homebrew zip.
- **Business use needs a license:** $10 a month, $96 a year or $199 once, for all the business's computers, at [bullfighterstudio.com/magicinput](https://bullfighterstudio.com/magicinput#business). A license key is optional in the app (it shows "Business license"); nothing is locked without it.
- **New license:** the [PolyForm Noncommercial License 1.0.0](LICENSE) (free for personal and other noncommercial use). Versions 0.3.0 to 0.4.0 stay under the GPL-3.0.
- Still connects to computers running 0.4.0.

## [0.4.0] - 2026-10-18

### Added

- Free trial and Premium. Every computer gets 14 days; after that, MagicInput shares as long as one of the connected computers has Premium, which unlocks the others. Get it at [bullfighterstudio.com/magicinput](https://bullfighterstudio.com/magicinput) ($10 a month, $96 a year or $199 once, for all your computers) and paste the license key from the download page into the panel (or `magicinput license <KEY>`). Keys are checked offline against the studio's public key; monthly and yearly keys refresh themselves once a day. The Microsoft Store purchase counts as Premium. Protocol 5: update both computers.

- Microsoft Store version: `scripts/package-msix.sh` builds an MSIX package. When MagicInput runs from it, Windows starts it at sign-in and handles the firewall and updates, and the power button turns the startup task on or off. `magicinput` works in a terminal through an app alias. The Store build can't control apps that run as administrator.

## [0.3.1] - 2026-10-18

### Added

- Installers: a signed and notarized Mac disk image (drag MagicInput to Applications) and a Windows setup wizard that installs, updates and starts MagicInput, opens it when done, and adds an uninstaller to Settings → Apps (`/S` installs silently). They're the paid downloads at [bullfighterstudio.com/magicinput](https://bullfighterstudio.com/magicinput).
- Homebrew is back: `brew install --cask betoxf/tap/magicinput` installs MagicInput on a Mac for free.

### Changed

- Updating on Windows: open `magicinput-app.exe` from the new download. After the administrator prompt it replaces the installed copy, restarts MagicInput and opens the new panel, even if the old panel is still open. (Before, it just opened the old panel and kept the old version running.)

## [0.3.0] - 2026-10-18

### Changed

- MagicInput is now open source under the GPL-3.0: anyone can audit it or build it for free. Ready-made, signed installers are sold at [bullfighterstudio.com/magicinput](https://bullfighterstudio.com/magicinput): $10 per device per month, $96 per device per year, or $199 once for 2 devices ([PRICING.md](PRICING.md)). GitHub releases keep the source and the checksums of the official installers. Versions up to 0.2.0 stay under the MIT License.

## [0.2.0] - 2026-10-18

### Added

- The keyboard follows your last click. Click with one computer's own mouse or trackpad (for example into a text field on the PC) and the other computer's keyboard types there too, until you click on the other computer, move its own mouse deliberately, or press Control+Option+Esc (Ctrl+Alt+Esc on the PC). Turn it off with `keyboard_follows_click = false` in the config file. Both computers need this version (protocol 4).

### Fixed

- `magicinput install` on a Mac no longer fails with "Bootstrap failed: 5" when MagicInput is already running (it waits for the old copy to stop).
- `magicinput status` reports a stopped service as not running right away, instead of up to 30 seconds later.

## [0.1.1] - 2026-10-14

### Added

- `magicinput status` (and `--json`): whether MagicInput is installed and running, this computer's pairing code, the connection, other computers running MagicInput nearby (and whether they use the same code), and the next step. On a Mac it also reports when it is waiting for permissions.
- A setup runbook for AI assistants ([docs/AI_SETUP.md](docs/AI_SETUP.md)), with `AGENTS.md` and `llms.txt` pointing to it, and a copy-paste prompt in the README.
- With Homebrew, `magicinput` is available as a command in the terminal.

### Fixed

- Using the controlled computer's own mouse or keyboard now reclaims control, so its pointer can cross back to the other computer. A deliberate movement (more than 24 points within half a second), click, or key press brings control home; small accidental mouse movements do not.
- Release binaries remap build paths to remove the build machine's username and local source paths.

## 0.1.0 - 2026-10-14

First public release (superseded by 0.1.1; its downloads were withdrawn).

### Added

- Share one keyboard and mouse between a Mac and a Windows PC, in both directions: push the pointer off the edge of one screen and keep going on the other.
- **Auto** mode (push firmly past the left or right edge) and an exact arrangement: drag the other computer next to your displays; the pointer crosses only where the screens touch, at the matching position. The arrangement syncs between the two computers.
- Move a Mac's extra displays (an iPad in Sidecar, external monitors) from the arrangement.
- Text clipboard sharing, Ctrl ⇄ ⌘ swapping, pointer and scroll speed.
- Automatic discovery on the local network, pairing codes, and end-to-end encryption (Noise, ChaCha20-Poly1305). Connections from outside the local subnet are refused.
- Smooth pointer over Wi-Fi: late updates are replayed as a short glide instead of a jump.
- Settings panel that drops from the menu bar / notification area icon (optional), with frosted glass, live display wallpapers and a pairing sheet.
- Starts at login (macOS LaunchAgent, Windows scheduled task with administrator rights), with a Start menu entry on Windows.
- Signed and notarized universal macOS app; Windows build with its own icon.


[0.13.1]: https://github.com/betoxf/Magicinput/releases/tag/v0.13.1
[0.13.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.13.0
[0.12.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.12.0
[0.11.2]: https://github.com/betoxf/Magicinput/releases/tag/v0.11.2
[0.11.1]: https://github.com/betoxf/Magicinput/releases/tag/v0.11.1
[0.11.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.11.0
[0.10.1]: https://github.com/betoxf/Magicinput/releases/tag/v0.10.1
[0.10.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.10.0
[0.9.1]: https://github.com/betoxf/Magicinput/releases/tag/v0.9.1
[0.9.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.9.0
[0.8.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.8.0
[0.7.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.7.0
[0.6.2]: https://github.com/betoxf/Magicinput/releases/tag/v0.6.2
[0.6.1]: https://github.com/betoxf/Magicinput/releases/tag/v0.6.1
[0.6.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.6.0
[0.5.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.5.0
[0.4.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.4.0
[0.3.1]: https://github.com/betoxf/Magicinput/releases/tag/v0.3.1
[0.3.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.3.0
[0.2.0]: https://github.com/betoxf/Magicinput/releases/tag/v0.2.0
[0.1.1]: https://github.com/betoxf/Magicinput/releases/tag/v0.1.1
