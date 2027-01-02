# Using MagicInput

[Install and pair both computers](../README.md#quick-start) before arranging the displays.

## Displays and input

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/how-it-works-dark.png">
  <img src="../images/how-it-works.png" alt="Crossing from a MacBook through a Sidecar display to a PC" width="880">
</picture>

- **Auto** lets you cross by pushing past the left or right edge. Drag the other computer to pin it above, below or beside your screens. The pointer then crosses only where the screens touch.
- **Crossing** is instant, with a small gap between the screens: just touching the edge or sliding along it keeps you where you are. Update both computers to get this in both directions.
- **Sidecar** adds an iPad as a display of your Mac. Drag it to line it up with your other screens. The iPad needs no separate app.
- **Clipboard** shares copied text, pictures and files. The two sliders adjust incoming pointer and scrolling speed on this computer.
- **Menu bar** or **Tray icon** keeps the panel handy. Reopen MagicInput from Applications or the Start menu if you hide the icon.
- To stop sharing on this computer, right-click the icon and choose **Quit MagicInput** on Mac or **Exit MagicInput** on Windows. Reopen the app to resume. Quitting preserves your pairing and start-at-login setting.

A deliberate local mouse movement or click returns control to that computer. Typing doesn’t, so you can use the Mac’s keyboard together with the PC’s mouse, or the reverse. When that mouse crosses back, the keyboard follows it. Click or move the local mouse to bring the keyboard back. If a computer has no keyboard, clicking a text field with its mouse lets you type there with the other computer’s keyboard. After you use a local keyboard, clicking no longer moves the other one. Keyboards then only follow a pointer that crosses. To keep each keyboard on its own computer in both cases, set `keyboard_follows_click = false` in the configuration file on both computers.

## Pin inputs

Use devices exclusively on the other computer without moving their cables, receivers or Bluetooth connections. Both computers need MagicInput 0.10.0 or later.

1. Open **Inputs** on the computer the devices are attached to. Check the destination name.
2. Select **Mouse & trackpad**, **Keyboard**, or both. Click **Pin inputs**.
3. To finish, click **Return all inputs** on either computer, or press **Control + Option + Esc** on Mac or **Ctrl + Alt + Esc** on Windows. Disconnecting also ends the session. Reconnecting starts in automatic mode.

For a Logitech mouse plugged into your Windows PC, select **Mouse & trackpad** on the PC. The mouse controls the Mac’s existing pointer, and the PC keyboard stays on Windows. For the reverse, select both groups on the Mac to use its trackpad and keyboard on Windows. You can also send inputs in both directions at once.

While anything is pinned, automatic edge switching and keyboard sharing by click pause on both computers. Unselected inputs stay local. The receiving computer can still use its own devices. Pinning alone does not copy the clipboard or move AirDrop files.

Each choice applies to the whole group on that computer. Two mice attached to the same PC travel together. Trackpads support movement, clicks, dragging and scrolling. MagicInput sends desktop events. The other computer won't see a new Bluetooth or USB device or receive native multi-finger gestures such as pinch to zoom.

## Move files, pictures and screenshots

**Drag** files or folders towards the edge where the other computer is. Light comes up at the edge as you get closer. Let go at the edge, and they land in the other computer's Downloads folder, which opens with the first one selected. This also works for files on the computer you're controlling. The MagicInput icon has to be on for it. Only files let go right at the edge, next to the light, are sent.

**Copy** a screenshot, a picture or files on one computer, move the pointer to the other one and paste. Together they can be up to 25 MB. Pictures paste into apps, files into Finder or Explorer. The **Clipboard** button turns this off along with copied text.

The first time, macOS may ask whether MagicInput can use files in your Desktop, Documents or Downloads folder. Both computers need this version. An older one still takes dragged files, one by one.

## Screenshots of the other computer

While your keyboard is on the other computer, its usual screenshot keys work on that one:

| | Mac keyboard | PC keyboard |
| --- | --- | --- |
| The whole screen | ⌘⇧3 | PrtSc |
| An area | ⌘⇧4 | Win+Shift+S |
| Record the screen | ⌘⇧5 | Win+Shift+R |

The other computer uses its own tool, so choose the area or start the recording there. The result is saved in its Downloads folder and comes here, too: with your own screenshots, and for a few seconds in the corner. Click the picture to open it, drag it into a folder or any app, or push it aside. Press Esc to cancel.

Recording needs Windows 11. On a Mac, the picture arrives faster if MagicInput is allowed under **Privacy & Security → Screen & System Audio Recording**; without it, the Mac's own screenshot arrives once its thumbnail is gone. Both computers need this version.

## Pause, update and restart both computers

The button at the top of the panel pauses sharing on both computers. The pointer and keyboard go home and nothing crosses over until you press play on either one. They stay connected in the meantime.

When there's a new version, **Update both** gets it ready on both computers. Nothing stops while it downloads. **Restart both** installs it, and they reconnect within seconds. If one of them can't update, the other still does, and **Try again** works from either side.

Both computers need this version for that. An older one keeps working, but updates separately, and only its crossings are paused.

To turn MagicInput off completely, right-click its icon and choose **Turn Off and Don’t Start at Login** (**at Sign-in** on Windows). **Quit** stops it until you open it again or sign in.

## If the pointer gets stuck

On the computer whose mouse or trackpad you’re using, press **Control + Option + Esc** on Mac or **Ctrl + Alt + Esc** on Windows. On the Mac, hold the shortcut for a second if a quick press doesn’t work. If the connection to the other computer stalls, you can also shake the mouse or swipe the trackpad briskly from side to side, making five broad strokes. Otherwise shaking does nothing special, so you can wiggle the pointer to find it. Both ways back work locally. After an emergency return, crossing pauses for two seconds.

If a Windows app confines the cursor to its window, repeated blocked moves can return control automatically. MagicInput leaves the app’s mouse restrictions in place.

## Copying text between computers

Copy plain text, move the pointer back across the shared edge, then paste. Windows may take a moment to finish a copy. If the previous text appears, copy the selection again before crossing back. MagicInput recognizes a new copy even when the text is identical.

## Copy and paste with an iPhone or iPad

Your Mac is the bridge, through Apple's own [Universal Clipboard](https://support.apple.com/en-us/102430). The devices need the same Apple Account, with Wi-Fi, Bluetooth and Handoff on. MagicInput needs no app on the iPhone.

- **iPhone to PC:** move the pointer to the PC and copy on the iPhone, in either order. Text and pictures arrive on the PC a moment later. Paste with Ctrl+V.
- **PC to iPhone:** copy on the PC while the Mac's keyboard and mouse are there, then paste on the iPhone within about two minutes.

While you're working on the Mac, MagicInput leaves iPhone copies to the app you paste in. Between two Macs nothing goes on to other devices: each Mac has its own Universal Clipboard. To keep PC copies on the Mac, turn off **Clipboard** in MagicInput or Handoff in **System Settings → General → AirDrop & Handoff**.

If “Pasting from iPhone” stalls, bring the devices close together, copy again and paste promptly. You can turn off **Clipboard** in MagicInput to test Apple’s transfer separately while continuing to share the mouse and keyboard.

## AirDrop

Windows can't use AirDrop by itself, so the Mac lends a hand. Both computers need 0.13 or later, and the MagicInput icon has to be on.

**To the PC.** Share something on your iPhone or iPad, tap **AirDrop** and choose the PC by its name, under **Other Devices**. The Mac's AirDrop window has it, too. The files drop in from the top of the PC's screen, into Downloads. iPhone photos arrive as JPEG.

The first time one of your own devices sends something, a card at the top asks: click **Accept**. After that it gets straight through. Links always ask. Anyone else's device has to be accepted every time.

The PC shows up while it's connected to the Mac. Your own devices, with the Mac's Apple Account, always see it. Others see it only if AirDrop on the Mac is set to **Everyone**. MagicInput learns which account is yours when you open AirDrop on the Mac. Until then every device nearby sees the PC, and every offer asks.

**From the PC.** Right-click one or more files and choose **Send with AirDrop** (on Windows 11 under **Show more options**). Choose the Mac itself, or one of the devices it finds nearby. The Mac opens its own AirDrop window for that and closes it afterwards. Folders go to other devices as a zip file.

A folder shared from the Mac's Finder fails: macOS doesn't pass on what's in it. Drag it over the edge to the PC instead.

**To the Mac.** When you AirDrop to the Mac while you're working on the PC, the files move on to the PC. If you were using the Mac, they stay there and show up in the corner for a few seconds: click **Send to PC** to send them on.

Between two Macs, files stay where you sent them. In the Mac's config file, `airdrop = "always"` moves every file on to the other computer. `airdrop = "never"` keeps them on the Mac and takes the PC out of AirDrop.

<img src="../images/airdrop-to-pc.png" alt="AirDrop to a Mac and forward to a Windows PC" width="720">

## Pairing

Use the link icon on both computers. Enter the first computer's code on the second. Keep your pairing code private.

<img src="../images/pairing.png" alt="Pairing sheet and code entry field" width="380">

## Command line

On Mac, use `/Applications/MagicInput.app/Contents/MacOS/magicinput` or the Homebrew command `magicinput`. On Windows, the installer puts `magicinput.exe` in `%LOCALAPPDATA%\Programs\magicinput`.

| Command | What it does |
| --- | --- |
| `magicinput` | Open the settings panel |
| `magicinput pair [CODE]` | Make a new pairing code, or use the other computer's |
| `magicinput side auto\|left\|right\|top\|bottom` | Where the other computer is (auto by default) |
| `magicinput peer <address>` | Connect to a fixed address if discovery doesn't work (`auto` to undo) |
| `magicinput install` / `uninstall` | Start (or stop starting) at login |
| `magicinput status [--json]` | Installed? Running? Pairing code, connection, computers nearby, license, and the next step |
| `magicinput license [KEY]` | Show the license, or activate a business license key |
| `magicinput config` | Show settings and where they're stored |
| `magicinput run` | Run the background service in the foreground (for debugging) |

The output of `status` and `config` can contain private values. Redact them before posting logs or screenshots. If both computers are on the same subnet and discovery is blocked, set `magicinput peer <address>` to the other computer’s local address. Use `magicinput peer auto` to restore discovery.
