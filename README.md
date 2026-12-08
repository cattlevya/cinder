<p align="center">
  <img src="assets/cinder-icon.png" alt="Cinder logo" width="96" />
</p>

<h1 align="center">Cinder</h1>

<p align="center">
  A native Windows desktop client for WhatsApp written in Rust with <code>egui</code> / <code>eframe</code> and <code>whatsapp-rust</code>.
  <br />
  Renders directly via OpenGL into a single <code>25.05 MB</code> binary without Electron, Chromium, or WebView2.
</p>

<p align="center">
  <a href="https://github.com/cattlevya/cinder/releases">Download Windows Installer</a> ·
  <a href="#interactive-mascots-and-standby-idle-screen">Mascots &amp; Idle Screen</a> ·
  <a href="#custom-bubble-themes">Bubble Themes</a> ·
  <a href="#features">Features</a> ·
  <a href="#building-from-source-developers">Build from Source</a>
</p>

![Cinder light mode conversation with iOS emoji and pinned chats](docs/screenshots/chat-light.png)

## Interactive mascots and standby idle screen

Cinder pairs a clean messaging workspace with two switchable companions, **Charcoal Cat** and **Cinder Skull** (or **Off** in **Settings > Appearance**). Both mascots react to what is happening in the window instead of acting like static stickers:

- Eyes follow your mouse cursor and blink periodically on empty chat panes, App Lock, and standby overlays.
- Clicking **Charcoal Cat** triggers a `0.55s` playful pounce; clicking **Cinder Skull** triggers a `0.62s` bone-rattle animation and startled jump.
- Locking the app switches the mascot to a watchful **Guard Peek** pose above the passcode prompt (`Cinder is Locked`).
- Active voice and video calls switch the mascot into **Guitar Jam**, swaying beside floating music notes and live audio visualizer bars.

When you step away for the configured interval (**Settings > Appearance > Idle screen**), Cinder enters a dimmed standby overlay (automatically paused during active calls, voice recording, open lightbox views, or App Lock). Clicking the center mascot keeps standby open while cycling through **Chill Lounge**, **Guard Peek**, and **Guitar Jam** poses along with rotating quips:

- Charcoal Cat quips: `"Standby (click cat to poke)"`, `"Meow! Still here."`, `"Purring in standby..."`, `"Poke again anytime."`, and `"Stretching paws..."`.
- Cinder Skull quips: `"Standby (click skull to poke)"`, `"Clack! Still awake."`, `"Rattling in standby..."`, `"Click again to rattle."`, and `"Bone idle."`.
- Mascots disabled: displays `"Standby (click anywhere to resume)"`.

Click anywhere outside the mascot or press `Escape` at any time to dismiss standby and return straight to your chats.

| Charcoal Cat in light mode | Cinder Skull in dark mode |
| :---: | :---: |
| ![Cinder Charcoal Cat mascot resting in an empty light mode chat pane](docs/screenshots/mascot-cat-empty.png) | ![Cinder Skull mascot resting in an empty dark mode chat pane](docs/screenshots/mascot-skull-empty.png) |

| App Lock Guard Peek | Active call Guitar Jam |
| :---: | :---: |
| ![Cinder App Lock screen guarded by Charcoal Cat in Guard Peek pose](docs/screenshots/mascot-lock.png) | ![Cinder active voice call overlay with Cinder Skull playing guitar](docs/screenshots/mascot-call.png) |

Cinder Skull switches between four hand-inked poses across standby, clicks, App Lock, and active calls:

| Chill Lounge | Guard Peek | Guitar Jam | Startled Jump |
| :---: | :---: | :---: | :---: |
| <img src="assets/mascots/skull_chill.png" alt="Cinder Skull Chill Lounge artwork" width="96" /> | <img src="assets/mascots/skull_peek.png" alt="Cinder Skull Guard Peek artwork" width="96" /> | <img src="assets/mascots/skull_guitar.png" alt="Cinder Skull Guitar Jam artwork" width="96" /> | <img src="assets/mascots/skull_startled.png" alt="Cinder Skull Startled Jump artwork" width="96" /> |

## Custom bubble themes

Switch palettes and illustrated chat bubble styles at any time from **Settings > Appearance**:

| Theme | Description |
| :--- | :--- |
| `Default` | Classic clean WhatsApp and Cinder chat bubbles. |
| `Cinder Cat` | Warm cream & charcoal ink with a peeking cat. |
| `Ink Skull` | Obsidian ink & bone border with a mini Cinder skull. |
| `Ladybug` | Lucky crimson & clover bubbles with a spotted ladybug friend. |
| `Ink Sketch` | Hand-drawn ink note outlines with playful corner doodles. |
| `Sakura Petal` | Soft sakura blush & lavender adorned with spring petals. |

| Cinder Cat (Dark Mode) | Ladybug |
| :---: | :---: |
| ![Cinder dark mode group conversation with Cinder Cat bubbles](docs/screenshots/chat-dark.png) | ![Cinder Ladybug bubble theme with daisies and ladybugs](docs/screenshots/bubble-ladybug.png) |

| Sakura Petal | Ink Skull |
| :---: | :---: |
| ![Cinder Sakura Petal bubble theme with blush and lavender accents](docs/screenshots/bubble-blossom.png) | ![Cinder Ink Skull bubble theme with obsidian and bone bubble borders](docs/screenshots/bubble-skull.png) |

| Ink Sketch | Theme & Mascot Picker |
| :---: | :---: |
| ![Cinder Ink Sketch bubble theme with hand-drawn ink outlines](docs/screenshots/bubble-sketch.png) | ![Cinder Appearance settings view showing mascot, idle screen, and bubble theme pickers](docs/screenshots/settings-appearance.png) |

## Features

### Themes, typography, and HiDPI UI

- Switch between Light and Dark modes using **Icon (Ink & Bone)** or **iMessage** color palettes tuned to WCAG AA contrast.
- Apply custom chat wallpapers with `Smart`, `Fill`, `Fit`, or `Tile` scaling, focal-point positioning, and adjustable dimming.
- Supersampled 4x4 SDF vector icons keep toolbar and settings chrome sharp across HiDPI displays, paired with Lanczos3-scaled Apple color emojis (bundled automatically by the Windows installer).
- Window layout adapts cleanly from fullscreen down to a `360x300` quarter-screen window, with adjustable UI zoom from `75%` to `150%`.

### Messaging, multi-device sync, and search

- Pair as a WhatsApp companion device via QR code or phone-number pairing code, syncing chats, contacts, groups, **Communities**, and **Status** updates automatically.
- Synchronizes pinned chats (up to 3, matching WhatsApp mobile), archives, mutes, edits, deletes, reactions, read receipts, polls, and favorite stickers.
- Keeps unsent text drafts, reply targets, edit targets, and pending file attachments isolated per chat room when switching conversations.
- Supports WhatsApp text formatting, interactive `@mentions`, quoted replies with jump-to-message, message forwarding, starring, Message Info read/delivered lists, `wa.me` deep links, sidebar filters, and full in-chat search.

### Media, camera, voice notes, and calls

- Attach media via drag-and-drop, file picker, or clipboard image paste (`Ctrl+V`).
- Built-in Windows camera capture modal supports selfie mirror flip and **View Once** toggles for photos, videos, and voice notes.
- Inspect albums and videos inside an integrated media lightbox; downloaded media caches locally first and saves to your chosen folder via right-click **Save as...**.
- Record Ogg/Opus voice notes with pause/resume, then play them inline with a scrubbable waveform and `1x` / `1.5x` / `2x` playback speed controls.
- Place and receive native Windows 1v1 and group voice/video calls and review recent calls in the Calls tab.

### Privacy, security, and Windows integration

- Toggle **Privacy Blur** (`Ctrl+Shift+P`) to mask message previews, bubbles, media thumbnails, contact names, and toast notification contents until hovered, with optional idle auto-blur.
- Protect local access with **App Lock** (`Ctrl+Shift+L`) backed by PBKDF2-HMAC-SHA256 passcodes, launch lock, and configurable idle auto-lock timers.
- Runs as a single-instance desktop app with minimize/close-to-tray behavior, taskbar and tray unread count badges, themed native Windows toast notifications with click-to-chat routing, Quiet Hours, Start with Windows, and JSON settings export/import.

![Cinder Privacy Blur hiding sidebar message previews until hovered](docs/screenshots/privacy-blur.png)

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
