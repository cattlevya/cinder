<p align="center">
  <img src="assets/cinder-icon.png" alt="Cinder logo" width="96" />
</p>

<h1 align="center">Cinder</h1>

<p align="center">
  A native Windows desktop client for WhatsApp written in Rust with <code>egui</code> / <code>eframe</code> and <code>whatsapp-rust</code>.
  <br />
  Renders directly via OpenGL into a single <code>25.50 MB</code> binary without Electron, Chromium, or WebView2.
</p>

<p align="center">
  <a href="https://github.com/cattlevya/cinder/releases">Download Windows Installer</a> ·
  <a href="#features">Features</a> ·
  <a href="#interactive-mascots-and-standby-idle-screen">Mascots &amp; Idle Screen</a> ·
  <a href="#custom-bubble-themes">Bubble Themes</a> ·
  <a href="#building-from-source-developers">Build from Source</a>
</p>

## Features

### Messaging, multi-device sync, and search

- Pair as a WhatsApp companion device via QR code or phone-number pairing code, syncing chats, contacts, groups, **Communities**, and **Status** updates automatically.
- Synchronizes pinned chats (up to 3, matching WhatsApp mobile), archives, mutes, edits, deletes, reactions, read receipts, polls, and favorite stickers.
- Keeps unsent text drafts, reply targets, edit targets, and pending file attachments isolated per chat room when switching conversations.
- Supports WhatsApp text formatting, interactive `@mentions`, quoted replies with jump-to-message, contact card sending and receiving (synced with your saved contacts), message forwarding, starring, Message Info read/delivered lists, one-click icon **Resend** on failed messages, `wa.me` deep links, sidebar filters, and full in-chat search.
- Renders toolbar and settings chrome with supersampled 4x4 SDF vector icons alongside Lanczos3-scaled Apple color emojis (bundled automatically by the Windows installer).

![Cinder light mode conversation with iOS emoji and pinned chats](docs/screenshots/chat-light.png)

### Media, camera, voice notes, and native calls

- Attach media via drag-and-drop, file picker, or clipboard image paste (`Ctrl+V`).
- Built-in Windows camera capture modal supports selfie mirror flip and **View Once** toggles for photos, videos, and voice notes.
- Inspect albums and videos inside an integrated media lightbox; downloaded media caches locally first and saves to your chosen folder via right-click **Save as...**.
- Record Ogg/Opus voice notes with pause/resume, then play them inline with a scrubbable waveform and `1x` / `1.5x` / `2x` playback speed controls.
- Place and receive native Windows 1v1 and group voice/video calls with the Guitar Jam mascot overlay and live audio visualizer bars, plus call history in the Calls tab.

![Cinder active voice call overlay with Cinder Skull playing guitar and live audio visualizer](docs/screenshots/mascot-call.png)

### Privacy Blur

- Toggle **Privacy Blur** (`Ctrl+Shift+P`) to mask sidebar message previews, chat bubbles, media thumbnails, contact names, and toast notification text until hovered, with optional idle auto-blur.

![Cinder Privacy Blur hiding sidebar message previews until hovered](docs/screenshots/privacy-blur.png)

### App Lock and Guard Peek

- Protect local access with **App Lock** (`Ctrl+Shift+L`) backed by PBKDF2-HMAC-SHA256 passcodes, launch lock, and configurable idle auto-lock timers.
- Locking Cinder switches the active mascot into a watchful **Guard Peek** pose above the `Cinder is Locked` passcode prompt.

![Cinder App Lock screen guarded by Charcoal Cat in Guard Peek pose](docs/screenshots/mascot-lock.png)

### Appearance, wallpapers, and Windows integration

- Switch between Light and Dark modes using **Icon (Ink & Bone)** or **iMessage** color palettes tuned to WCAG AA contrast.
- Customize bubble styles, mascots, and standby idle intervals directly inside **Settings > Appearance**.
- Apply custom chat wallpapers with `Smart`, `Fill`, `Fit`, or `Tile` scaling, focal-point positioning, and adjustable dimming.
- Window layout adapts cleanly from fullscreen down to a `360x300` quarter-screen window, with adjustable UI zoom from `75%` to `150%`.
- Runs as a single-instance desktop app with minimize/close-to-tray behavior, taskbar and tray unread count badges, bubble-themed native Windows toast notifications matching your active chat bubble style with click-to-chat routing, customizable iPhone-style and cute alert sounds (**Circles** default + 14 built-in presets or custom WAV/MP3/M4A/OGG audio), a **Test notification** preview button, Quiet Hours, Start with Windows, and JSON settings export/import.

![Cinder Appearance settings view showing mascot, idle screen, and bubble theme pickers](docs/screenshots/settings-appearance.png)

## Interactive mascots and standby idle screen

Switch between **Charcoal Cat**, **Cinder Skull**, or **Off** under **Settings > Appearance**. Both mascots track mouse pointer movement, blink periodically, and react to clicks instead of acting as static stickers.

### Charcoal Cat

- Clicking Charcoal Cat triggers a `0.55s` playful pounce.
- Clicking the cat during standby keeps standby active while cycling through **Chill Lounge**, **Guard Peek**, and **Guitar Jam** poses and rotating quips: `"Standby (click cat to poke)"`, `"Meow! Still here."`, `"Purring in standby..."`, `"Poke again anytime."`, and `"Stretching paws..."`.

![Cinder Charcoal Cat mascot resting in an empty light mode chat pane](docs/screenshots/mascot-cat-empty.png)

Charcoal Cat switches between four hand-inked charcoal poses across standby, clicks, App Lock, and active calls:

| Chill Lounge | Guard Peek | Guitar Jam | Startled Jump |
| :---: | :---: | :---: | :---: |
| <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/cat_chill_dark.png" /><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/cat_chill_light.png" /><img src="docs/screenshots/cat_chill_light.png" alt="Charcoal Cat Chill Lounge pose" width="88" /></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/cat_peek_dark.png" /><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/cat_peek_light.png" /><img src="docs/screenshots/cat_peek_light.png" alt="Charcoal Cat Guard Peek pose" width="88" /></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/cat_guitar_dark.png" /><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/cat_guitar_light.png" /><img src="docs/screenshots/cat_guitar_light.png" alt="Charcoal Cat Guitar Jam pose" width="88" /></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/cat_startled_dark.png" /><source media="(prefers-color-scheme: light)" srcset="docs/screenshots/cat_startled_light.png" /><img src="docs/screenshots/cat_startled_light.png" alt="Charcoal Cat Startled Jump pose" width="88" /></picture> |

### Cinder Skull

- Clicking Cinder Skull triggers a `0.62s` bone-rattle animation and startled jump.
- Clicking the skull during standby keeps standby active while cycling through **Chill Lounge**, **Guard Peek**, and **Guitar Jam** poses and rotating quips: `"Standby (click skull to poke)"`, `"Clack! Still awake."`, `"Rattling in standby..."`, `"Click again to rattle."`, and `"Bone idle."`.

![Cinder Skull mascot resting in an empty dark mode chat pane](docs/screenshots/mascot-skull-empty.png)

Cinder Skull swaps between four hand-inked sprites across standby, clicks, App Lock, and active calls:

| Chill Lounge | Guard Peek | Guitar Jam | Startled Jump |
| :---: | :---: | :---: | :---: |
| <img src="assets/mascots/skull_chill.png" alt="Cinder Skull Chill Lounge artwork" width="88" /> | <img src="assets/mascots/skull_peek.png" alt="Cinder Skull Guard Peek artwork" width="88" /> | <img src="assets/mascots/skull_guitar.png" alt="Cinder Skull Guitar Jam artwork" width="88" /> | <img src="assets/mascots/skull_startled.png" alt="Cinder Skull Startled Jump artwork" width="88" /> |

### Standby idle screen

- Enters a dimmed standby overlay after your chosen idle timeout under **Settings > Appearance > Idle screen**.
- Pauses automatically during active calls, voice recording, open lightbox views, or App Lock.
- Clicking the centered mascot cycles **Chill Lounge**, **Guard Peek**, and **Guitar Jam** poses and rotates standby quips; clicking outside or pressing `Escape` resumes your workspace.
- When mascots are switched **Off**, standby displays `"Standby (click anywhere to resume)"`.

![Cinder Standby idle screen with Charcoal Cat mascot](docs/screenshots/mascot-standby-cat.png)

In dark mode with **Cinder Skull** active, standby dims the workspace around the animated skull prompt:

![Cinder Standby idle screen with Cinder Skull mascot](docs/screenshots/mascot-standby-skull.png)

## Custom bubble themes

Choose `Default` for classic clean WhatsApp and Cinder chat bubbles (shown in the first screenshot above), or pick any of the five illustrated themes under **Settings > Appearance**.

### Cinder Cat

Warm cream & charcoal ink with a peeking cat, shown here in Dark mode.

![Cinder dark mode group conversation with Cinder Cat bubbles](docs/screenshots/chat-dark.png)

### Ladybug

Lucky crimson & clover bubbles with a spotted ladybug friend.

![Cinder Ladybug bubble theme with daisies and ladybugs](docs/screenshots/bubble-ladybug.png)

### Sakura Petal

Soft sakura blush & lavender adorned with spring petals.

![Cinder Sakura Petal bubble theme with blush and lavender accents](docs/screenshots/bubble-blossom.png)

### Ink Skull

Obsidian ink & bone border with a mini Cinder skull.

![Cinder Ink Skull bubble theme with obsidian and bone bubble borders](docs/screenshots/bubble-skull.png)

### Ink Sketch

Hand-drawn ink note outlines with playful corner doodles.

![Cinder Ink Sketch bubble theme with hand-drawn ink outlines](docs/screenshots/bubble-sketch.png)

## Keyboard shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+F` | Toggle in-chat message search |
| `Ctrl+Shift+P` | Toggle Privacy Blur |
| `Ctrl+Shift+L` | Lock Cinder immediately (when App Lock is enabled) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Switch to next or previous conversation |
| `Alt+Left` | Close current chat and return to list |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom UI in, zoom UI out, or reset zoom to 100% |
| `Escape` | Dismiss lightbox, search bar, active modal, or idle screen |

## Installation for Windows users

The Windows installer installs Cinder per user under `%LOCALAPPDATA%\Programs\Cinder` (no administrator UAC prompt needed) and bundles `AppleColorEmoji.ttf` so color emojis work right away.

1. Open the [Cinder Releases page](https://github.com/cattlevya/cinder/releases) and download `Cinder-Setup.exe` from the latest release.
2. Double-click `Cinder-Setup.exe` to start setup.
3. If Windows SmartScreen displays **"Windows protected your PC"**:
   - This appears because Cinder releases are currently built without a commercial Authenticode code-signing certificate.
   - Click **More info**, confirm the file name is `Cinder-Setup.exe`, and click **Run anyway**.
4. Follow the installer wizard (you can optionally create a Desktop shortcut) and leave **Launch Cinder** checked on the last page.
5. On first launch, open WhatsApp on your phone, go to **Settings > Linked Devices > Link a Device**, and scan the QR code shown in Cinder (or choose phone number pairing).

Local data and portable mode: when `Cinder.exe` runs from a writable folder (such as an extracted folder), it keeps cache and session data in a sibling `data/` directory. When installed in a read-only system folder, it automatically stores user data under `%LOCALAPPDATA%\Cinder\data`.

### Updating from an earlier version

- **Installed via `Cinder-Setup.exe`:** Download the latest `Cinder-Setup.exe` from the [Cinder Releases page](https://github.com/cattlevya/cinder/releases) and run it directly over your existing installation. **Do not uninstall first.** The installer closes any running Cinder window automatically and replaces only the application binary and emoji font while keeping your linked WhatsApp session, chat cache, media, and settings intact (no QR re-scan needed).
- **Portable mode:** Close Cinder cleanly from the system tray, overwrite only `Cinder.exe` with the newer release binary, and keep your existing `data/` folder untouched in the same directory.

## Building from source (Developers)

Requirements on Windows x64:

- Rust toolchain: `stable-x86_64-pc-windows-gnu`
- MSYS2 MinGW64 (`C:\msys64\mingw64\bin` containing `x86_64-w64-mingw32-gcc`, `windres`, `cmake`, and `ninja`)
- Optional: place `AppleColorEmoji.ttf` at `assets/fonts/AppleColorEmoji.ttf` if you want iOS color emoji rendering during local dev runs (third-party font binaries are omitted from Git, and font-dependent unit tests skip cleanly when the file is absent).
- Optional: [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`ISCC.exe`) to package the installer.

Build, verify, and package from PowerShell:

```powershell
$env:PATH = "C:\msys64\mingw64\bin;$env:LOCALAPPDATA\Programs\Inno Setup 6;$env:PATH"
$env:CMAKE_GENERATOR = "Ninja"

cargo +stable-x86_64-pc-windows-gnu check --release --tests
cargo +stable-x86_64-pc-windows-gnu test --release -j 1
cargo +stable-x86_64-pc-windows-gnu build --release -j 2

Copy-Item target\release\cinder.exe .\Cinder.exe -Force
ISCC.exe installer\cinder.iss
```

## Architecture notes

Technical details covering the threading model, `whatsapp-rust` protocol and app-state synchronization behavior, HiDPI rendering, and storage layout are documented in [REVERSE_ENGINEERING.md](REVERSE_ENGINEERING.md).

## Disclaimer

Cinder is an independent open-source project and is not affiliated with, endorsed by, or sponsored by WhatsApp LLC or Meta Platforms, Inc. Use Cinder responsibly and in compliance with WhatsApp's Terms of Service.
