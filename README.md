![RadeonTurbo](launcher/assets/hero_banner.jpg)

# RadeonTurbo

[![License – GPL-3.0-or-later](https://img.shields.io/badge/License-GPL--3.0--or--later-b22234)](LICENSE)
![Windows x64](https://img.shields.io/badge/Windows-x64-0078D4)
![Direct3D 12](https://img.shields.io/badge/Graphics-Direct3D%2012-344154)
![AMD Radeon](https://img.shields.io/badge/AMD-Radeon-ED1C24)

RadeonTurbo is a Rust compatibility layer for running Xbox Series software on Windows x64. The Direct3D 12 renderer targets AMD Radeon GPUs, with particular attention to texture streaming and shader performance on 8 GB cards. A standalone Rust/egui launcher, `RadeonTurbo.exe`, manages the Series S profile.

[Quick start](#quick-start) · [Launcher guide](#launcher-guide) · [Performance](#performance-snapshot) · [Renderer](#renderer-capabilities) · [Build](#building-from-source) · [Documentation](#documentation) · [Support](#support-the-project)

> [!IMPORTANT]
> Supply your own copy of the game. This repository contains no game files, copyrighted game code, or game assets. RadeonTurbo is an independent [GPL-3.0-or-later](LICENSE) project. It is not affiliated with or endorsed by any game developer, publisher, or hardware vendor.

## Quick start

**Windows x64 · [Preview 1](https://github.com/devvenheimer/RadeonTurbo/releases/tag/v0.1.0-preview.1)**

| Download | How to use it |
| --- | --- |
| [RadeonTurbo.exe](https://github.com/devvenheimer/RadeonTurbo/releases/download/v0.1.0-preview.1/RadeonTurbo.exe) | Open the launcher and select **Download & install**. It verifies the ZIP against a built-in SHA-256 hash and installs to `%LOCALAPPDATA%\RadeonTurbo`. |
| [Portable ZIP](https://github.com/devvenheimer/RadeonTurbo/releases/download/v0.1.0-preview.1/RadeonTurbo-Windows-x64.zip) | Extract the entire ZIP to a new writable folder on an SSD. The launcher inside works offline. |

1. Choose **one** download above. GitHub’s automatic source archives require a separate build. See [setup and quick start](docs/setup-and-quickstart.md) for details.
2. In `RadeonTurbo.exe`, go to **Settings**. Use the native folder picker to select the unpacked game folder containing `game_scarlett_master.exe` and its data files. The launcher detects the GPU through DXGI. You can adjust resolution, scaling, frame cap, streaming budget, and recording workers here.
3. In **Play**, choose **Native AA** for full-resolution 1080p on the tested RX 6600 configuration. **FSR Quality** renders at 720p internally, **Adaptive** varies the render resolution, and **Ray tracing** enables hardware RT. Start the game from this tab.
4. Press **F9** for performance metrics or **F10** for in-game settings. See [controls and input](docs/controls-and-input.md) for keyboard, mouse, and controller bindings.

After your first run, use the **Compile** tab to build missing pipelines from the cached catalog. It runs `Rat.exe precompile --jobs 12` and shows progress and console output.

## Launcher guide

`RadeonTurbo.exe` is a standalone Rust GUI launcher that manages the Series S runtime without needing batch files. All changes save automatically to `launcher.json` and keep `game-dir.txt` in sync for CLI tools.

### Play tab presets

| Preset | What it configures |
|---|---|
| **Native AA** | `1920×1080` output at 100% internal resolution with AMD FSR Native AA, ray tracing off, and the per-ray depth reflection fix on. |
| **FSR Quality** | `1920×1080` output upscaled from `1280×720` (67%) via AMD FSR, ray tracing off, reflection fix on. Best for extra GPU headroom. |
| **Adaptive** | `1920×1080` output with dynamic FSR scaling (`1280×720` to `1920×1072`) that adjusts based on frame rate, GPU load, and VRAM headroom. |
| **Ray tracing** | Enables hardware ray tracing (`LARP_NO_RT=0`) while keeping your current resolution and scaling settings (intended for 12 GB+ GPUs). |

All launcher presets use the same startup settings for Play and Precompile. During play, the renderer uses dispatch history to defer unused cached compute pipelines when safe (`LARP_DEFER_CACHED_COMPUTE=history`). On AMD GPUs, it also optimizes graphics root signatures using draw history (`LARP_AMD_DRAWN_ROOTS=1`). Switching FSR scale can still trigger a fresh check of the pipeline cache.

The Play tab also includes shortcuts for **Open game folder**, **Open logs**, and **Close launcher on Play**.

### Settings tab reference

#### Game location & Auto-Detect
- **Game folder (`Browse...`):** Points the launcher at your unpacked game folder (validates that `game_scarlett_master.exe` is present).
- **Auto-Detect for My GPU** uses DXGI to select the hardware GPU with the most dedicated VRAM. It applies recommended settings such as FSR `3.1.6` with RT off on 8 GB RDNA 2/3 cards and runtime-default FSR with RT on for 12 GB+ RDNA 4 cards.

#### Display & Upscaling
| Setting | Options / Default | What it does |
|---|---|---|
| **Resolution** | `1280x720`, `1664x936`, `1920x1080` *(default)*, `2560x1440`, `3840x2160` | Sets the game's output resolution (`LARP_RESOLUTION`). |
| **Frame rate cap** | `30`, `40`, `60` *(default)*, `120`, `240` FPS | Limits the rendered frame rate (`LARP_FRAME_RATE`). |
| **FSR Frame Generation** | Off *(default)* / On | Sets `LARP_FRAME_GENERATION=2x` when enabled and `LARP_FRAME_GENERATION=off` when disabled. Leave off for lowest latency and accurate native benchmarks. |
| **AMD Anti-Lag 2** | On *(default)* / Off | Enables Radeon Anti-Lag 2 input-latency reduction (`LARP_ANTILAG2`; automatically bypassed while frame generation is active). |
| **Upscaler** | `AMD FSR` *(default)* / `Off (Native)` | Selects AMD FidelityFX Super Resolution or the game's own 1:1 mode. **Off (Native)** sets `LARP_UPSCALER=off` and `LARP_UPSCALER_SCALE=1/1`. |
| **FSR scale** | `Native AA (100%)` *(default)*, `Ultra Quality (77%)`, `Quality (67%)`, `90% Scale`, `83% Scale (1600x896)`, `Adaptive` | Sets the internal FSR render scale (`LARP_UPSCALER_SCALE`). **Native AA** renders true `1920×1080`. |
| **FSR version** | `3.1.6` *(default)*, `4.1.2`, `default` | Requests a specific FidelityFX runtime version (`LARP_FSR_VERSION`). `3.1.6` is recommended on RDNA 2/3. |

#### Graphics, RDNA tuning & Behavior
| Setting | Options / Default | What it does |
|---|---|---|
| **Hardware ray tracing** | Off *(default)* / On | Toggles `LARP_NO_RT`. When off, uses the RDNA2 screen-space lighting/reflection path and `no-ray-queries` compute variants for much higher FPS on 8 GB cards. |
| **Per-ray depth reflection fix** | On *(default)* / Off | Shown when RT is off (`LARP_AMBIENT_REFLECT_FIX`). Fixes pure-white indoor surfaces, glass, NPC eyes, and sunglasses by binding half-res `RAY_DEPTH` (`t331`). |
| **Custom stream budget (MB)** | Managed by renderer *(default)*, or `1500–3977 MB` slider | Lets the renderer automatically size texture streaming to your VRAM, or overrides it with `--stream-budget` if you want a stricter cap. |
| **Recording workers** | `8` *(default)*, `6`, `5`, `auto` | Controls parallel command-list recording threads (`LARP_SUBRENDER_WORKERS`). Lowering to `6` can free CPU headroom on 6-core CPUs if needed. |
| **GPU pass timing** | Off *(default)* / On | Enables per-pass GPU timestamp profiling (`LARP_CARD_TIMES`) for logs and diagnostics. Adds small overhead — leave off for normal play. |
| **Trainer compatibility** | On *(default)* / Off | Toggles `LARP_TRAINER` (shared controller-hold compatibility page). The built-in **F9** performance HUD and **F10** settings menu always work independently. |
| **Skip intro** | On *(default)* / Off | Passes `-skipToIIS` to jump past startup intro logos straight to loading. |
| **Close launcher on Play** | On *(default)* / Off | Exits `RadeonTurbo.exe` after launching the game to free RAM and GPU resources. |

### Compile tab

The replacement shader count includes only top-level `.dxil` files in `shader-replace/`. Variants in subdirectories are excluded. You can follow progress in the scrollable 500-line log, **Cancel** the task, or select **Open logs folder**.

### Runtime layout

```text
RadeonTurbo/
├── RadeonTurbo.exe
└── bin/
    ├── Series-S-Renderer/
    │   ├── Rat.exe
    │   ├── D3D12/
    │   │   └── D3D12Core.dll
    │   └── shader-replace/
    │       └── no-ray-queries/
    └── fsr/
        └── amd_fidelityfx_loader_dx12.dll
```

This shows the key paths only. Keep the other runtime libraries and DXIL files supplied with the package. *(Yes, the renderer executable is named `Rat.exe` for **Ra**deon**T**urbo — the entire Rust source is in this repository so you can inspect or compile it yourself.)*

### Command line

Run these commands from the package root in PowerShell. Replace `<game-folder>` with your game directory. The environment settings below share the launcher's cache, data, and FSR paths.

```powershell
$env:LARP_CACHE_DIR = Join-Path $PWD 'cache'
$env:LARP_DATA_DIR = Join-Path $PWD 'data'
$env:LARP_FSR_PATH = Join-Path $PWD 'bin\fsr'
$env:LARP_NO_RT = '1'

.\bin\Series-S-Renderer\Rat.exe run "<game-folder>\game_scarlett_master.exe" --console series-s --execute
```

Once a run has populated the pipeline catalog, rebuild missing pipeline state objects (PSOs) without starting the game. To collect logs for troubleshooting, use the second command.

```powershell
.\bin\Series-S-Renderer\Rat.exe precompile --jobs 12
.\bin\Series-S-Renderer\Rat.exe zip-logs
```

<details>
<summary>Key LARP_* switches and renderer defaults</summary>

These defaults apply when running `Rat.exe` directly with the variables unset. The launcher clears inherited `LARP_*` variables and applies its own settings.

| Variable | Renderer default | Effect |
|---|---|---|
| `LARP_NO_RT` | `0` | Set to `1` to disable host ray tracing, as in the RX 6600 launcher profile. |
| `LARP_AMBIENT_REFLECT_FIX` | `1` | Use half-resolution depth for non-RT reflection misses. |
| `LARP_MIP_MAKE_WORKERS` | `1` | Allow 1–4 texture workers to place queued mips. Set `0` to allow all workers. |
| `LARP_LATE_MOST` | `384` | Request an in-flight list ceiling of 1–512, subject to headroom checks above 256. |
| `LARP_OPT_MIP_PRESSURE` | `1` | Enable streaming pressure hysteresis and mip cache admission controls. |
| `LARP_CARD_TIMES` | `0` | Set to `1` for GPU timing diagnostics. |

See the [environment variable reference](docs/environment-variables.md) for more options.

</details>

## AMD GPU compatibility

| Coverage | Hardware |
|---|---|
| **Tested** | Radeon RX 6600 8 GB (RDNA 2, Navi 23) with SAM/ReBAR and `GPU_UPLOAD` active |
| **Intended** | Radeon RDNA 2, 3, and 4 cards with 8–24 GB of VRAM. Other models have no benchmark results here. |

On 8 GB cards, disabling hardware acceleration in Steam and Discord can leave more VRAM available for streaming.

## Performance snapshot

*Test rig: AMD Radeon RX 6600 8 GB (Navi 23, SAM/ReBAR `GPU_UPLOAD` active) + Ryzen 5 3600 (6 cores, 12 threads, 32 GB RAM) · Xbox Series S profile · Native 1920×1080 AMD FSR 3.1.6 Native AA · Frame generation OFF · Ray tracing OFF (`LARP_NO_RT=1`).*

| Build | Median FPS | Gain vs `larp` |
|---|---:|---:|
| **`larp`** | ~18 FPS | Baseline |
| **Vodka** | ~20 FPS | +11% |
| **RadeonTurbo (Current)** | **28.35 FPS** | **+57.5%** *(+41.8% vs Vodka)* |

In testing on the 8 GB RX 6600, RadeonTurbo averages **~5.1–5.3 GB of VRAM** (~5.2 GB median), staying comfortably under the ~5.5 GB Windows VRAM budget with `0` over-budget windows. Disabling hardware acceleration in Steam and Discord helps preserve that headroom on 8 GB cards.

## Renderer capabilities

### Radeon shader translation and replacements

The GFX10-to-DXIL translator handles wave32 and wave64 execution. It scalarizes uniform descriptor reads with `waveReadLaneFirst`, eliminates dead code and redundant loads, and coalesces adjacent buffer reads into wider loads. A compiler crash guard protects compilation. Native Windows PSO caches are scoped by adapter, driver version, and PIX mode.

On RDNA 2, scalarizing uniform loads and shortening register lifetimes lets selected heavy tiled-lighting shaders reach **128 VGPRs and four-wave occupancy**. Verification includes inspecting AMD driver-cache ELF output for scratch usage, checking for zero scratch on tuned shaders, and checking quad-mask safety. Alternate compute paths skip ray queries when host ray tracing is disabled.

| Shader inventory | Count |
|---|---:|
| Replacement programs in the tested package | **131** (103 compute, 23 pixel, 5 vertex) |
| Alternate `no-ray-queries` compute variants | 10 |
| Total packaged DXIL binaries, including extended-heap variants | 236 |
| HLSL replacement sources in the public `shaders/replace/` tree | **87** |

The public HLSL sources cover only part of the packaged set. Building this checkout alone cannot reproduce all 131 replacement programs.

### VRAM and texture streaming

- Cards with **less than 9 GiB** of dedicated VRAM use a small-card memory policy. On eligible Radeon hardware, the renderer packs small buffers into 256 KiB copy heaps and can move spilled read-only shadow copies back into VRAM.
- On supported Windows 11 24H2 or newer configurations with a large BAR exposed through SAM/ReBAR, the CPU can write directly to `GPU_UPLOAD` heaps.
- Four texture pressure levels use hysteresis and bounce detection to avoid repeated changes near a threshold. A scan-resistant mip cache and weak references let the renderer reuse textures without keeping every mip resident.
- By default, one background worker can place queued mip textures. This limits contention on Direct3D 12 driver locks.

### CPU and Direct3D 12 submission

The default in-flight command-list ceiling is **384**. A request above 256 requires **more than 32,768 free dynamic descriptors**, zero descriptor allocation refusals, and sufficient memory headroom. The renderer falls back to 256 if those checks fail and honors lower requested limits.

The renderer deduplicates and merges barriers, skips redundant fixed-function state changes, and double-buffers storage for graphics work differences. It batches upload-buffer retirement and keeps streamed textures in copy-readable states where possible. Supported builds can use up to eight recording workers.

### Image quality, input, and audio

- **Non-RT reflections.** With `LARP_NO_RT=1`, the default reflection fix binds half-resolution `RAY_DEPTH` (`t331`) in place of opaque visibility depth (`t101`). This prevents flat-white reflections on interior surfaces, eyes, and glasses.
- **Native and adaptive FSR.** At scale 1.0, AMD FSR 3.1.6 Native AA bypasses the 16-pixel height clamp for a true 1920×1080 render. Adaptive FSR at 1080p output steps between 1280×720 and 1920×1072 internally.
- **Latency and input.** The runtime integrates AMD Anti-Lag 2 and supports XInput, native DualSense HID, and keyboard and mouse input.
- **Storage and sound.** DirectStorage handles data streaming. Audio support includes XMA and Opus.

## Building from source

Use Windows x64 with the MSVC C++ Build Tools and a Windows SDK containing `dxc.exe` and its adjacent `dxil.dll`. The [Rust toolchain file](rust-toolchain.toml) pins Rust **1.98.1** for `x86_64-pc-windows-msvc`. Set `DXC` to the compiler path if automatic detection fails.

The GPU build script fetches and verifies the required **FidelityFX SDK 2.4.0** sources with `curl` and applies the bundled patches. For an offline SDK checkout, point `LARP_FFX_DIR` at its root.

Run from the repository root. The launcher has its own Cargo workspace and lockfile.

```powershell
cargo build --release -p larp
cargo test -p larp-gpu --lib --locked
cargo build --release --manifest-path launcher/Cargo.toml
cargo test --manifest-path launcher/Cargo.toml --locked
```

The default outputs are `target\release\Rat.exe` and `launcher\target\release\RadeonTurbo.exe`. To use them, place each executable in the corresponding [runtime layout](#runtime-layout).

`cargo build --release -p larp` also compiles the 87 public HLSL replacement sources into `target\shader-replace\`. Copy that directory alongside `Rat.exe`, including its subdirectories. Supply the external runtime DLLs (Agility SDK and FidelityFX loader) and any additional packaged DXIL files separately.

## Documentation

| Guide | Topics |
|---|---|
| [Setup and quick start](docs/setup-and-quickstart.md) | Package layout and first launch |
| [Controls and input](docs/controls-and-input.md) | Controllers, keyboard, mouse, and bindings |
| [Environment variables](docs/environment-variables.md) | Runtime options and diagnostics |
| [Troubleshooting and crashes](docs/troubleshooting-and-crashes.md) | Logs, startup failures, and GPU crashes |
| [FAQ](docs/faq.md) | Common questions |
| [Releases](docs/releases.md) | Packages and updates |
| [Contributing](CONTRIBUTING.md) | Tests, shader verification, and cache compatibility |

## Support the project

RadeonTurbo is free and open source under GPL-3.0-or-later. If this project improved your performance or saved you time and you'd like to support ongoing development, donations are always appreciated:

| Coin | Network | Address |
|---|---|---|
| **Bitcoin (BTC)** | Bitcoin | `bc1q58hq7vcm6uz5tedz7qnk6t7jp36gt5lhurdvt7` |
| **Ethereum (ETH)** | Ethereum (ETH) | `0x12D388354179b57f461190D547ecEeF88EC2C13c` |
| **Solana (SOL)** | Solana | `iHf5pphsB7rtFwgsKXLVVCAeauPKtYe47oNa7pCoEEh` |
| **Litecoin (LTC)** | Litecoin (LTC) | `LZcshmRRoKaSbVy2L7VAr87igTRBRSdZSs` |

## Credits and license

RadeonTurbo builds on [LarpCity](https://github.com/larpcity/larp), [VIctory](https://github.com/Marvisak/VIctory), and [CNF's original `larp` (`1c2a608`)](https://github.com/larpcity/larp/tree/stock-original). These projects and [Darner](https://github.com/tyr0nsur/Darner) are licensed under GPL-3.0-or-later. [XCL](https://github.com/ivall/xcl) (GPL-2.0-only) served as a behavioral reference. Thanks to the upstream contributors and Radeon testers who shared hardware measurements and crash diagnostics.

RadeonTurbo is licensed under [GPL-3.0-or-later](LICENSE).
