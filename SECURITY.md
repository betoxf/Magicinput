# Security policy

MagicInput sees and replays keyboard and mouse input, and moves clipboard contents and files between two computers, so security reports are handled privately.

## Supported versions

| Version | Support |
| --- | --- |
| Latest release | Security fixes and investigation |
| Older releases | Best effort; upgrade may be required |

## Reporting a vulnerability

Do not open a public issue for a suspected vulnerability. Use GitHub's private vulnerability reporting from the repository **Security** tab. If that isn't available, contact the repository owner privately through their GitHub profile before sharing details.

Include the MagicInput, macOS and Windows versions, your network setup, reproduction steps, the expected security boundary, what you observed, and a minimal proof of concept. Never send real pairing codes or captured traffic from your own computers.

## Security boundaries

- There is no MagicInput server; the two computers talk directly. Update checks and downloads go to GitHub, and a note under **Report a problem** goes to bullfighterstudio.com only when someone sends it.
- The paired computer can put files into Downloads and onto the clipboard. It can't choose another folder or overwrite anything.
- While a PC is connected, the Mac takes AirDrop connections for it, from nearby devices and the local network. It tells the PC's name to devices that present the Mac's own Apple Account, and to everyone nearby if the Mac's AirDrop is set to Everyone or its account isn't known yet. Presenting an account isn't proof of it, since a device shows it to every receiver around. So someone has to click **Accept** on the PC, every time for other people's devices. One of the owner's devices is asked about once. MagicInput then remembers a hash of the token that the device sends along with files, which only receivers it has sent something to have seen, and lets it through by that. Such a receiver could pass for the device and put files into Downloads, but not open them. The list is `airdrop_devices` in the Mac's config file. Files pass through a temporary folder on the Mac. `airdrop = "never"` in the Mac's config file turns this off.
- Something copied on a PC is put on the Mac's clipboard like a copy made there, so Apple's Universal Clipboard offers it to devices nearby with the same Apple Account. Turn off **Clipboard** in MagicInput, or Handoff on the Mac, to prevent that.
- Pairing uses a password-authenticated key exchange (symmetric SPAKE2 over Ed25519, bound to the protocol version). The pairing code is never transmitted, and recording a connection doesn't let anyone test guesses of the code offline: each connection attempt can check at most one guess.
- Alongside it, the computers run a post-quantum key exchange (ML-KEM-768, FIPS 203, a fresh key pair for every connection). The SPAKE2 key and the ML-KEM shared secret together, through HKDF-SHA256 over the exchange transcript, are the pre-shared key of the Noise protocol (`Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s`) that encrypts everything afterwards. Without the code a device can't complete the handshake.
- Recorded traffic stays secret even against a future quantum computer: reading it would take breaking ML-KEM as well as the elliptic-curve exchanges (SPAKE2 and X25519). Pairing itself is still authenticated with elliptic curves (SPAKE2), which protects against someone impersonating a computer today; that part isn't post-quantum, and no standard post-quantum password exchange exists yet.
- Discovery (mDNS) advertises only a random computer id, the computer's name and the protocol version; nothing derived from the pairing code.
- Failed pairing attempts are paced: a few per address, then a growing wait between attempts, plus an overall limit per minute for addresses that never paired. Failed attempts are logged without the code.
- Only peers on the same local subnet are accepted or dialed; connections from the internet, VPNs and Tailscale addresses are refused.
- Configuration (including the pairing code) is stored unencrypted in your user profile.
- Users are responsible for the security of their operating system accounts and local network.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full model.
