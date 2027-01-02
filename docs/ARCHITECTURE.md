# Architecture

MagicInput is one Rust code base that builds the same program for macOS and Windows.

## Processes

| Process | What it does | When it runs |
| --- | --- | --- |
| Service (`magicinput run`; `magicinputw.exe` on Windows) | Captures and replays input, talks to the other computer, applies settings live. | Always, from login (LaunchAgent on macOS, scheduled task on Windows). |
| Settings panel (`MagicInput.app` / `magicinput-app.exe`) | The panel and the optional menu bar / tray icon. | Only while open, or while the icon is turned on. |

The two share two small files in the configuration folder (`~/Library/Application Support/magicinput/` or `%APPDATA%\magicinput\config\`):

- `config.toml`: settings and pairing code. The panel writes it; the service notices within a second and applies it without reconnecting (a new pairing code re-advertises and reconnects).
- `status.toml`: what the service is doing (connected computer, screens, who is in control), refreshed every few seconds for the panel.

On Windows the panel is a separate executable so the service never loads the web engine (WebView2).

## Service internals

```text
 platform capture ──> core (state machine) ──> net writer ──> TCP + Noise ──> other computer
 (event tap / hooks)        │                                                     │
                            └── platform inject <── core <── net reader <─────────┘
```

- **Platform** (`src/platform/`): macOS uses a Quartz event tap to see input and `CGEventPost` to replay it; Windows uses low-level keyboard/mouse hooks and `SendInput`. Events MagicInput injects are tagged so its own hooks ignore them.
- **Core** (`src/core.rs`): each computer is either *local*, *controlling the other* or *being controlled*. It detects the crossing edge (with a small gap between the screens, see `EdgePush`; the computer showing the pointer decides), hides and freezes the local pointer while forwarding, tracks the remote pointer, releases held keys and buttons when control moves, and swaps Ctrl/⌘ between Mac and Windows. While both are local, a click with one computer's own mouse claims the keyboard: it sends `Focus`, and the other computer forwards its keys there until it is clicked itself or its own mouse moves deliberately. The same happens when a pointer crosses back over the edge: the keyboard of the computer it leaves goes along. Typing on a controlled computer stays there and leaves the pointer alone; only its own mouse or the emergency shortcut takes control back.
- **Pinned inputs** (`src/core/pinning.rs`) let each side send its own pointer, keyboard or both. While any pin is active, both sides suspend automatic switching. The hooks suppress the selected groups locally. Incoming movement starts at the current cursor and stays inside the user displays. Pins leave the desktop cursor visible so both sides can use each other's pointer. The panel submits a one-time `input_request` in the config using a ticket from the service status. Applying it or using the emergency shortcut changes the ticket. Each connection gets a new ticket, so a saved request cannot redirect input on reconnect.
- **Geometry** (`src/geom.rs`): multi-display edges, entry points and the arrangement. An arrangement is stored in the coordinates of the computer it was made on and mirrored for the other one.
- **Keys** (`src/keymap.rs`): macOS key codes and Windows scan codes are translated through USB HID usages, so each computer applies its own keyboard layout.

## Protocol

After the handshake both sides exchange `Hello` (name, OS, protocol version, screens, arrangement). Then:

| Message | Meaning |
| --- | --- |
| `Enter { ratio, side }` / `Leave { ratio }` | Control crosses over / back, at a position along the edge. A `Leave` caused by the pointer crossing the edge, not by the target's own mouse, carries an `edge` suffix after the postcard value, which older readers ignore. |
| `Move { dx, dy, t }` | Relative pointer movement in logical points, with the sender's timestamp. |
| `Button`, `Wheel`, `Key { hid }` | Clicks, scrolling (Windows wheel units), keys as USB HID usages. |
| `Clipboard { text }` | Copied text, sent when control moves, and by a controlled computer as soon as something is copied there. A controlling Mac also sends what a nearby Apple device offers through Universal Clipboard. |
| `Focus` | The sender was clicked with its own mouse, or its pointer just came back over the edge: send your keys here. |
| `Pin` | The sender is dedicating the named input groups to the receiver. An empty selection releases them. |
| `ReturnInputs` | Stop lending inputs. Either computer can end pinning, and only the source can start it. |
| `Layout` | The arrangement changed; the newest one wins. |
| `Ping` | Keep-alive every second when idle; a silent link is dropped after 5 s. |
| `Link` | Looking after both computers from either one: `About` (version and update progress), `Settings` (pause and the other shared settings, each with the time it changed; the newest wins), `Update`, `Restart` and `Screenshot`. `Carry` opens a file connection. |
| `Offer`, `Answer`, `Data`, `Received` | A file AirDropped to the Mac, on a connection of its own (opened with `Offer` instead of a hello, so a big file never holds up the pointer). The PC takes it if the Mac's user is working on the PC, or if the PC was used more recently; the Mac removes its copy after `Received`. Between two Macs files are only offered with `airdrop = "always"`, since each Mac receives AirDrop itself. |
| `Link::Offered`, then `Link::Carry` | Mac to PC: a nearby Apple device chose the PC in AirDrop (`src/circle.rs` plays the receiving device). Answered by whoever uses the PC, then the files follow on the same connection. |
| `Link::AirDrop`, `Look`, `Nearby`, `Choice` | PC to Mac: files for AirDrop. The Mac opens its AirDrop window, reports who's in it, and clicks on the one the PC chooses. |

Pinning is an optional protocol 7 extension. The encrypted `Hello` carries a `pin1` suffix after the postcard value. Existing readers ignore trailing bytes. The new message variants follow all existing variants, and the service uses them only with a peer that advertised the extension.

Copied pictures and files, and files dragged over the edge, use a file connection, too. It opens with `Link`'s `Carry` (what they're for, relative names and sizes) instead of a hello, and the contents follow as `Data` (`src/net/files.rs`). Names are cleaned on arrival and can't lead out of the folder. Everything is saved to a hidden folder first and moved into place at once. Copies are limited to 25 MB and refused while sharing is paused or the clipboard is off.

`Link`'s `Screenshot` asks the controlled computer for one (`src/shot.rs`). It uses the system's own tools, saves the result to Downloads and sends it back as a `Carry`. The keys never reach the other computer.

The service notices when files are held near the edge and tells the panel process, which draws the light and takes the drop (`src/ui/flight.rs`, `flight.html`). It sends the files itself; on the other side the service receives them and passes the progress to its panel. On Windows the panel runs as administrator, where Explorer can't drop files the usual way, so an almost invisible window takes them as `WM_DROPFILES`.

`Link` needs no negotiation: it travels as a `Ping` followed by `link` and the message, so older versions take it for a keep-alive, and a message from a later version is skipped. `Update` and `Restart` name no version, address or file. The receiver looks up the newest release itself, downloads it from GitHub and verifies it like any other update (`src/update.rs`), so the other computer can only ask for the official release, never choose what gets installed.

Updating runs in a process of its own, `magicinput update`, started by the service. It first gets the release ready, and with `--restart` installs it. Progress is kept in `update.toml` next to the settings; the service passes it on. On a Mac the new app must carry our Developer ID signature before it replaces the old one. On Windows, Setup is compared with the release's checksum again right before it runs, in a scheduled task of its own, so that stopping the service can't take Setup down with it.

Each connection has its own outgoing queue. Its writer merges consecutive moves and releases the encryption lock before writing to the socket. Disconnecting closes that session's queue and clears pending replay so old input cannot cross into a new session.

On-time input is applied immediately. Late movement and the input behind it are replayed in order. The receiver smooths a burst at twice its original speed or faster, scheduling at most 16 ms of delay across the burst. Absolute deadlines keep timer slippage from accumulating across moves.

## Discovery and security

The dialer wakes when a usable address appears or changes, pairing settings change, or the active connection ends. It spaces rapid attempts by at least 250 ms between scans and falls back to a three-second retry while offline. The five-second timeout for silent links is separate.

- Each computer advertises `_magicinput._tcp` over mDNS with a random id (on a Mac tied to a hashed hardware UUID, so settings copied to another Mac get a new id there), its name and the protocol version (`id`, `n`, `v`); nothing derived from the pairing code. It dials other MagicInput computers with the same protocol version (up to 16) and lets pairing decide whether they belong together. Of two peers, the one with the smaller id dials.
- Connections run over TCP (port 24842, `TCP_NODELAY`; on macOS marked as interactive traffic for Wi-Fi). Each side first sends `MagicInp` plus its protocol version, so a computer on another version gets a clear "update MagicInput on both computers" error. Then both run symmetric SPAKE2 (Ed25519, identity `magicinput/pake/v<version>`) on the normalized pairing code, with an ML-KEM-768 exchange in the same two messages: the dialer appends a fresh encapsulation key to its SPAKE2 message, and the listener reads it before answering with its SPAKE2 message plus the ciphertext. HKDF-SHA256 of the SPAKE2 key and the ML-KEM shared secret, salted with the transcript so far, becomes the pre-shared key for Noise `NNpsk0_25519_ChaChaPoly_BLAKE2s`, which also takes the transcript as its prologue and carries all further traffic. With different codes the Noise handshake fails.
- Pairing attempts are paced per address in both directions: four in a row, then a wait that doubles up to ten seconds (forgotten after ten quiet minutes, cleared on success or when the local code changes). Incoming attempts from addresses that never paired also share a budget of 30 per minute, and at most 8 incoming connections pair at once.
- Only addresses in the subnet of one of the computer's own network interfaces are accepted or dialed; CGNAT/Tailscale ranges are excluded.

## Settings panel

A borderless window with system glass (vibrancy on macOS, acrylic on Windows) hosting a small web page (`src/ui.html`). It is shown only once drawn, attaches under the tray icon, closes on click-away or Esc, and is kept hidden for reuse while the icon is on. On macOS the menu bar icon is a live vector image composed from SF Symbols; display names and wallpapers come from AppKit, and displays are moved with Core Graphics display configuration.

## Footprint

Idle, the service uses about 0.1% CPU and 12–20 MB of memory. The settings panel uses tens of megabytes only while it's open.
