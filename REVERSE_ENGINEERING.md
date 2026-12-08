# Reverse Engineering Report: WhatsApp Desktop (`v2.2647.101.0`)

**Target:** `5319275A.WhatsAppDesktop_2.2647.101.0_x64__cv1g1gvanyjgm`  
**Path:** `C:\Program Files\WindowsApps\5319275A.WhatsAppDesktop_2.2647.101.0_x64__cv1g1gvanyjgm`  
**Analyzer:** [`morluto/rea`](https://github.com/morluto/rea) (`rea-agents@7.0.0`, running on Node.js `v24.23.0`)

---

## 1. Perintah REA yang Dijalankan

```powershell
# Desktop app overview & runtime classification
rea inspect-desktop-application "<WhatsAppDir>" --json

# Managed .NET assembly headers & metadata tables
rea inspect-managed-artifact "<WhatsAppDir>\WhatsApp.Root.dll" --json
rea inspect-managed-artifact "<WhatsAppDir>\WhatsApp.Core.dll" --json
rea inspect-managed-artifact "<WhatsAppDir>\WhatsApp.Protobuf.dll" --json

# Managed types, namespaces, methods, call edges, & user strings
rea inspect-managed-members "<WhatsAppDir>\WhatsApp.Root.dll" --json
rea inspect-managed-members "<WhatsAppDir>\WhatsApp.Networking.dll" --json
rea inspect-managed-members "<WhatsAppDir>\WhatsApp.Design.dll" --json
rea inspect-managed-members "<WhatsAppDir>\WhatsApp.Core.dll" --json

# Native PE exports, imports, & cargo-auditable check
rea inspect-native-exports "<WhatsAppDir>\WhatsAppRust.dll" --json
rea inspect-pe-imports "<WhatsAppDir>\WhatsAppRust.dll" --json
rea inspect-rust-binary "<WhatsAppDir>\WhatsAppRust.dll" --json
rea inspect-native-exports "<WhatsAppDir>\WhatsAppNative.dll" --json
```

---

## 2. Inventaris & Breakdown Ukuran Disk (Bloat Analysis)

Total instalasi lokal WhatsApp Desktop (`v2.2647.101.0`) adalah **607 file / 218.51 MB** (belum termasuk runtime sistem Microsoft Edge WebView2 dan cache profil WebView2 pengguna).

| Subsistem | Jumlah File | Ukuran (MB) | Komponen Utama yang Teramati |
|---|---:|---:|---|
| **.NET 8 CoreCLR & BCL** | 184 | 68.33 | `coreclr.dll` (4.77 MB), `clrjit.dll` (1.70 MB), `System.Private.CoreLib.dll` (12.56 MB), `System.Private.Xml.dll` (7.63 MB), `System.Linq.Expressions.dll` (3.51 MB) |
| **Fonts, Emoji & Media Assets** | 318 | 46.42 | `WhatsAppColorEmoji.ttf` (**41.67 MB** sendiri), `.xaml`/`.xbf`/`.pri`/`.png`/`.wma` |
| **WinUI 3 / WinRT / WindowsAppSDK** | 44 | 43.52 | `Microsoft.Windows.SDK.NET.dll` (23.79 MB), `Microsoft.WinUI.dll` (7.00 MB), `WinRTAdapter.dll` (4.42 MB), `Microsoft.Graphics.Canvas.dll` (1.65 MB), `WinUIEx.dll`, `H.NotifyIcon.WinUI.dll` |
| **WhatsApp Managed Assemblies** | 16 | 22.25 | `WhatsApp.Core.dll` (5.14 MB), `WhatsApp.Protobuf.dll` (3.22 MB), `WhatsApp.Root.dll` (2.28 MB), `WhatsApp.Design.dll` (1.71 MB), `WhatsApp.Networking.dll` (0.47 MB), `WhatsApp.WebView2.LocalizationResources.pri` (7.37 MB) |
| **VoIP Engine** | 15 | 13.98 | `WhatsAppNative.Voip.dll` (13.14 MB), `WhatsApp.VoIP.dll` (0.70 MB) |
| **WebView2 Host & Projection** | 10 | 9.43 | `Microsoft.Web.WebView2.Core.dll`, `Microsoft.Web.WebView2.Core.Projection.dll`, `WebView2Loader.dll` (+ Edge Chromium runtime terpisah) |
| **WhatsApp Native C++ & Rust** | 9 | 4.18 | `WhatsAppNative.dll` (2.21 MB), `WhatsAppRust.dll` (1.24 MB), `WhatsAppNativeProjection.dll` |
| **ML / ONNX** | 3 | 0.34 | `Microsoft.ML.OnnxRuntime.dll`, `Microsoft.Windows.AI.ContentSafety.Projection.dll` |
| **Total Paket AppX** | **607** | **218.51** | *(+ `PhoneNumbers.dll` 10.70 MB & dependensi lain)* |

---

## 3. Temuan Arsitektur dari REA & Manifest

### A. Hybrid `.NET 8 + WinUI 3 + WebView2` Wrapper (`AppxManifest.xml`, `WhatsApp.Root.dll`, `WhatsApp.Root.deps.json`)
- `WhatsApp.Root.runtimeconfig.json` menargetkan **`.NETCoreApp,Version=v8.0`** (`Microsoft.NETCore.App 8.0.15`) dengan `CSWINRT_*` projection aktif.
- `WhatsApp.Root.deps.json` memuat `Microsoft.Web.WebView2 1.0.3967.48`, `Microsoft.WindowsAppSDK 2.3.1`, `WinUIEx 2.9.0`, `H.NotifyIcon.WinUI 2.3.0`, `Microsoft.Toolkit.Uwp.Notifications 7.1.3`, dan `Microsoft.Windows.AI.MachineLearning 2.1.74`.
- `AppxManifest.xml` mendeklarasikan **`WinRTAdapter.dll`** sebagai jembatan (*in-process WinRT server*) antara **frontend web di dalam WebView2** dengan layanan native Windows:
  - `WinRTAdapter.SQLiteBridge`, `MediaFilesBridge`, `MediaTranscodingBridge`, `ContactsBridge`, `VoipBridge`, `VoipSignalingBridge`, `WamBridge` (telemetry), `BrowserExtentionsBridge`, `LifecycleBridge`, `SharesheetBridge`, `LinksPreviewBridge`, `AbPropsBridge`.
- **Kesimpulan arsitektur:** Versi WhatsApp Desktop modern (`2.2647.101.0`) tidak lagi murni UWP/XAML seperti era 2023; ia menjadi **host .NET 8 + WinUI 3 yang membungkus Chromium WebView2**, sehingga memakan overhead ganda: runtime CLR + WinUI3/Win2D + multi-proses Chromium WebView2.

### B. Protokol Jaringan & Model Data (`WhatsApp.Networking.dll` & `WhatsApp.Core.dll`)
- `rea inspect-managed-members` pada `WhatsApp.Networking.dll` (805 tipe, 2.816 metode, 9.869 call edges) mengungkap:
  - Transport & framing: `WhatsApp.FramesReader`, `WhatsApp.FramesWriter`, `WhatsApp.ChunkedHttpSocket`, `WhatsApp.Connection`, `WhatsApp.ConnectionBackoffModel`.
  - Binary XML / FunXMPP: `WhatsApp.BinTag`, `WhatsApp.BinTreeNodeReader`, `WhatsApp.BinTreeNodeWriter`, `WhatsApp.FunXMPPConstants`, `WhatsApp.TokenDictionary`, `WhatsApp.WAPDefaultTokenDictionary`.
  - Stanza SMAX terstruktur (`WhatsApp.Smax.Generated.*`): `Groups`, `Blocklists`, `PreKeys`, `Tos`, `DirtyBits`, `Presence`, `Chatstate`, `Offline`, `UnifiedSession`, `Bot`.
- `WhatsApp.Core.dll` (3.327 tipe, 34.597 metode) mendefinisikan model JID (`WhatsApp.Jid`, `GroupJid`, `DeviceJid`, `BroadcastJid`, `BotUserJid`, `DomainJid`, `ConvoJid`), caching DB (`IDbEntitiesCache`), serta serializer telemetri (`WamEventsSerializer`, `WamStorage`).

### C. Apa yang Sudah Pakai Rust & C++ (`WhatsAppRust.dll` & `WhatsAppNative.dll`)
- **`WhatsAppRust.dll` (1.305.088 bytes, PE32+ x64, 31 exports)**: `rea inspect-native-exports` membuktikan Meta **sudah memakai Rust**, tetapi **hanya untuk pemrosesan/perbaikan MP4 & animated GIF**:
  - `openMp4Editor`, `openMp4Repair`, `openMp4StreamDemux`, `openMp4TrackRemover`, `doRepairMp4File`, `demultiplexSelectedStreams`, `muxAVStreams`, `applyWAanimatedGIFtag`, `isMP4FileTaggedAsWAanimatedGIF`, `examineMediaFile`, `initRustLogger`.
  - `rea inspect-pe-imports` menunjukkan `WhatsAppRust.dll` hanya mengimpor Win32 dasar (`KERNEL32.dll`, `bcryptprimitives.dll`, `ntdll.dll`, `VCRUNTIME140.dll`, UCRT) tanpa library GUI atau networking.
- **`WhatsAppNative.dll` (2.316.288 bytes, 19 exports + WinRT classes)**: Menangani telemetry buffer (`wam_log_event_impl`, `wam_submitBuffer`), wrapper SQLite COM (`SqlComStrError`, `WhatsAppNative.Sqlite`), codec audio/video (`OpusAudioSource`, `AmrAudioSource`, `Mp4Utils`, `Transcoder`), dan kriptografi `WhatsAppNative.Curve25519`.

### D. Token Desain Resmi (`WhatsApp.Design\Styles\Material3\Colors.g.xaml`)
File XAML hasil generate `WAWebAppGlobal.css` memberi palet warna resmi WhatsApp Design System (WDS):
- **Dark Mode:** Accent `#21C063`, Surface `#161717`, Sidebar/Elevated `#1D1F1F`, Composer/Incoming Bubble `#242626`, Outgoing Bubble `#144D37`, Read Tick `#53BDEB`, Text `#FAFAFA`.
- **Light Mode:** Accent `#1DAA61`, Surface `#FFFFFF`, Sidebar `#F7F5F3`, Wallpaper `#F5F1EB`, Outgoing Bubble `#D9FDD3`, Read Tick `#007BFC`, Text `#0A0A0A`.

---

## 4. Perbandingan Arsitektur: Resmi vs Cinder (Rust Native)

```mermaid
flowchart LR
  subgraph Official["WhatsApp Desktop Resmi (v2.2647.101.0)"]
    O1["WhatsApp.Root.exe (.NET 8 CLR)"] --> O2["WinUI 3 + WinRTAdapter"]
    O2 --> O3["Chromium WebView2 (UI JS)"]
    O2 --> O4["WhatsApp.Core / Networking / Protobuf"]
    O2 --> O5["WhatsAppNative + VoIP + Rust MP4 + ONNX"]
  end

  subgraph Cinder["Cinder (Pure Native Rust)"]
    R1["eframe / egui (glow OpenGL)"] <-->|"mpsc + repaint()"| R2["Tokio Async Backend (whatsapp-rust)"]
    R2 <-->|"Noise_XX + Signal E2EE + Binary XMPP"| R3["WhatsApp WebSocket Server"]
    R2 <--> R4["SQLite Session Store + Local Cache"]
  end
```

---

## 5. Blueprint Pengganti Ringan (Cinder) & Hasil Benchmark

Keputusan arsitektur untuk menghilangkan bloat `.NET + WinUI3 + WebView2`:
1. **UI Native Tanpa Browser:** `eframe` + `egui` (backend `glow` OpenGL) dengan palet WDS hasil ekstraksi `Colors.g.xaml`.
2. **Protokol Multi-Device Langsung:** `whatsapp-rust` (`0.8.0`), implementasi murni Rust untuk Noise handshake, FunXMPP binary framing, Signal E2EE, QR/Pairing login, HistorySync, teks, dan media upload/download.
3. **Persistence & Asset Minimal:** Sesi kriptografi di SQLite (`whatsapp.db`), cache pesan & chat ringan di `data/ui_cache.json`, media terunduh di `data/media/`, tanpa mem-bundle font emoji 41+ MB atau ONNX runtime (opsional load eksternal `assets/fonts/AppleColorEmoji.ttf` jika tersedia).
4. **Integrasi Desktop:** System tray (`tray-icon`) dengan menu Show/Mute/Quit, file picker (`rfd`), notifikasi toast non-blocking, dan live RAM monitor di sidebar.

### Benchmark Terukur (Official vs Cinder)

| Metrik | WhatsApp Desktop Resmi (`v2.2647.101.0`) | Cinder (Rust Release Build) |
|---|---:|---:|
| **Ukuran Instalasi / Binary** | **218.51 MB** (607 file + runtime WebView2 eksternal) | **~25 MB** (1 file `.exe` standalone) |
| **Stack Runtime** | .NET 8 CLR + WinUI 3 + WebView2 (Chromium) + C++/Rust | 1 binary native Rust (`egui`/`glow` + `tokio` + `whatsapp-rust`) |
| **RAM Terukur (Startup / Idle)** | Umumnya 300–600+ MB (host + proses WebView2) | **57.70 MB Private** (`113.05 MB Working Set` incl. DLL OpenGL/Windows) |
| **Handshake Protokol** | Hybrid .NET + WebView2 | Noise `XX` handshake selesai dalam ~0.7 detik |
