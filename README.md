<p align="center">
  <img src="docs/assets/logo.png" width="128" alt="FacetWin logo">
</p>

<h1 align="center">FacetWin</h1>

<p align="center">
  A tiny, native Windows utility suite behind one tray icon.<br>
  No webview. No UI framework.
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue"></a>
  <img alt="Platform: Windows 11 22H2+" src="https://img.shields.io/badge/platform-Windows%2011-0078D6">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-1.88%2B-orange">
  <a href="https://github.com/mohannad-mamo/FacetWin"><img alt="GitHub" src="https://img.shields.io/badge/GitHub-mohannad--mamo%2FFacetWin-181717?logo=github"></a>
  <a href="https://buymeacoffee.com/FacetWin"><img alt="Buy Me a Coffee" src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-support-FFDD00?logo=buymeacoffee&logoColor=black"></a>
</p>

> **Status:** early development. The tray shell and all seven tabs work, and the
> app is usable day to day. Microsoft Store MSIX certification is the next
> milestone. Detailed feature docs and repeatable benchmarks are being added
> next.

> **Microsoft Store:** [FacetWin](https://apps.microsoft.com/detail/9PFXNJF0JPZW)
> (MSIX; not yet submitted). The Store signs the package after review, so
> there is no separate certificate to install and no standalone installer to
> download.

FacetWin is an independent, native Windows app and part of the
[MO Apps](https://mo-apps.net) family. It is inspired by
[Vorssaint](https://github.com/vorssaint/vorssaint-utils) for macOS. It is not a
port: no upstream code is used, and it is not affiliated with or endorsed by the
Vorssaint project. The goal is the same idea — the everyday utilities that
usually arrive as a dozen separate apps, behind one small tray icon that stays
out of the way.

## Screenshots

| Sleep | System |
|:---:|:---:|
| ![Sleep tab](docs/assets/screenshots/sleep.png) | ![System tab](docs/assets/screenshots/system.png) |
| **Network** | **Power** |
| ![Network tab](docs/assets/screenshots/network.png) | ![Power tab](docs/assets/screenshots/power.png) |
| **Theme** | |
| ![Theme tab](docs/assets/screenshots/theme.png) | |

## Features

**One tray icon, seven tabs**

| Tab | What it does |
|---|---|
| **Sleep** | Keep awake for 30 min / 1 h / 2 h / indefinitely, live countdown, Sleep now, Lock, and lid-close keep-awake on laptops (administrator; not in the Store package) |
| **System** | CPU, GPU and memory tiles, CPU + GPU sparkline, memory pressure, expandable top processes by CPU or RAM, uptime and process count |
| **Network** | Live download/upload rates, dual-line throughput graph, session totals, active adapter and link speed |
| **Disks** | Per-volume cards with a drive-type icon (NVMe, SSD, HDD, SD, USB); read/write throughput graph; model name, free/total and usage; NVMe temperature, health and lifetime bytes; SATA health and since-boot totals; hover a health label for what it means |
| **Power** | Battery/AC state, charge level, time remaining, active power plan, battery saver |
| **Theme** | Auto / Light / Dark, sunrise-to-sunset scheduling, per-mode `.theme` pickers, next-switch countdown |
| **Tools** | Clipboard history, URL cleaner, empty recycle bin, lock |

**Around the panel**

- Native tray menu with keep-awake modes, link cleaning, power actions and
  start-with-Windows.
- Follows the Windows accent colour and light/dark mode live.
- Uses genuine Windows 11 Desktop Acrylic through DWM and DirectComposition.
- Single instance; settings persist across restarts.
- Per-monitor v2 DPI aware, with a tab rail that sits on the taskbar side
  (bottom taskbar → bottom rail, top taskbar → top rail).
- Existing settings are migrated automatically from the old `VorssaintWin`
  folder.

See the [roadmap](#roadmap) for feature parity with Vorssaint and the platform
limits. Detailed feature documentation is on the way.

## Built with

- **Rust** (stable, 1.88+) as the only language and runtime. No async runtime.
- **`windows` crate** for the raw Win32 and COM bindings,
  **`windows-registry`** for safe registry access, and **`clipboard-win`** for
  the clipboard.
- **GDI** for all UI drawing, with cached anti-aliased rounded surfaces and DIB
  sections for the final frame.
- **DWM** for the Windows 11 Desktop Acrylic backdrop, the immersive dark-mode
  flag, rounded corners and the extended frame.
- **DirectComposition + Direct2D + Direct3D 11 + DXGI** for the presenter that
  uploads the GDI frame and applies the glass opacity.
- **Performance Counters (PDH)** for GPU utilisation and per-volume disk
  throughput.
- **`DeviceIoControl` with SMART/NVMe and ATA pass-through** for temperature,
  health and lifetime data.

Not used: WebView2, Electron, any UI toolkit, any async runtime, any networking
library, any telemetry.

## Performance

Preliminary numbers from the development machine (x64 release, Windows 11
build 26300, default DPI). They are indicative, not a guarantee; a repeatable
benchmark script and comparisons will be added later.

| Metric | Value |
|---|---|
| Executable | **~675 KB (x64), ~546 KB (Arm64)** |
| Working set, hidden at startup | **~12-14 MB** |
| Working set, hidden after the panel is trimmed | **~1-3 MB** |
| Private commit, hidden | **~57-66 MB** (D3D runtime, paged out) |
| Working set, first open | **~47-60 MB** |
| Working set, later opens | **~13-15 MB** |
| GPU memory while visible | **~15 MB dedicated, ~2.5 MB shared** |
| CPU while hidden | **~0.1% of one core** (timer wakeups only) |
| CPU while visible | **Sleep ~0%; Power/System/Network ~0.6-1%; Disks ~1-2%** |
| Sample interval | **1.5 s** (90 s sparkline window) |
| Threads | **~25-28** while DirectComposition is active |

Arm64 uses the same code paths and ships a smaller executable. Working set
varies with the GPU driver and D3D runtime; the ranges above cover the current
build.

True Windows 11 Acrylic adds a DirectComposition/D3D presentation path. Most of
the visible working set is shared D3D, D2D and DWM code; the panel working set is
trimmed when it closes. The previous GDI-only build measured ~12 MB hidden and
~22 MB with the panel open.

The composition device is created after the first `ShowWindow` (DWM only applies
the backdrop to a visible window) and is then kept for the process lifetime, so
opening and closing the panel does not rebuild it. Releasing it does not return
the driver's committed memory: creating a D3D device raises the process's private
commit floor to roughly 60 MB until the process exits, even after the device, the
composition target and the panel window are gone. Returning that memory requires
hosting the Acrylic presenter in a separate process, so it is not done yet. The
committed memory is paged out while hidden, which is why the hidden working set
stays in the low single-digit MB range.

All live sampling runs on a dedicated metrics thread. The UI thread only applies
finished snapshots and pushes history points, so a slow SMART query, PDH counter
or process scan can never stall painting. The thread samples every 1.5 seconds
while the panel is visible and blocks on its command channel while hidden.

The sampler is tab-aware: CPU and memory are always cheap enough to read, but
GPU, network, disk, battery and process-list work only happens while the tab
that displays it is open. The storage/SMART enumeration has its own worker and
is only requested from the Disks tab.

The paint path reuses one memory DC and DIB, uploads into one cached D2D bitmap,
and treats that bitmap as opaque, so there is no per-frame allocation and no
per-pixel alpha pass. Hover changes invalidate only the old and new control
rectangles and present just that dirty rectangle; the disk health tooltip still
repaints the full panel because it can appear anywhere near the cursor.

## Inspired by

FacetWin exists because of [Vorssaint](https://github.com/vorssaint/vorssaint-utils),
a macOS menu-bar utility that showed how much can fit behind one carefully
designed panel. That project is the inspiration for the product idea and the
general shape of the feature set.

FacetWin is an independent implementation for Windows. It shares no source code
with Vorssaint and is not affiliated with or endorsed by its authors. Vorssaint
is a trademark of its author; the FacetWin name, logo and visual identity belong
to this project. The upstream project is GPL-3.0-or-later, and FacetWin is
released under the same license.

## Install

FacetWin is distributed as an MSIX package through the Microsoft Store:

- **Store listing:** [apps.microsoft.com/detail/9PFXNJF0JPZW](https://apps.microsoft.com/detail/9PFXNJF0JPZW)
- **Store ID:** `9PFXNJF0JPZW`
- **Package identity:** `MO-Apps.FacetWin`
- **Package family name:** `MO-Apps.FacetWin_5j5pww6wyqrs6`

The Store re-signs the package after certification, so there is no certificate
for users to install and no standalone installer. Windows 11 22H2 (build 22621)
or newer is required; Windows 10 is not supported. The Store package is built
for both x64 and native Arm64, so Arm devices install the native build.

For local MSIX testing without the Store, see
[`packaging/README.md`](packaging/README.md).

## Build and run

Requirements: Windows 11 22H2 (build 22621) or newer, and Rust 1.88+ (MSVC or
GNU). Tested with Rust 1.100.1 and `x86_64-pc-windows-gnu`. The Desktop Acrylic
material is the only supported presentation path, so Windows 10 is not
supported.

```powershell
cargo build --release
.\target\release\facetwin.exe
```

The code also builds natively for Windows on Arm:

```powershell
cargo build --release --target aarch64-pc-windows-gnullvm
```

The Store submission is built for both x64 and native Arm64. The bundle is
prepared locally; it is not uploaded yet.

Development helpers:

```powershell
# open the panel immediately
.\target\release\facetwin.exe --panel

# open a specific tab: sleep, system, network, disks, power, theme, tools
.\target\release\facetwin.exe --tab=system
```

Set `FACETWIN_TABS_TOP=1` to preview the top-taskbar layout without moving the
real taskbar. Set `FACETWIN_FAKE_LID=1` to show the lid option on a desktop for
UI work.

Tests and lints:

```powershell
cargo test
cargo clippy --bin facetwin --all-targets -- -D warnings
```

`cargo test` runs the 61 unit tests plus the two executable-level UI tests. The
UI tests open the real panel for a few seconds, click every tab, verify the
window sizes, exercise hover repainting and quit cleanly. They use an isolated
temporary `APPDATA` and a unique instance name, so they do not touch an
installed copy or its settings. Set `FACETWIN_SKIP_E2E=1` on a machine without
an interactive desktop to skip them.

The unit suite covers settings compatibility, theme scheduling, clipboard rules,
drive-kind detection, NVMe SMART parsing, metric formatting, sunrise/sunset
maths, the command-line switches, every tab's GDI rendering and hit map, panel
height by disk count, tab-rail placement and snapshot/history handling.

## Sensors

Windows does not expose CPU or RAM temperatures to a normal user-mode process
without a kernel driver or a vendor SDK, so FacetWin does not invent them.
GPU temperature is only available through vendor interfaces (NVAPI for NVIDIA,
ADL for AMD), which are not part of this build.

Disk sensors are a different story, and are implemented:

- **NVMe**: temperature, health (percentage used) and lifetime bytes read and
  written, from the standard NVMe SMART/Health log page.
- **SATA**: health from `IOCTL_STORAGE_PREDICT_FAILURE`, plus since-boot bytes
  from `IOCTL_DISK_PERFORMANCE`. SATA temperature is not exposed by these APIs,
  so it stays `—`.
- **Read/write throughput** for every volume comes from the built-in
  `LogicalDisk` performance counters.

## Design

- **Native Win32, no runtime.** One process, one UI thread plus two sampling
  workers, no WebView, no Electron, no async runtime, no UI framework.
- **Windows 11 Acrylic.** The panel uses the DWM Desktop Acrylic material through
  DirectComposition; the GDI UI is uploaded as a D2D bitmap with a global glass
  opacity. The D3D/D2D/DComp stack is created on first open and kept for the
  process lifetime; its working set is trimmed when the panel closes.
- **GDI with small anti-aliased surfaces.** Rounded rectangles are rendered once
  into premultiplied DIBs per size/radius/colour and composited with GDI. D2D is
  only used by the Acrylic presenter to upload the finished bitmap; no UI is
  drawn with it.
- **Paint and hit-test in one pass.** The click map is exactly the pixels that
  were drawn.
- **Sampling only while visible.** All readings stop when the panel closes, so
  the tray process idles at effectively zero. Sampling runs on a dedicated
  thread and only collects what the current tab displays: GPU and process data
  on System, network on Network, disk on Disks and battery on Power. SMART and
  volume enumeration has its own worker.
- **Taskbar-aware layout.** `SHAppBarMessage(ABM_GETTASKBARPOS)` decides whether
  the tab rail and panel anchor to the top or bottom edge.
- **Unsafe is confined to the platform boundary.** Every `unsafe` block is a
  Win32/COM call, a raw DIB or SMART buffer, a PDH array, or the window
  procedure. Layout, state, scheduling, formatting and the clipboard model are
  safe Rust.

## Privacy

FacetWin has no accounts, no telemetry and no analytics, and it makes no network
requests. The public MO Apps policy is
<https://mo-apps.net/privacy/#facetwin>; the detailed app policy is
[PRIVACY.md](PRIVACY.md).

- Clipboard history is enabled by default and can be turned off in **Tools**.
  Entries live in a local JSON file and are cleared from **Tools**.
- Sunrise and sunset are calculated locally from a city chosen from a built-in
  list; the Windows location service is never used.
- The lid option changes the active power plan's lid action while a keep-awake
  session runs and restores the previous values when it ends.
- Changing the Windows theme uses the shell's own `.theme` handler; nothing is
  uploaded.

FacetWin does not transfer any information to other networked systems unless
specifically requested by the user.

## Data

```
%APPDATA%\FacetWin\settings.json
%APPDATA%\FacetWin\clipboard.json
```

Plain JSON, safe to back up, inspect or delete. On first launch after the rename,
settings and history are copied from `%APPDATA%\VorssaintWin` (left in place as
a backup), and an existing start-with-Windows entry is moved to the new name.

The Store package is a full-trust MSIX app and uses the same
`%APPDATA%\FacetWin` path. Uninstalling the package removes the app but does not
delete these files; delete the folder to reset FacetWin completely. The
start-with-Windows setting is a package startup task, so it is removed with the
package. If you previously used the portable build, turn off its start-with-
Windows option before installing the Store package; both builds use the same
single-instance name and settings folder.

## Architecture

```
src/
  main.rs      entry point, window classes, single instance, message loop, wndproc
  app.rs       state, settings, tabs, theme scheduler, lid control, actions
  metrics.rs   sampling thread: CPU/GPU/memory/network/disk/power and processes
  solar.rs     offline sunrise/sunset maths and the city list
  presenter.rs DWM Acrylic + DirectComposition presenter
  storage.rs   physical disk identity, temperature, health and lifetime
  ui.rs        chrome, tab rail, per-tab rendering, GDI painting and hit map
  tray.rs      Shell_NotifyIcon wrapper and native context menu
  win32.rs     Win32 helpers: clipboard, registry, DPI, power, theme, icons
packaging/
  AppxManifest.xml  Microsoft Store identity, startup task, full-trust entry
  package.ps1       build, stage, generate assets and register a dev MSIX
  pack-msix.ps1     build the unsigned Store .msix (MakeAppx, auto-download)
  make-assets.ps1   derive Store tile PNGs from assets/icon.ico
tools/
  logo-render/ renders design/logo.svg into assets/icon.ico
build.rs       embeds the application icon into the executable
```

The brand source is `design/logo.svg`; regenerate the icon with:

```powershell
cargo run --release --manifest-path tools/logo-render/Cargo.toml -- design/logo.svg "$env:TEMP\logo-png" assets/icon.ico
```

## Roadmap

The goal is to get as close as the Windows platform allows to
[Vorssaint](https://github.com/vorssaint/vorssaint-utils), not to port macOS
shell features one-for-one. `[x]` means shipped today, `[ ]` means planned, and
items marked **blocked** cannot ship without a driver, administrator rights or a
helper that needs full trust.

Vorssaint features that depend on the macOS Dock, Spaces or menu bar are called
out as not applicable instead of being silently promised. Planned items such as
the speed test, share links and package updates would introduce network access;
those will come with an explicit privacy update rather than weakening the
current no-network rule by accident.

### Suggested order

1. Clipboard search, snippets and a command bar.
2. Alerts, tray readouts and network details.
3. Sound mixer and output switching.
4. Window layouts and an app switcher.
5. Capture, OCR and media tools.
6. A Dynamic Island-style panel and local AI-agent tracking.

### Sleep, energy and display

- [x] Keep awake for 30 min / 1 h / 2 h / indefinitely
- [x] Live countdown, Sleep now and Lock
- [x] Lid-close keep-awake on laptops (requires administrator; portable build only, not the Store MSIX)
- [ ] Keep awake while selected apps are running
- [ ] Keep awake while on AC power or while an external display is connected
- [ ] Battery health and cycle count
- [ ] Dedicated energy-impact view
- [ ] Alerts for sustained CPU, high temperature, memory pressure, low disk and low battery
- [ ] Display brightness for internal panels and DDC/CI monitors
- [ ] Monitor speaker volume and mute
- [ ] Extra brightness / HDR headroom on supported displays
- [ ] Turn Bluetooth off on sleep and restore it on wake
- [ ] Fan control and live RPM — **blocked:** needs a kernel driver or EC access

### System monitoring

- [x] CPU, GPU and memory usage
- [x] CPU + GPU sparkline
- [x] Memory pressure
- [x] Top processes by CPU or RAM, expandable
- [x] Uptime and process count
- [x] Disk usage, read/write throughput, NVMe temperature/health/lifetime and SATA health
- [ ] Configurable tray readouts (CPU, GPU, memory, battery, network)
- [ ] Per-app energy impact and GPU usage
- [ ] Longer, persisted history graphs
- [ ] CPU/GPU/RAM temperatures — **blocked:** needs a driver or vendor SDK

### Network

- [x] Live download and upload rates
- [x] Dual-line throughput graph
- [x] Session totals, active adapter and link speed
- [ ] Local IP address
- [ ] Speed test
- [ ] Wi-Fi SSID and signal strength
- [ ] Per-app network usage (Windows exposes this only partially)

### Appearance and theme

- [x] Auto / Light / Dark
- [x] Offline sunrise-to-sunset scheduling with a built-in city list
- [x] Per-mode `.theme` files
- [x] Follow the Windows accent colour and system mode
- [x] Next-switch countdown
- [ ] Manual latitude and longitude entry
- [ ] Quick appearance toggle and global hotkey
- [ ] Hide desktop icons

### Clipboard, snippets, files and links

- [x] Text clipboard history with limit, de-duplication and clear
- [x] Manual tracking-parameter cleanup
- [ ] Search clipboard history
- [ ] Pinned favourites and entry preview
- [ ] Image and file clipboard entries
- [ ] Paste shortcut and paste as plain text
- [ ] Auto-clear after a delay, sleep or lock while keeping history
- [ ] Automatic URL cleaning
- [ ] Text snippets with clipboard/date/time variables and a searchable menu
- [ ] File and link shelf
- [ ] Explorer cut/paste/rename and paste-image shortcuts
- [ ] Disk image/ISO install helper

### Sound

- [ ] Per-app volume mixer
- [ ] Pin and reorder audio apps
- [ ] Per-app output routing (relies on undocumented Windows audio APIs)
- [ ] Output switcher shortcut
- [ ] Lower volume when headphones disconnect
- [ ] Preferred microphone and input level
- [ ] Mic mute shortcut and tray indicator
- [ ] Music app launch blocker
- [ ] Audio boost above 100% — **blocked:** needs an audio driver or APO

### Windows, apps and shortcuts

- [ ] App switcher with live previews, search and display filters
- [ ] Window layouts, snapping, moving between displays and restoring positions
- [ ] Maximise/fill without creating a new desktop
- [ ] Quit on close
- [ ] Quit and close protection
- [ ] Quit apps list
- [ ] Global hotkey to toggle the panel
- [ ] Command bar for apps, windows, files, clipboard, snippets and menu commands
- [ ] Quick panel
- [ ] Radial menu
- [ ] Scratchpad
- [ ] Cleaning mode
- [x] Empty recycle bin and lock from the panel
- [ ] Quick toggles for desktop icons and ejecting disks
- [ ] Dock previews and Dock clicks — **not applicable:** macOS Dock
- [ ] Fixed Space order — **not applicable:** macOS Spaces

### Keyboard and mouse

- [ ] Smooth scrolling
- [ ] Pointer acceleration toggle
- [ ] Linear scrolling
- [ ] Focus follows mouse
- [ ] Independent vertical and horizontal scroll direction
- [ ] Scroll sideways while holding a key
- [ ] Mouse Back and Forward buttons
- [ ] Mouse button shortcuts and drag gestures
- [ ] Middle click from a precision touchpad (driver-dependent)
- [ ] Per-app exclusions
- [ ] Extra-click filter
- [ ] Key debounce
- [ ] Super key / Caps Lock modifier
- [ ] Central shortcut manager

These need low-level input hooks. They work in the full-trust build, but Windows
UIPI can limit interaction with elevated apps.

### Capture and create

- [ ] Screenshot area, window, screen and scrolling page
- [ ] Annotate, crop, redact, backgrounds, watermarks and pin captures
- [ ] Screen recording with system audio and microphone
- [ ] Trim, blur, zoom and GIF export
- [ ] Camera preview
- [ ] OCR and QR scanning
- [ ] Colour picker
- [ ] Media compress, convert, watermark and extract
- [ ] Share and expiring links (network; requires a privacy update)

### App management

- [ ] App updates from supported feeds
- [ ] Cleaner for caches, logs and leftovers
- [ ] Messaging download organiser
- [ ] Uninstaller with leftover review
- [ ] Port manager

Some of these need administrator rights for machine-wide changes. They work in
a portable EXE with a UAC prompt; the Store MSIX runs at medium integrity and
cannot elevate.

### Dynamic Island and AI

- [ ] Dynamic Island-style floating panel
- [ ] Music, notifications, calendar, timers and downloads sections
- [ ] Local AI-agent tracking (Claude, Codex, OpenCode, Copilot, Cursor)

### Platform limits

- **Administrator features** - lid-close override, machine-wide cleanup and some
  uninstall/power operations. These require a portable EXE running with a UAC
  prompt; the Store MSIX cannot elevate.
- **Drivers** - fan control, audio boost and CPU/RAM temperatures. These require
  a kernel driver or vendor SDK and are not planned.
- **macOS shell features** - Dock previews, Dock clicks and Spaces have no stable
  Windows equivalent.
- **Input hooks** - keyboard and mouse features work in the full-trust build but
  cannot drive elevated windows because of UIPI.

## Contributing

Issues and pull requests are welcome. For anything larger than a bug fix,
please open an issue first so the tiny footprint stays intact.

Before sending a change:

```powershell
cargo fmt
cargo clippy --bin facetwin --all-targets
cargo test
```

Keep the design constraints in mind: native Win32, no webview, no background
services, and no dependency that does not earn its weight. Windows 11 Acrylic
uses DWM and DirectComposition; that is the only GPU-backed path in the app.

## Distribution and signing

FacetWin is distributed as an MSIX package through the Microsoft Store:
[FacetWin](https://apps.microsoft.com/detail/9PFXNJF0JPZW).

Microsoft re-signs the package after Store certification. There is no separate
code-signing certificate to buy or install, and Store installs do not trigger
SmartScreen warnings. Source builds are unsigned; this repository does not
publish signed standalone binaries.

The package identity is fixed by Partner Center:

| Field | Value |
|---|---|
| Package/Identity/Name | `MO-Apps.FacetWin` |
| Package/Identity/Publisher | `CN=8C44CE7B-9280-47BE-84D5-64EA46D7998E` |
| PublisherDisplayName | `MO-Apps` |
| Package family name | `MO-Apps.FacetWin_5j5pww6wyqrs6` |
| Store ID | `9PFXNJF0JPZW` |

Changing any of these after the first Store submission would create a different
app identity. See [`packaging/README.md`](packaging/README.md) for the local
package workflow.

## Support

FacetWin is free and open source, with no accounts, ads or telemetry. If it saves
you some time, you can buy me a coffee at
[buymeacoffee.com/FacetWin](https://buymeacoffee.com/FacetWin).

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).

Forks are welcome. Please use a different name and icon: the FacetWin identity
is not part of the source license.

## Acknowledgements

- [Vorssaint](https://github.com/vorssaint/vorssaint-utils) for the original
  idea and for showing what a focused utility panel can feel like.
- The FacetWin logo is part of this project (`design/logo.svg`).
