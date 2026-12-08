# Cinder

Cinder is a native Windows desktop client for WhatsApp written in Rust with [egui / eframe](https://github.com/emilk/egui) and [whatsapp-rust](https://github.com/jlucaso1/whatsapp-rust). It renders directly via OpenGL without Electron, Chromium, or WebView2, producing a `25.05 MB` standalone executable.

![Cinder light mode conversation with iOS emoji and pinned chats](docs/screenshots/chat-light.png)

## What Cinder includes

- Native UI and low footprint: compiles to one Windows binary (`Cinder.exe`, `25.05 MB`) with supersampled 4x4 SDF icons and Lanczos3 HiDPI scaling.
- Multi-device sync: pairs as a companion device via QR code or pairing code and synchronizes chats, contacts, edits, deletes, reactions, read receipts, polls, stickers, and up to 3 pinned chats.
- Color emoji and bubble themes: renders Apple color emojis cleanly at display DPI (bundled automatically by the Windows installer), alongside light/dark modes, Ink & Bone or iMessage palettes, six bubble themes (`Default`, `Cinder Cat`, `Ink Skull`, `Ladybug`, `Ink Sketch`, `Sakura Petal`), animated mascots, and custom chat wallpapers.
- Media, voice notes, and calls: handles photos, videos, documents, clipboard image paste, drag-and-drop attachments, View Once media, Ogg/Opus voice note recording with playback speed controls, and native Windows voice/video calling.
- Privacy and desktop integration: supports Privacy Blur (hiding previews, messages, media, or names until hovered), PBKDF2-HMAC-SHA256 App Lock with idle auto-lock, system tray minimize/close behavior, taskbar unread count badges, and themed Windows toast notifications with quiet hours.

## Screenshots

| Dark mode & Cinder Cat theme | Ladybug bubble theme |
| :---: | :---: |
| ![Cinder dark mode group conversation with Cinder Cat bubbles](docs/screenshots/chat-dark.png) | ![Cinder Ladybug bubble theme with daisies and ladybugs](docs/screenshots/bubble-ladybug.png) |

| Appearance settings & theme previews | Privacy Blur active in sidebar |
| :---: | :---: |
| ![Cinder Appearance settings view showing mascot and bubble theme pickers](docs/screenshots/settings-appearance.png) | ![Cinder Privacy Blur hiding sidebar message previews until hovered](docs/screenshots/privacy-blur.png) |

## Installation for Windows users

The Windows installer installs Cinder per user under `%LOCALAPPDATA%\Programs\Cinder` (no administrator prompt required) and includes `AppleColorEmoji.ttf` so color emojis work right away.

1. Open the [Cinder Releases page](https://github.com/cattlevya/cinder/releases) and download `Cinder-Setup.exe` from the latest release.
2. Double-click `Cinder-Setup.exe` to start setup.
3. If Windows SmartScreen displays **"Windows protected your PC"**:
   - This appears because Cinder releases are currently built without a commercial Authenticode code-signing certificate.
   - Click **More info**, verify the file name is `Cinder-Setup.exe`, and click **Run anyway**.
4. Follow the installer wizard (you can optionally enable a Desktop shortcut) and leave **Launch Cinder** checked on the final screen.
5. On first launch, open WhatsApp on your phone, go to **Settings > Linked Devices > Link a Device**, and scan the QR code shown in Cinder (or choose phone number pairing).

Local data and portable mode: when `Cinder.exe` is placed in a writable folder (such as an extracted zip), it stores cache and session data in a sibling `data/` directory. When installed in a non-writable system folder, it automatically stores user data under `%LOCALAPPDATA%\Cinder\data`.

## Building from source (Developers)

Requirements on Windows x64:

- Rust toolchain: `stable-x86_64-pc-windows-gnu`
- MSYS2 MinGW64 (`C:\msys64\mingw64\bin` containing `x86_64-w64-mingw32-gcc`, `windres`, `cmake`, and `ninja`)
- Optional: place `AppleColorEmoji.ttf` at `assets/fonts/AppleColorEmoji.ttf` if you want iOS color emoji rendering during local dev runs (the repository omits third-party font binaries, and unit tests skip font-dependent assertions cleanly if absent).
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

Technical details covering the threading model, `whatsapp-rust` protocol/app-state synchronization behavior, HiDPI rendering, and storage layout are documented in [REVERSE_ENGINEERING.md](REVERSE_ENGINEERING.md).

## Disclaimer

Cinder is an independent open-source project and is not affiliated with, endorsed by, or sponsored by WhatsApp LLC or Meta Platforms, Inc. Use Cinder responsibly and in compliance with WhatsApp's Terms of Service.
