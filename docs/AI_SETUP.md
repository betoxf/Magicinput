# Setting up MagicInput: a runbook for AI assistants

You are helping someone share one keyboard and mouse between their **Mac** and their **Windows PC** (or between two **Macs**) with MagicInput. Follow these steps on the computer you are running on. Every step has a command you can run and a way to check it worked. Keep your messages to the person short and concrete.

**What only the person can do** (ask them, then wait and re-check):

- On a Mac: turn on two privacy switches (Accessibility and Input Monitoring).
- On Windows: accept one administrator (UAC) prompt.
- Tell you the other computer's pairing code, unless you can run commands on both computers (for example over SSH).

**Rules:** don't post the pairing code anywhere public, don't turn the firewall off, and ask before changing network settings.

---

## 1. Which computer is this?

| Check | macOS | Windows |
| --- | --- | --- |
| Command | `uname -s` prints `Darwin` | In PowerShell, `$env:OS` prints `Windows_NT` |

Both computers must be on the **same local subnet**. One can use Wi-Fi and the other Ethernet. Confirm that neither is on an isolated guest network. A VPN connection alone is insufficient.

## 2. Install

MagicInput is free for personal use, with every feature; a business needs a license (step 5).

### macOS (13 Ventura or newer)

With Homebrew (check with `command -v brew`):

```bash
brew install --cask betoxf/tap/magicinput
```

Without Homebrew, use the notarized disk image. Run this in Bash on the Mac.

```bash
(
  set -e
  work=$(mktemp -d)
  curl -fsSL -o "$work/MagicInput.dmg" https://github.com/betoxf/Magicinput/releases/latest/download/MagicInput.dmg
  spctl --assess --type open --context context:primary-signature "$work/MagicInput.dmg"
  hdiutil attach -readonly -nobrowse -quiet -mountpoint "$work/disk" "$work/MagicInput.dmg"
  trap 'hdiutil detach -quiet "$work/disk"' EXIT
  spctl --assess --type execute "$work/disk/MagicInput.app"
  ditto "$work/disk/MagicInput.app" /Applications/MagicInput.app
)
```

Or build it from source (a few minutes; needs the Xcode Command Line Tools):

```bash
xcode-select -p >/dev/null || xcode-select --install
command -v cargo >/dev/null || curl -fsSL https://sh.rustup.rs | sh -s -- -y; . "$HOME/.cargo/env"
git clone https://github.com/betoxf/Magicinput.git ~/Magicinput && cd ~/Magicinput
./scripts/bundle-mac.sh && ditto dist/MagicInput.app /Applications/MagicInput.app
```

A build without a Developer ID certificate is signed ad hoc, so macOS asks for the permissions again after each rebuild.

Then start it at login and right away:

```bash
MI=/Applications/MagicInput.app/Contents/MacOS/magicinput
"$MI" install
```

**Permissions (the person must do this).** macOS asks for them automatically; open the right pages to help:

```bash
open "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
open "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
```

Tell the person: *"In System Settings → Privacy & Security, turn on **MagicInput** under **Accessibility** and under **Input Monitoring**. If it isn't listed, click + and choose Applications → MagicInput."* MagicInput starts working by itself as soon as both are on. Wait for it:

```bash
until "$MI" status --json | grep -q '"service": "running"'; do sleep 3; done; echo ready
```

### Windows (10 or 11 on x64, 11 on Arm)

The standalone EXE is unsigned. Check its hash against the release before requesting elevation. The person must approve the Windows prompt. Setup runs silently with `/S`.

```powershell
$base = 'https://github.com/betoxf/Magicinput/releases/latest/download'
$work = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString())) -ErrorAction Stop
$setup = Join-Path $work.FullName 'MagicInput-Setup.exe'
$sums = Join-Path $work.FullName 'SHA256SUMS.txt'
Invoke-WebRequest "$base/MagicInput-Setup.exe" -UseBasicParsing -OutFile $setup -ErrorAction Stop
Invoke-WebRequest "$base/SHA256SUMS.txt" -UseBasicParsing -OutFile $sums -ErrorAction Stop
$hash = (Get-FileHash -LiteralPath $setup -Algorithm SHA256 -ErrorAction Stop).Hash
if ((Get-Content -LiteralPath $sums -ErrorAction Stop) -notcontains "$hash  MagicInput-Setup.exe") {
    throw 'Setup does not match the release checksum. Stop and download the release again.'
}
$install = Start-Process -FilePath $setup -ArgumentList /S -Verb RunAs -Wait -PassThru -ErrorAction Stop
if ($install.ExitCode -ne 0) { throw "Setup failed with exit code $($install.ExitCode)" }
$MI = "$env:LOCALAPPDATA\Programs\magicinput\magicinput.exe"
& $MI status
```

To build the Windows version from source instead, follow [CONTRIBUTING.md](../CONTRIBUTING.md) (on a Mac, `./scripts/package-windows.sh` builds it into `dist/windows`), copy that folder to the PC and, in it, run `Start-Process .\magicinput.exe -ArgumentList install -Verb RunAs -Wait`.

`Start-Process ... -Verb RunAs` shows an administrator prompt: tell the person to click **Yes**. Either way MagicInput ends up in `%LOCALAPPDATA%\Programs\magicinput`, starts now and at every login, gets a Start menu entry and is allowed through the firewall on private networks. To update, run the same lines again with the new version; settings are kept.

## 3. First or second computer?

```bash
"$MI" status --json        # PowerShell: & $MI status --json
```

The output looks like this:

```json
{
  "installed": true,
  "service": "running",
  "pairing_code": "K7QP-3MZD",
  "connected_to": null,
  "role": "first",
  "nearby": [],
  "next_step": "This is the first computer. ..."
}
```

| `role` | Meaning | What to do |
| --- | --- | --- |
| `first` | No other computer running MagicInput was found. | Have the person open MagicInput on the other computer and enter this computer's pairing code. |
| `second` | Another computer runs MagicInput (`nearby`) but isn't connected. Whether it uses the same code is only known once they connect. | Get that computer's code and pair this one with it (below). |
| `paired` | Already connected (`connected_to`). | Skip to step 5. |

`next_step` always says the next thing to do in plain words. `service` is `running`, `waiting_for_permission` (Mac permissions, step 2) or `not_running` (run `install` again).

## 4. Pair

Both computers need the **same** code. Get the code from the computer that already has MagicInput running:

- **If you can run commands on both computers:** run `magicinput status --json` on the other one and read its `pairing_code`.
- **Otherwise, ask the person:** *"On your other computer, open MagicInput (menu bar / Start menu), click the link icon at the top, and tell me the code under 'This computer's code'."*

Then, on this computer:

```bash
"$MI" pair K7QP-3MZD       # PowerShell: & $MI pair K7QP-3MZD
```

The running service picks up the new code within a second and reconnects; no restart needed.

## 5. Business license (only for business use)

MagicInput is free for personal use and nothing is locked. If it's for a business, it needs a license (bullfighterstudio.com/magicinput, one license covers all the business's computers). If the person has the license key from their download page, activate it on each computer:

```bash
"$MI" license <KEY>          # PowerShell: & $MI license <KEY>
```

`magicinput status` shows the license. If it's for work and they have no license, tell them: *"MagicInput is free for personal use; for business use it needs a license from bullfighterstudio.com/magicinput."*

## 6. Check the connection

```bash
until "$MI" status --json | grep -q '"connected_to": "'; do sleep 3; done; "$MI" status
```

PowerShell:

```powershell
while (-not ((& $MI status --json | Out-String | ConvertFrom-Json).connected_to)) { Start-Sleep 3 }; & $MI status
```

Usually this takes a few seconds. After a few attempts with a wrong code, the computers wait up to ten seconds between tries, so give it half a minute after pairing. If it still hasn't connected, see Troubleshooting.

## 7. Tell the person how to use it

- *"Push the pointer firmly past the left or right edge of the screen and it continues on the other computer. Your keyboard follows it, and copied text comes along."*
- *"If the other computer has no keyboard, yours follows your last click: click into a field with its own mouse and keep typing on this keyboard."*
- *"You can use one computer's keyboard with the other one's mouse: typing doesn't send the mouse back. When that mouse crosses back, the keyboard goes along; click or move this computer's own mouse to bring it home."*
- *"To make it exact, open MagicInput and drag the other computer to where it really sits under Displays. You can also move your iPad there."*
- *"To bring the pointer home, press Control+Option+Esc on the Mac or Ctrl+Alt+Esc on the PC. If the connection stalls, shaking the mouse side to side with five broad, quick strokes works too."*

If the person tells you where the other screen is, you can pin it without the panel: `magicinput side left` (or `right`, `top`, `bottom`; `auto` to undo).

---

## Troubleshooting

| Symptom (from `status --json`) | Fix |
| --- | --- |
| `service: "waiting_for_permission"` (Mac) | The person still needs to turn on MagicInput under Accessibility **and** Input Monitoring (step 2). |
| `service: "not_running"` | Run `install` again. On Windows check the task: `schtasks /query /tn magicinput`. |
| `nearby` is empty on **both** computers | Confirm both computers share a local subnet. If they do and discovery is blocked, use `magicinput peer <other-local-address>`. A fixed address cannot cross subnets. |
| `nearby` shows the other computer, both show the same `pairing_code`, but `connected_to` stays empty after half a minute | Usually the Windows firewall. In PowerShell run `Get-NetConnectionProfile`; if the network is `Public`, MagicInput's rule (private networks) doesn't apply. Ask the person before changing it: `Set-NetConnectionProfile -InterfaceAlias "<name>" -NetworkCategory Private`. |
| `nearby` shows the other computer and the two `pairing_code`s differ | Pair again (step 4) using the other computer's code. |
| `nearby` shows `compatible: false` | The other computer runs a different version of MagicInput: update MagicInput on both computers. |
| Connected, but the pointer doesn't cross | In Auto mode push **firmly**. With a pinned arrangement the pointer only crosses where the screens touch in Displays. |
| Can't click into some Windows apps | Apps running as administrator need MagicInput to have admin rights too; the installer sets that up. Reinstall with the admin prompt accepted. |
| Two Macs: the pointer jumps to the other Mac through Universal Control too, or fights at the edge | On both Macs, turn off Universal Control: System Settings → Displays → Advanced → **Allow your pointer and keyboard to move between any nearby Mac or iPad**. |
| Two Macs on the same network, but `nearby` is empty on both | The settings may have been copied from one Mac to the other (Migration Assistant or a backup), so both have the same `id` and each ignores the other as itself. On one Mac, delete the `id` and `machine` lines from the config file (`magicinput config` shows where), then run `install` again. Settings copied after this version get a new id by themselves. |
| Pointer stutters over Wi-Fi | Compare with Ethernet on the same local network to isolate wireless delays. |

The service log is `~/Library/Application Support/magicinput/magicinput.log` on the Mac and `%APPDATA%\magicinput\config\magicinput.log` on Windows.

## Uninstall

```bash
"$MI" uninstall            # stops it and removes it from login
brew uninstall --cask magicinput   # if installed with Homebrew; otherwise delete /Applications/MagicInput.app
```

On Windows, uninstall MagicInput from Settings → Apps (or run `& "$env:LOCALAPPDATA\Programs\magicinput\Uninstall MagicInput.exe" /S`). Without the setup, run `& $MI uninstall` as administrator, then delete `%LOCALAPPDATA%\Programs\magicinput` and the Start menu entry.
