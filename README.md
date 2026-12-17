# VDL-FSR

**English** · [简体中文](README.zh-CN.md)

[![Platform](https://img.shields.io/badge/platform-Windows%20x64-blue)](#requirements)
[![GPU](https://img.shields.io/badge/GPU-AMD%20Radeon-red)](#requirements)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-green)](LICENSE)
[![Release](https://img.shields.io/badge/release-v0.4.0-orange)](../../releases)

AMD-focused compatibility layer and launcher for running the **Xbox Series version of the game** on Windows PC — with **FSR 4 upscaling**, **XeSS 2× / 3× / 4× frame generation**, a real-time **XeFGPacing** scheduler, in-game performance overlays and a frosted-glass (glassmorphism) launcher.

> **Bring your own game copy.** This repository contains only source code, tools and documentation. It does **not** include game files, game assets, saves, caches, proprietary SDK binaries or anti-cheat bypasses. The project is independent of the game's developer/publisher and of AMD / Intel / NVIDIA.

---

## Why VDL-FSR

- **AMD-only pipeline, simplified.** Upscaling is automatic: RX 9000 uses FSR 4 FP8; RX 7000 / 6000 use FSR 4 INT8 when the driver supports it, otherwise FSR 3.1.6.
- **Intel XeSS 2× / 3× / 4× frame generation.** Officially XeSS frame generation tops out at 2×; VDL-FSR unlocks up to 4× (3 interpolated frames) for `libxess_fg.dll 1.3.1.78` in memory and adds a pacing engine so generated frames are scheduled evenly instead of bursting.
- **Live F10 switching.** While XeSS frame generation is active, switch **2× / 3× / 4× / Off** in-game without restarting. Frame generation *technology* (FSR 4 vs XeSS) still requires a restart.
- **Smart RX 7000 and older handling.** RX 9000 can choose FSR 4 or XeSS. RX 7000 and older are forced to XeSS, with FSR 4 frame generation greyed out and explained in the launcher.
- **Real stability fixes.** GPU use-after-free on F10 frame-generation off, startup RT `ExecuteIndirect` crash, breakable-glass flicker, missing rain, night-light/glass stripes, and VRAM paging guards are all included.
- **Modern overlays and launcher.** Frosted-glass (glassmorphism) UI styling, F9 performance cockpit, F10 console-style settings menu, GPU/CPU/VRAM telemetry, 13 launcher languages, and in-game English / Chinese overlays.

---

## Quick start

1. Download **`VDL-FSR-0.4.0-win64.zip`** from the [latest release](../../releases/latest) and extract it outside your game folder.
2. Run **`vdl-fsr-launcher.exe`**.
3. Select your game folder (the folder containing `MicrosoftGame.config`) and your VDL-FSR core if needed.
4. Open **Runtimes** in the launcher and install or import the required runtimes:
   - Microsoft Direct3D 12 Agility SDK
   - AMD FidelityFX (FSR 4 / FSR 3)
   - Intel XeSS 3.0.2 (`libxess.dll`, `libxess_fg.dll`, `libxell.dll`)
   - SDL3
5. Pick graphics settings and press **Play**.

Runtime DLLs are **not** bundled with the win64 archive. Install them online from the launcher's Runtimes page, or import the offline runtime packages.

### Frame generation matrix

| GPU | Upscaling | Frame generation | Max rate |
| --- | --- | --- | --- |
| RX 9000 (RDNA 4) | FSR 4 FP8 | FSR 4 FG (default) or XeSS | FSR 4: 2× · XeSS: 4× |
| RX 7000 / 6000 | FSR 4 INT8 if supported, else FSR 3.1.6 | XeSS only | 4× |
| Older Radeon | FSR 3.1.6 where supported | XeSS only | 4× |

> **XeSS 3× / 4× requirement:** `xess\libxess_fg.dll` version **1.3.1.78** (Intel XeSS SDK 3.0.2). Other builds fail the compatibility check and automatically fall back to 2×. XeSS must be selected at startup to create the XeSS swap chain; after startup you can switch between Off / 2× / 3× / 4× live in F10.

### Mode comparison

| Mode | Output frames per real frame | Multi-frame unlock | Pacing | Live switch in F10 |
| --- | --- | --- | --- | --- |
| Native / Off | 1 | No | — | — |
| XeSS 2× | 2 | No | Provider native 2× | Yes |
| XeSS 3× | 3 | Yes | XeFGPacing | Yes |
| XeSS 4× | 4 | Yes (up to 3 interpolated frames) | XeFGPacing | Yes |
| FSR 4 frame generation | 2 max | — | — | — |

### Why not FSR 3 frame generation

- FSR 3 frame generation has known compatibility issues in this AMD pipeline (visual or stability problems), so it is not the recommended path.
- RX 9000: prefer FSR 4 frame generation (up to 2×), or switch to XeSS for 2×/3×/4×.
- RX 7000 and older: FSR 4 frame generation is unavailable and FSR 3 frame generation is avoided; use XeSS 2×/3×/4× instead.
- FSR 4 frame generation itself tops out at 2×; multi-frame 3×/4× is provided by the XeSS path with XeFGPacing.
- RX 9000 therefore prefers FSR 4 frame generation, while RX 7000 and older use XeSS frame generation because FSR 4 FG is unavailable.

### AMD upscaler + frame generator pairing

Upscaling and frame generation are selected independently — they do not need to come from the same vendor:

| GPU | Upscaler | Frame generator | Max FG rate | Notes |
| --- | --- | --- | --- | --- |
| RX 9000 | FSR 4 FP8 | FSR 4 frame generation | 2× | Native FSR 4 pairing; quality and stability first |
| RX 9000 | FSR 4 FP8 | XeSS | 4× | Use for 3×/4× while keeping FSR 4 upscaling |
| RX 7000 / 6000 | FSR 4 INT8 when supported, else FSR 3.1.6 | XeSS | 4× | Avoid FSR 3 frame generation; FSR 4 upscaling works with XeSS FG |
| Older Radeon | FSR 3.1.6 | XeSS | 4× | XeSS frame generation only |

- **FSR 4 upscaling + XeSS frame generation** is a recommended AMD configuration, especially on RX 7000 / 6000 where it combines FSR 4 upscaling with up to 4× frame generation.
- On RX 9000, FSR 4 frame generation is capped at 2×; select XeSS as the frame generator to unlock 3×/4×.
- Changing the frame generation technology (FSR 4 ↔ XeSS) requires a restart; while XeSS is active, Off / 2× / 3× / 4× can be switched live in F10.
- RX 7000 and older: FSR 4 frame generation is unavailable and FSR 3 frame generation has compatibility issues, so the launcher greys out FSR 4 FG with a yellow explanation and points to XeSS.

### Measured performance (RX 9070, XeSS 4×)

> Test platform: **AMD Ryzen 7 9700X · Radeon RX 9070 16GB · 32GB DDR5 · 2560×1440 native resolution**. Log samples from a local run; **not a controlled benchmark**. Scene, graphics quality, driver and background load are not normalized; values only illustrate live multiplier and pacing counters in a high but stable log window.

| Metric | Reading (high stable log window) |
| --- | --- |
| Real frame interval | 24.1 ms (~41.5 fps) |
| Per-generated-frame target | 6.03 ms/frame |
| Output presentation | 41.9 presents/s; 167.7 pictures/s (~4×) |
| Pacing gap | 12.0 ms avg / 4.9 ms min / 56.3 ms max |
| Scheduler | 0 refused; 8.96 ms avg inside |
| Longest Present gap (5 s window) | 34.0 ms; 0 over 50 ms in that window |

**Cross-multiplier log samples** (same test platform: Ryzen 7 9700X / Radeon RX 9070 16GB / 32GB / 2560×1440 native; higher stable windows from different runs, not a controlled same-scene FPS comparison). The Off row is not separately benchmarked: ~41.5 fps is a reference from the 4× real-frame rate; the earlier 60 fps reading came from a 60 fps-capped window and is not a 2K native uncapped baseline. Run an Off test with F9/logs to replace it with exact numbers.

| Mode | Real presents/s | Output pictures/s | Output factor | Pacing |
| --- | --- | --- | --- | --- |
| Frame generation Off (baseline estimate) | ~41.5 | ~41.5 | 1.0× | Not separately benchmarked; reference from 4× real-frame rate |
| XeSS 2× | 43.2 | 86.4 | 2.0× | Provider native |
| XeSS 3× | 39.0 | 117.1 | 3.0× | XeFGPacing |
| XeSS 4× | 41.9 | 167.7 | 4.0× | XeFGPacing |

### In-game keys

- **F9** — cycle performance overlay (Off → simple → full)
- **F10** — open settings menu (graphics, advanced, controls)

---

## Launcher

- **Play**: GPU / VRAM detection, game folder, runtime and shader status, console profile, resolution, upscaler, frame generation, FPS cap, **Prepare shaders** and **Play**.
- **Runtimes**: one-click install or offline import for Direct3D 12 Agility SDK, AMD FidelityFX, Intel XeSS 3.0.2 and SDL3, with SHA-256 verification.
- **Saves**: current saves, manual backups, automatic backups before update/import, restore and import from another installation.
- **Mods**: extra Mods folder for `.dll` / `.asi` mods.
- **Logs**: in-app launcher and runtime log viewer.
- **Settings**: English by default, 13 languages, remembered window state, UI scale, desktop shortcut, F9/F10 font size, PlayStation input / DualSense adaptive trigger / light bar options.

---

## Requirements

- Windows 10 / 11 x64
- AMD Radeon GPU with Direct3D 12, Shader Model 6.6 and hardware ray tracing
- x86-64-v3 CPU with AVX2
- Your own copy of the Xbox Series version of the game
- Direct3D 12 Agility SDK, AMD FidelityFX, Intel XeSS 3.0.2 and SDL3 (installable/importable from the launcher)
- RX 7000 / 6000 FSR 4 INT8 requires a recent Adrenalin driver (26.6.2+ / 26.10.1+); otherwise VDL-FSR falls back to FSR 3.1.6
- For NVIDIA cards, use [VODKA](https://github.com/skuza-oss/vodka) instead

---

## Build from source

Prerequisites: Rust toolchain (see `rust-toolchain.toml`), Node.js + npm, Windows build tools.

```bash
# 1) Main executable
cargo build --release -p larp
# output: target/release/vodka.exe  (shipped as vdl-fsr.exe)

# 2) Launcher frontend + Tauri executable
cd launcher
npm ci
npm run build
cargo build --release --manifest-path src-tauri/Cargo.toml
# output: launcher/src-tauri/target/release/larp-launcher.exe
#         (shipped as vdl-fsr-launcher.exe)
```

Useful source files:

- `crates/larp-gpu/src/xeunlock.rs` — validated in-memory multi-frame unlock for `libxess_fg.dll 1.3.1.78`
- `crates/larp-gpu/src/xepacing.rs` — XeFGPacing scheduler / wall-clock fallback
- `crates/larp-gpu/src/xefg.rs` — XeSS frame generation and live 2× / 3× / 4× / off switching
- `launcher/src/` — Tauri launcher UI and localization
- `scripts/verify-xess-rx7000.ps1` — validates XeSS swap-chain usage on RX 7000 and older from logs
- `scripts/test-xess-rx7000-sim.ps1` — self-test for the verification script

---

## FAQ

**Is this free?** Yes. Free to use, share and redistribute. It is never sold, and nobody is authorized to charge for it.

**Why are 3× / 4× available on XeSS but not FSR 4?** FSR 4 frame generation in this pipeline is limited to 2×. The XeSS 3× / 4× path requires the exact `libxess_fg.dll 1.3.1.78` runtime; the launcher and in-game menu keep FSR 4 at 2× and disable 3×/4× when FSR 4 is selected.

**XeSS 3× / 4× logs 3× numbers but motion feels like 1×?** That was the burst problem addressed in 0.4.0 by XeFGPacing. Check `logs/launcher.log` for `XeFG pacing:` lines after launching a game with 3× or 4× enabled.

**Why does changing frame generation technique restart the game?** FSR 4 and XeSS create different swap-chain paths. Rate changes (2× / 3× / 4× / off) are live once XeSS is active; switching between FSR 4 and XeSS takes effect on next launch.

**Why English by default?** Launcher default language is English. Switch to 简体中文 / 繁體中文 or any of the 13 languages in Settings → Language.

**Where are logs?** `logs\launcher.log` beside the launcher installation, plus crash logs in the game data folder.

---

## Credits and license

Licensed under **GPL-3.0-or-later** — see [LICENSE](LICENSE).

This is a downstream iteration by **hajiyang**. Special thanks to **VODKA** and **vodka-rdna** for the compatibility-layer foundation, AMD workarounds and upstream iteration. Built on the work of:

- [VODKA](https://github.com/skuza-oss/vodka) by skuza-oss and contributors — base runner
- [vodka-rdna](https://github.com/VGLALALA/vodka-rdna) by VGLALALA and contributors — AMD compatibility fixes and upstream iteration
- larp / larp AMD contributors — shader and AMD workaround heritage
- OptiScaler / AMD-NR contributors and **Coldwood1026** — XeFG unlock research and XeFGPacing approach
- AMD FidelityFX and Intel XeSS SDKs and their respective authors

Trademarks and SDKs belong to their respective owners. This project is not affiliated with or endorsed by the game's developer/publisher, AMD, Intel or NVIDIA.
