# RadeonTurbo renderer CLI and environment variables

`RadeonTurbo.exe` saves its preferences in `launcher.json`. When launching, it clears inherited `LARP_*` variables and sets its own values for the renderer process. The [PowerShell helpers](launchers/README.md) also clear inherited values and use their own profiles. For a custom environment, start `Rat.exe` directly. A valid environment override can lock the corresponding **F10** setting for that run.

## Run from PowerShell

Open PowerShell in `<runtime-folder>`. Replace `<game-folder>` with the full path to your game directory. Set the paths first so direct commands share the launcher's cache, game data and FSR libraries.

```powershell
$env:LARP_GAME_DIR = '<game-folder>'
$env:LARP_CACHE_DIR = Join-Path $PWD.Path 'cache'
$env:LARP_DATA_DIR = Join-Path $PWD.Path 'data'
$env:LARP_FSR_PATH = Join-Path $PWD.Path 'bin\fsr'
$env:LARP_NO_MODS = '1'
.\bin\Series-S-Renderer\Rat.exe config
```

For a 1080p Radeon Native AA run with ray tracing and frame generation disabled, use the same shell.

```powershell
$env:LARP_RESOLUTION = '1920x1080'
$env:LARP_FRAME_RATE = '60'
$env:LARP_UPSCALER = 'fsr'
$env:LARP_UPSCALER_SCALE = 'native'
$env:LARP_FRAME_GENERATION = 'off'
$env:LARP_NO_RT = '1'
$env:LARP_ANTILAG2 = '1'
.\bin\Series-S-Renderer\Rat.exe run "<game-folder>\game_scarlett_master.exe" --console series-s --execute
```

Choose the following commands independently as needed.

```powershell
.\bin\Series-S-Renderer\Rat.exe precompile --jobs 12
.\bin\Series-S-Renderer\Rat.exe zip-logs
```

- `run` takes the executable path even when `LARP_GAME_DIR` is set. Omitting `--execute` stops after binding. Pass `--console series-s` explicitly to match the launcher. Put game arguments after `--`, for example `--execute -- -skipToIIS`.
- `--stream-budget <MB>` lowers the game's streaming pool. `--card-budget <MB>` lowers the renderer's total card budget when smaller than the system budget. The GUI leaves the stream limit unset until a custom value is enabled. The initial custom field is 3200 MB.
- The **Compile** tab runs `Rat.exe precompile --jobs 12`. This standalone command translates shaders and builds missing pipelines from earlier runs' cached catalog without launching the game.
- `config` shows the effective game, cache and data paths for the current shell. It does not load `launcher.json`. `zip-logs` prints the archive location and included names. Check for missing GUI logs and [review the archive](troubleshooting-and-crashes.md#report-a-crash) before sharing it.

## Renderer defaults and GUI overrides

Defaults below assume a direct run without saved overrides. The GUI column shows initial choices. Saved launcher preferences and GPU recommendations can change them.

| Variable | Direct renderer | GUI launch |
| --- | --- | --- |
| `LARP_GAME_DIR` | Unset. Gives `config` and directory-based tools the game location. | Passes the executable path to `run`. |
| `LARP_CACHE_DIR` | Per-user cache under `%LOCALAPPDATA%` on Windows | `<runtime-folder>\cache` |
| `LARP_DATA_DIR` | Per-user data under `%LOCALAPPDATA%` on Windows | `<runtime-folder>\data` |
| `LARP_FSR_PATH` | Looks for `fsr\` beside the renderer | `<runtime-folder>\bin\fsr` |
| `LARP_DLSS_PATH` | Looks for `dlss\` beside the renderer | Points to `<runtime-folder>\bin\dlss` even if absent. |
| `LARP_RESOLUTION` | Game output size unless overridden | `1920x1080` |
| `LARP_FRAME_RATE` | Game cap. Accepts integers 1–1000. | `60` |
| `LARP_UPSCALER` | DLSS where ready, then FSR, then the game's own. Choices include `fsr`, `off`, `dlss` and `dittosr`. | `fsr` |
| `LARP_UPSCALER_SCALE` | `performance` (0.5) for external upscaling | `native` (Native AA) by default, `1/1` for **Off (Native)** |
| `LARP_FSR_VERSION` | No forced version. The first available exact or dotted-prefix match is used when requested. | `3.1.6` except on RDNA 4 recommendations, which leave it unset. Blank or `default` also clears the pin. |
| `LARP_FSR_FG_VERSION` | Newest available frame generation version unless pinned separately | Unset |
| `LARP_FRAME_GENERATION` | `off`. Use `2x` or `1` for one generated frame per rendered frame. | `off` by default, `2x` when enabled |
| `LARP_FSR_PROXY` | `0`, manual pacing | `0` |
| `LARP_ANTILAG2` | `0`. Accepts `1`/`on` and `0`/`off`. Inactive while frame generation runs. | `1` |
| `LARP_NO_RT` | Unset. Hardware ray queries are available on supported DXR 1.1 devices. | `1` disables ray tracing. The RDNA 4 recommendation sets `0` with at least 12,000 MB detected VRAM. |
| `LARP_AMBIENT_REFLECT_FIX` | `1`. After warm-up, use ray depth for reflection misses in the screen-space fallback. `0` restores the full-size depth proxy. | `1` |
| `LARP_NO_MODS` | Unset. `1` disables the `mods\` directory loader. Separate DLL proxies are unaffected. | `1`, independent of **Trainer compatibility** |
| `LARP_TRAINER` | `0`, controller-hold integration off | `1` by default. **Trainer compatibility** controls this setting independently of F9 and F10. |
| `LARP_DS_TRIGGERS` and `LARP_PROMPTS` | Automatic detection | `1` and `auto` respectively |
| `LARP_AUDIO_LOCK` and `LARP_DSP_REVERB` | Audio page locking off, convolution reverb on | `1` and `0` respectively |

### Resolution and lighting

- `LARP_RESOLUTION` accepts `3840x2160`, `2560x1440`, `1920x1080`, `1664x936`, `1280x720`, `3440x1440` and `5120x1440`. `LARP_NATIVE_OUTPUT` and `LARP_NATIVE_SIZE` take priority in that order.
- On Radeon at 1080p, explicit `LARP_UPSCALER=fsr` and `LARP_UPSCALER_SCALE=native` keep the full 1920×1080 image. Numeric `1.0` follows the normal 16-pixel grid. With `LARP_UPSCALER=off`, set `LARP_UPSCALER_SCALE=1/1` for the game's own 1:1 mode.
- Other scales include `ultra quality` (0.77), `quality` (⅔), `balanced` (0.58), `performance` (0.5), `ultra performance` (⅓) and numbers from 0.33 to 1.0. `adaptive` starts at 1600×896 and adjusts between 1280×720 and 1920×1072 on AMD with 1080p FSR and frame generation off.
- `LARP_NO_RT=1` selects the no-ray-query path. `LARP_ALLOW_NO_RT=1` separately permits startup on a device with no DXR support. That override is off by default and such devices can stall or crash. `LARP_AMBIENT=0` disables the fallback estimate. `LARP_AMBIENT_DIAG=1` logs its dispatches.

## Streaming, memory and recording

The following defaults come from the renderer. The GUI leaves these values unchanged unless indicated. Restart after changing them. For the default-on `LARP_OPT_MIP_*` and `LARP_OPT_PREPARE` switches, `0` or `off` disables the optimization.

| Variable | Default | Behavior |
| --- | --- | --- |
| `LARP_LATE_MOST` | `384` | Retained command-list threshold, valid from 1 to 512. Going above 256 depends on available memory. |
| `LARP_MIP_MAKE_WORKERS` | `1` | Limits background mip creation to 1–4 workers. `0` or `off` makes all workers eligible. |
| `LARP_OPT_MIP_MAKE` | `1` | Sends queued mip texture creation to texture workers. |
| `LARP_OPT_MIP_PRESSURE` | `1` | Controls how streaming pressure affects mip cache admission and recovery. |
| `LARP_OPT_MIP_COPIES` | `1` | Keeps streamed mip textures readable by copies. |
| `LARP_OPT_MIP_BUFFERS` | `1` | Batches retention of upload buffers for mip data. |
| `LARP_OPT_PREPARE` | `1` | Indexes mip textures and planned fill waits. |
| `LARP_ADAPTIVE_TEX` | `1` | Adapts distant texture detail under memory pressure. |
| `LARP_KEPT_MIPS_MB` | Automatic | Below a 14 GiB card target, the ceiling is the target divided by 48, clamped to 64–128 MiB. Larger targets have no separate ceiling. With no budget, nothing is kept unless explicitly requested. `0` disables retention. |
| `LARP_HEAP_DIRECT` | `1` | Requests CPU-mapped GPU upload heaps. Unsupported hardware or failed allocations fall back to the copy queue. `0` disables direct writes. |
| `LARP_VIEW_HEAP` | 1,000,000 views | `uncapped` requests 2,097,152 views if supported. A missing wide replacement uses translation for that shader. |
| `LARP_SHADER_REPLACE` | `shader-replace\` beside the packaged renderer | Supply another folder or `0` to disable replacements. |
| `LARP_CARD_DIFFERS_MB` | `2` | Comparison buffer size in MiB, 1–16. `1` uses a single buffer. |
| `LARP_ONE_QUEUE` | `0` | `1` runs compute submissions on the graphics queue. GUI sets `0`. |
| `LARP_OPT_RECORD_PRIORITY` | `0` | GUI sets `1` for highest recording priority. `ab` alternates modes for comparison. |
| `LARP_SUBRENDER_WORKERS` | Build-dependent | GUI requests `8` unless set to auto. `5` keeps the original worker count. Higher values require a supported game build. |
| `LARP_DEFER_CACHED_COMPUTE` | Resident | `1` defers cached compute pipelines. All GUI presets set `history` to defer only those without prior use. |
| `LARP_AMD_DRAWN_ROOTS` | `0` | All GUI presets set `1` to optimize Radeon graphics root signatures using draw history. |
| `LARP_TEX_COMPACT` | `0` | GUI sets `1` to pack pooled textures. |
| `LARP_TEXTURE_AT_CACHE` | `0` | GUI sets `1` to cache texture lookups per thread. |
| `LARP_COPY_MEMO` | `0` | GUI sets `1` to reuse shadow copy lookups within a command list. |
| `LARP_CARD_TIMES` | `0` | GUI GPU timing sets `1` for per-pass GPU timing during play. This adds overhead. |

The renderer aims below the effective card budget by one sixteenth, with a minimum margin of 256 MiB. Cards with known dedicated memory below 9 GiB use a smaller idle texture heap reserve, including 8 GB Radeons. `--card-budget` does not change that physical memory classification.

## Additional renderer options

The following tables list direct renderer defaults. The GUI explicitly requests `LARP_PRELOAD_THREADS=12`, `LARP_PIPELINE_HOLD_PRIORITY=normal`, `LARP_PIPELINE_WAIT_MS=8` and `LARP_DSTORAGE_STAGING_MB=64`. These worker settings are independent of the standalone `precompile --jobs` option.

### Input and controllers

| Variable | Values | Renderer default | Description |
| --- | --- | --- | --- |
| `LARP_CONTROLS` | `auto`, `mnk`, `pad` | `auto` | `mnk` forces PC Mouse & Keyboard mode; `pad` disables Raw Input mouse capture; `auto` uses KB+M until a gamepad is used. |
| `LARP_SDL_PATH` | Folder containing `SDL3.dll` | Folder containing `Rat.exe` | Sets where the optional SDL controller backend looks for its DLL. See the [controller guide](controls-and-input.md) for SDL and native DualSense support. |
| `LARP_CONTROLS_INI` | `<file>` | Automatic search | Gives an explicit controls file priority. The renderer also checks `bin\`, `bin\data\7952987A\`, the renderer folder, the working directory and the active profile directory in that order. |
| `LARP_MOUSE_SENS` | float (e.g. `1.0`, `1.5`) | `1.0` | Mouse look sensitivity multiplier (can also be set in `controls.ini`). |
| `LARP_MOUSE_INVERT_Y` | `0`, `1` | `0` | Inverts vertical mouse look when `1`. |
| `LARP_WHEEL_SCROLL_INVERT` | `0`, `1` | `0` | Inverts scroll-wheel weapon/radio cycling direction. |
| `LARP_VEHICLE_AUTO_CENTER` | `1`/`on`, `auto`, `0`/`off` | `1` (on) | `0` keeps the vehicle camera where you left it (no auto-center); `auto` holds it free for 1.5 s after mouse motion, then auto-centers smoothly (build 1.0.2.1). Also `vehicle_auto_center` in `controls.ini`. |
| `LARP_KEYBOARD_DRIVING` | `0`, `1` | `1` in Classic PC, `0` otherwise | At the wheel, W / S are gas / brake, A / D steer, Space is the handbrake, and Shift / Ctrl lean (build 1.0.2.1). Also `keyboard_driving` in `controls.ini`. |
| `LARP_PROMPTS` | `auto`, `playstation`, `keys`, `xbox` | `auto` | In-game button icon style, chosen once at start. `auto` = key caps with `LARP_CONTROLS=mnk` or when no controller is connected, PlayStation symbols if a DualSense/DS4 is connected, otherwise Xbox; `keys` = PC keyboard key caps. |
| `LARP_DS_TRIGGERS` | `0`/`off`, `1`/`on`, `2`, `3` | auto (active while a PS pad is connected, including late-connected pads) | `1` forces the title's native PS5 adaptive triggers (`ps5_trigger`), dynamic light bar, R2 vehicle throttle notch, and PS5 rumble curve (build 1.0.2.1); `0` disables all hooks; `2` fixed strong test; `3` PS5 preset demo. Triggers are automatically released (`0x05`) and motors stopped on exit. |
| `LARP_DS_TRIGGER_STRENGTH` | `strong`, `medium`, `weak`, `off` | `strong` | Live adaptive-trigger force intensity scaling, matching the console trigger effect intensity setting. Also adjustable live in `F10 → Controls`. |
| `LARP_DS_TRIGGER_RUMBLE` | `wall` | dynamic vibration (`0x26`) | Scalar trigger rumble fallback style: default uses dynamic 28–80 Hz vibration (`0x26`); set `wall` for rigid feedback (`0x21`). |
| `LARP_DS_LIGHTBAR` | `#RRGGBB`, `off`, `blue`, `red`, `amber`, `magenta`, `white` | dynamic (title-controlled) | Overrides the DualSense LED lightbar with a fixed color (or `off` to disable the LED); leave unset to follow the title's live PS5 light bar (police lights, character colors). Also adjustable live in `F10 → Controls`. |
| `LARP_DS_TOUCHPAD` | `0`/`off`, `map`, `1`/`on`/`auto`, `split` | `auto` (map pan/pinch + gameplay D-pad swipes) | PlayStation capacitive touchpad features over native HID (DualSense USB `0x01`/BT `0x31` and DualShock 4 USB `0x01`/BT `0x11`). `auto`/`on`: world-map 1-finger pan and 2-finger pinch-zoom (build 1.0.2.1) plus gameplay 4-direction D-pad swipes; `map`: map pan/pinch only; `split`: also maps right-half touchpad clicks to `Menu` while left-half clicks stay `View`; `0`/`off`: disables capacitive gestures (physical click stays `View`). |
| `LARP_DS_HAPTICS` | `0`/`off`, `1`/`on` | auto (starts when a PS pad is connected, including late-connected pads) | Routes the title's `PadHaptics` mixer submix to channels 3–4 (the actuators) of the 4-channel USB DualSense audio endpoint via WASAPI (build 1.0.2.1). Channels 1–2 are zeroed, so the DualSense built-in speaker stays silent. Also toggleable in `F10 → Controls`. |
| `LARP_HAPTICS_GAIN_DB` | float dB | `8.0` | Gain in dB applied to the `PadHaptics` USB actuator stream. Also adjustable live (`0` to `+14 dB`) in `F10 → Controls`. |
| `LARP_HAPTICS_LOG` | `0`, `1` | `0` | Logs `PadHaptics` mixer frame rates, drops, and peak levels every 5 seconds. |
| `LARP_PAD_EFFECTS_LOG` | `0`, `1` | `0` | Logs PS5 R2 vehicle throttle notch state transitions. |
| `LARP_MOUSE_CAMERA` | `direct`, `1`, `native` / `stick`, `0`, `off` | `direct` (when MnK is on) | Direct 1:1 mouse camera (no stick deadzone/smoothing, automatic fallback in menus/wheels/non-1.0.2.1 builds). Set to `stick` or `0` to restore right-stick mouse emulation; `LARP_MOUSE_CAMERA_SENS` sets radians per mouse count (default `0.0015`). |
| `LARP_WALK_KEY` | key name(s), e.g. `G` | Classic PC binds `G` | Hold to walk: the left stick is shortened to `LARP_WALK_SCALE`. `walk` in `controls.ini` wins. |
| `LARP_WALK_SCALE` | `0.1`-`0.95` | `0.4` | Left-stick length while the walk key is held (`walk_scale` in `controls.ini`). |
| `LARP_LMB_MELEE` | `0`, `1` | `0` | On foot and unarmed, LMB also presses X (melee); never with a weapon. Needs build 1.0.2.1 (`lmb_melee`). |
| `LARP_ADS_SENS` | `0.1`-`2.0` | `1.0` | Look sensitivity multiplier while aiming a weapon on foot, stick and direct camera (`ads_sensitivity`). Needs build 1.0.2.1. |
| `LARP_STICK_DRAG_RANGE` | `50`-`5000` | `400` | Mouse counts from center to a full stick for the puzzle drag keys (`stick_drag_range`; keys `left_stick_drag` / `right_stick_drag`). |
| `LARP_FLIGHT_MOUSE` | `1` to enable | off | In an aircraft's pilot seat, with flight keys bound (`flight_*`), the mouse flies pitch / roll instead of turning the camera (`flight_mouse`). Needs build 1.0.2.1. |
| `LARP_MAP_MOUSE` | `0` to disable, `wheel` for the wheel only | on (mouse & keyboard) | Mouse on the world map: click = waypoint, drag = pan, wheel = zoom, right click = back. `wheel`: the mouse stays captured on the map (no cursor; moving it does nothing there), the map is moved with the keys, each wheel notch zooms as a trigger press does, and the buttons keep their usual pad buttons (LMB / RMB are the triggers, which zoom too). |
| `LARP_FIRST_PERSON` | `0`, `1` | `0` | The title's own first-person view (also the `F10` `first_person` row and `F7` in game). Game build 1.0.2.1 only. |
| `LARP_PERF_OVERLAY` | `mini` or `small` (small panel); `1`, `medium` or any other value (medium panel); `0`, `off` or blank (no panel) | off | Shows the performance panel (frame rate/time and the layer's counters) from the start; `F9` toggles it in game. Case and surrounding spaces are ignored. Set, it fixes the `F10` menu's start panel row. |
| `LARP_STRETCH` | `0`, `1` | `0` (off) | `1` stretches the picture to the window instead of keeping its aspect with black letter/pillar-box bars on non-16:9 windows. |

### Display, HDR and frame generation

| Variable | Values | Renderer default | Description |
| --- | --- | --- | --- |
| `LARP_DISPLAY_MODE` | `windowed`, `borderless` (`fullscreen`/`exclusive`/`borderless-fullscreen` also accepted, all as borderless) | `windowed` | Enters borderless — a frameless window covering its monitor — at startup. `fullscreen` is not a separate exclusive mode: it posts the same borderless switch as `borderless`. |
| `LARP_NO_TEARING` | `1`, `on`, `true` | unset (off) | Disables `DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING` and `DXGI_PRESENT_ALLOW_TEARING` even when the OS/driver supports them. Use when focused borderless/direct-flip presentation shows a tear band; leave unset when relying on VRR. Does not change the frame-rate cap. |
| `LARP_DARK_TITLE` | `auto`, `1`, `0` | `auto` | Applies Windows 10/11 dark title bar (`auto` follows system theme). |
| `LARP_SKIP_INTRO` | `0`, `1` | `0` | Skips the intro movie at start (the 3840x2160, 450-frame first movie), straight to the menu. No later movie is skipped. |
| `LARP_SKIP_BINK` | `0`, `1`, `all` | `0` | Skips Bink movies: `1` those that play once (logos, intros), `all` the looping ones too (menu backgrounds, which then stay dark). Movies looked up by `GetProcAddress` are not wrapped. |
| `LARP_EXPOSURE` | `-2.0` .. `+2.0` | `0.0` | Live brightness offset in EV (also adjustable live in the `F10` menu). |
| `LARP_HDR` | `0`, `1` | `0` | Enables native HDR10 (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`) when Windows HDR is on. |
| `LARP_HDR_MAX_NITS` | `200..10000` | EDID | Overrides display peak luminance reported to the title in HDR10 mode. |
| `LARP_HDR_PAPER_WHITE` | `80..500` | `150` | SDR HUD / UI brightness in nits when `LARP_HDR=1`. |
| `LARP_SHARPENING` | `off`, or `<0..1>` | `off` (`0`) | Sharpening of the upscaled picture: FSR's own under FSR, NVIDIA Image Scaling's under DLSS, none with the title's own upscaler. |
| `LARP_TEXTURE_DETAIL` | `full`, `1 level down`, `2 levels down` (or `0`, `1`, `2`) | `full` (`0`) | Streamed textures one or two levels coarser than the title asks for, at every distance — for a card whose memory fills. |
| `LARP_HUD_PLACEMENT` | `centered`, `screen edges` | `centered` | Experimental radar placement on native ultrawide output. |
| `LARP_HUD_SCALE` | `50%`, `75%`, `100%`, `125%`, `150%` | `100%` | Experimental radar size, anchored at the bottom left. |
| `LARP_FRAME_GENERATOR` | `dlss`, `fsr`, `mvfg`, `ditto` (or `1`..`4`, in that order) | unset: DLSS where it can generate, else FSR | What generates the frames between the title's (also the `F10` **Frame generator** row; the variable wins over it): NVIDIA DLSS frame generation, AMD FSR's, MVFG (the layer's own, any card) or DittoSR's. A generator named here is not replaced when it fails: frame generation then stays off for the run. |
| `LARP_FG_HUDLESS` | `0`, `off`, `false`, `no` to disable | on | Frame generation excludes the title's interface (DLSS-G `HUDLess` / FSR `HUDLessColor`) by capturing the frame before the UI composite. Set to `0` only if that capture misbehaves; frame generation then works as before it existed. |
| `LARP_FG_CAR_FIX` | `0`, `off`, `false`, `no` to disable | on | FSR 3.1 frame generation only (not FSR 4's ML generator): keeps the player's car from smearing across the road behind it, by swapping AMD's disocclusion pass for a patched build (`patches/fsr3-car-disocclusion.patch`). Requires `amd_fidelityfx_framegeneration_dx12.dll` 4.0.2.4555; the session log says which passes were swapped. |
| `LARP_FG_CAR_SHADOW` | `0`, `off`, `false`, `no` to disable | on | With `LARP_FG_CAR_FIX`. Stops the car's shadow edge from flickering at speed (`patches/fsr3-car-shadow.patch`). |
| `LARP_FG_EDGE_FIX` | `0`, `off`, `false`, `no` to disable | on | FSR 3.1 frame generation only: removes the smeared band along the screen's edges while the camera moves, by fading to the current frame near the edges (`patches/fsr3-edge-fade.patch`). Same DLL requirement as `LARP_FG_CAR_FIX`, independent of it. |
| `LARP_FG_PACE_MADE` | `0` to disable | on | Frame generation paces the shown frames from when the GPU has made the first generated one, not from the title's present. Before, the generated frame reached the screen a generation's GPU time late while the title's own frame kept its slot, so the gaps alternated short and long (judder at an even frame count). `0` restores the old timing. |
| `LARP_DITTOSR_PATH` | `<folder>` | `dittosr\` beside `Rat.exe` | Folder holding DittoSR's `amd_fidelityfx_dx12.dll` (and its `dittosr.ini`): the upscaler `dittosr` and the frame generator `ditto` in the `F10` menu. DittoSR's frame generation is given the frame without the interface and the interface is put back over its frames unmoved (off with `LARP_FG_HUDLESS=0`). |
| `LARP_FSR_AUTO_EXPOSURE` | `0`, `off`, `false`, `no` to disable | title / FSR default | Experimental AMD FSR-only override: clears `FFX_UPSCALE_ENABLE_AUTO_EXPOSURE` when creating the FSR context. Unset preserves the title's flags. Ignored by DLSS and DittoSR. |
| `LARP_FSR_PRE_EXPOSURE` | positive finite float (e.g. `0.25`) | title default | Experimental AMD FSR-only override for `DispatchUpscale::pre_exposure`. Invalid, zero, negative, NaN and infinite values are ignored. Ignored by DLSS and DittoSR. |

### Pipeline and shader caches

| Variable | Values | Renderer default | Description |
| --- | --- | --- | --- |
| `LARP_PRELOAD_THREADS` | `low`, `medium`, `high`, `max` or 1–32 | Automatic, capped at 8 on AMD | Sets worker count during startup and background compilation. Explicit counts override the automatic CPU and memory limits. |
| `LARP_PIPELINE_BLOBS` | `0`, `1` | `1` | With `0`, ignore compiled pipeline files and compile again each run. Catalogs are retained. |
| `LARP_AMD_GLASS_PREPASS` | `0`, `1` | `0` | Keeps breakable-glass shader `cad3ecfdcdcf2a7d` on AMD GPUs when `1` (skipped by default on AMD to prevent `amdxc64` crash). |
| `LARP_LEAVE_OUT` | `<hash1>,<hash2>` (optional `0x` prefix) | unset | Comma-separated 16-hex-char shader hashes whose pipelines should be skipped. Invalid non-empty entries are ignored and logged. |
| `LARP_WARM_BAD` | `0` | on | `0` leaves `warm-bad.txt` unread: pipelines the driver's compiler crashed on are tried again. |
| `LARP_PIPELINE_HOLD_PRIORITY` | `below`, `normal` | `below` | Priority of the compilation workers while the game is held at its menu. `normal` competes with everything else running on the PC for the whole first compilation, for a gain of about 3% in the one measured pair of runs; after the hold the workers are always below normal. |
| `LARP_PRELOAD` | `0`, `1` | `0` | Pipeline preload run: makes the pipelines earlier runs listed, saves the list and blobs, then exits before any input, so the next start's menu hold is short. `LARP_PRELOAD_FLUSH_S` (default `120`) is the longest wait for the blob writer before exiting; the run leaves as soon as every blob is written. |
| `LARP_TILES_AFTER_COPIES` | `0`, `1` | `1` | A map of the streamed geometry's reserved buffers on the graphics queue goes behind every copy the copy queue was sent so far. The copy queue writes other chunks of those buffers at the time, and D3D12's debug layer calls a mapping of a resource with another queue's writes still in the air a race (message 1047): one run saw 41 of them before a page fault on an RX 9070 XT. `0` maps without the wait, as before. |
| `LARP_PIPELINE_CACHE_DIR` | `<folder>` | unset (`pipelines\` under `LARP_CACHE_DIR`) | Folder for the compiled pipeline cache only (`blobs-windows-v1-*`, `created-pipelines.bin`, `created-shaders.bin`, `quad-pipelines.txt`), e.g. on another drive; everything else stays under `LARP_CACHE_DIR`. Created if missing. Also `pipeline_cache_dir = <folder>` in `data\<title id>\settings.ini`; the variable wins over the file. A folder that cannot be created (or is inside the larp source tree) is reported with one warning and the default is used. Moving the folder does not move existing files: copy them, or the pipelines are compiled again. |
| `LARP_WARM_MANIFEST` | `0`, `off`, `false`, `no` to disable; `verify` | on | Keeps `warm-manifest-v1.bin` beside the compiled pipelines (`pipelines\blobs-*\`): for each pipeline compiled in an earlier run of the same build, the name of its file there, so the next start skips a pipeline whose file is already on disk without translating its shaders first. Only used with the compiled pipelines kept on disk (`LARP_PIPELINE_BLOBS=1` and a folder for them). Another larp build, driver, D3D12 runtime, replacement shaders, translation setting, or any other `LARP_`/`VKD3D_` setting except runtime-only ones (`LARP_LOG`, `LARP_PRELOAD*`, `LARP_KEEP_*`, `LARP_QUAD_PREWARM`, ...) starts a new manifest by itself. `verify` translates each such pipeline anyway, warns of any entry naming a different file, and replaces it. |
| `LARP_PIPELINE_BLOBS_MEMORY_MB` | `<MiB>`, `0` to disable | `1024` | Cap on the compiled pipelines kept in memory for the current run when there is no folder for them on disk (the native adapter or driver identity is unavailable); the oldest are dropped first and compiled again if asked for. `0` keeps none. Has no effect while they are kept on disk. |
| `LARP_PIPELINE_WAIT_MS` | `<ms>` (e.g. `8`) | `0` (off) | Opt-in per-frame wait budget (ms) for non-lasting graphics pipelines to eliminate shader-compilation hitches while driving. |
| `LARP_QUAD_VARIANT_WAIT` | `1` | off | A draw waits for its quad mask variant being made, as before. Off: drawn with its base pipeline until the workers have made it (a few frames, the first time), instead of the title's thread making it (up to seconds). |
| `LARP_KEEP_WORLD_LOAD` | `0`, `1` | `0` | Retains up to 256 graphics pipelines during world loading on supported builds, subject to at least 4 GiB of Windows commit headroom. |
| `LARP_KEEP_DRAWN_PIPELINES` | `0`, `off`, `false`, `no` to disable | `1` (on) | Keeps only the graphics pipelines that actual draws asked for in earlier runs (`drawn-pipelines.txt`) resident in RAM at startup to eliminate first-use hitches without requiring 64 GB RAM. Automatically pauses retention if Windows commit headroom falls below 4 GiB, and is disabled during `LARP_PRELOAD=1` runs. |
| `LARP_KEEP_GRAPHICS_PIPELINES` | `0`, `1` | `0` (off) | Keeps warmed graphics pipelines in system RAM to reduce first-use hitches. Enable only with **64 GB or more of installed system RAM** and sufficient Windows commit headroom. The page file and memory committed by other processes affect that headroom. The log reports current commit and the limit at startup, warns below 64 GiB of startup headroom, and checks every 30 seconds for headroom below 8 GiB during play. Set `keep_graphics_pipelines = on` under `[layer]` in `data\<title id>\settings.ini` for a persistent setting. The environment variable takes precedence when set. Restart to apply. |

### Logging, timing and diagnostics

| Variable | Values | Renderer default | Description |
| --- | --- | --- | --- |
| `LARP_LANGUAGE` | `auto`, `en`, `de`, `fr`, `es`, `it`, `pl`, `pt-BR`, `ru`, `tr`, `zh-CN`, `zh-TW` | `auto` (OS UI) | UI/overlay/CLI language (also switchable live in the `F10` menu or via `--lang`). |
| `LARP_LOG` | `<filter>` (e.g. `larp_loader=trace,info`) | unset (`info` in release builds; `info,larp=debug` in diagnostics builds) | Tracing log filter for the session log; falls back to `RUST_LOG` when unset. In a release build the filter is capped at info level however it is set. |
| `LARP_WAIT_SPIN_US` | Integer microseconds, capped at 200 | `0` (off) | Polls briefly before blocking on title single-object waits with a nonzero timeout. Alertable waits bypass polling. A longer spin uses more CPU and can extend a finite wait. |
| `LARP_DSTORAGE_WORKERS` | `<1..64>` (clamped) | logical processors (`available_parallelism()`, 4 if undetermined), capped by installed memory (`4` up to 16 GiB, `6` up to 24 GiB, `12` up to 32 GiB, `16` up to 64 GiB, `24` above, `8` if unknown) | Worker thread count for DirectStorage decompression (unset default shares RAM safely alongside concurrent pipeline compilation and staging buffers; explicit values are not RAM-capped). |
| `LARP_DSTORAGE_STAGING_MB` | `<16..512>` (clamped) | `32` (the title's requested size when unset) | DirectStorage staging buffer size in MiB for fast NVMe drives. |
| `LARP_STACKS_AT_KILL` | `0`, `1` | `0` | `1` prints every thread's stack when the title's 30 s watchdog kills the run (write to address 0, `+0x23cf683`), to name what the frame loop was stuck in. |
| `LARP_GPU_TIMING` | `0`, `1` (and the other words `LARP_D3D12_DEBUG` takes) | `0` | `1` turns late submission off, in every build: each submission is sent to the card, waited for and copied back before the next one is prepared, which is slower but keeps the title and the card in step (for telling whether a fault needs late submission). In a diagnostics build each list is also run and timed on its own, and slow ones are logged with their commands. `0` and the other off words leave late submission on. |
| `LARP_HOST_RAM_FLOOR_MB` | `<MiB>`, `0` | `768` | Least free physical RAM (MiB) for making a new card-side shadow copy; below it copies stay on the host instead. `0` = off. Uploads that return host memory are never gated. |
| `LARP_D3D12_DEBUG` | `0`, `1` (also `off`/`false`/`no`/empty and `on`/`true`/`yes`; case and surrounding whitespace ignored; any other value turns it on with a warning) | `0` | Enables the Windows D3D12 debug layer (requires Graphics Tools optional feature). |
| `LARP_D3D12_DRED` | `0`, `1` (and the other words `LARP_D3D12_DEBUG` takes) | `0` | Device-removed data: on a device removal the log names the command each list stopped at and the faulting GPU address. Small CPU cost. |
| `LARP_NAME_OBJECTS` | `0`, `1` (and the other words `LARP_D3D12_DEBUG` takes) | `0` | Names the host's D3D12 objects, for a report taken outside larp such as NVIDIA Nsight's crash-dump monitor (under vkd3d-proton the names reach the driver only with `debug_utils` in `VKD3D_CONFIG`). `LARP_D3D12_DRED` names them too. |
| `LARP_RT_WHOLE` | `0`, `1` (and the other words `LARP_D3D12_DEBUG` takes) | `0` | Makes ray tracing's structure memory and the positions' pool whole buffers even where the device has tiled resources, for a frame capture whose replay maps the buffers itself. Under Wine `LARP_WINE_NO_SPARSE` already does this. |
| `LARP_CAPTURE_WORLD` | `0`, `1` (and the other words `LARP_D3D12_DEBUG` takes) | `0` | With `LARP_CAPTURE=<folder>` (presented frames saved as PNG files): also saves every 16th frame until the first frame of 500 draws or more, then the 2nd, 6th, 30th and 80th frame after it and every 8th (`LARP_CAPTURE_WORLD_EVERY=<n>`: every nth). |
| `LARP_DUMP_TARGETS` | `0`, `1` (and the other words `LARP_D3D12_DEBUG` takes) | `0` | Diagnostics builds, with `LARP_CAPTURE=<folder>`: dumps the render targets of every frame `LARP_CAPTURE_FRAMES` lists, not only of a frame asked for with the capture key or a file named `now` in the folder. |
| `LARP_PIX` | `0`, `1` (and the other words `LARP_D3D12_DEBUG` takes) | `0` | Loads Microsoft PIX's capture libraries (`WinPixGpuCapturer.dll` and `WinPixTimingCapturer.dll` of the newest version under `%ProgramFiles%\Microsoft PIX`) before the device is made, so PIX can attach to the running process. Compiled pipelines kept on disk are kept apart from those of runs without it. |
| `LARP_PIX_MARKERS` | `0`, `off`, `false`, `no`, `1`, `on`, `true`, `yes`, `log`, `all` (case and surrounding whitespace ignored; unknown values warn and fall back to default) | auto (forwards when PIX is attached via `LARP_PIX` or PIX launch, off otherwise) | Controls decoding and forwarding of Xbox `SetMarker`/`BeginEvent`/`EndEvent`/`InsertGpuMarker` calls to the host D3D12 list/queue. When unset or empty, `LARP_PIX` (or launching under PIX with `WinPixGpuCapturer.dll` / `WinPixTimingCapturer.dll` attached) forwards markers by default. `1`/`on`/`true`/`yes` forces forwarding without PIX attached (useful for RenderDoc/Nsight or manual profiling), `log` logs marker names via `tracing` without forwarding, `all` both forwards and logs, and `0`/`off`/`false`/`no` disables decoding and forwarding even when PIX is attached. Single-atomic check in release builds when off. |
| `LARP_D3D12_GBV` | `0`, `1` | `0` | Requests GPU-based validation when the D3D12 debug layer is enabled. Expect additional overhead. |

### Shader translation and memory management

| Variable | Values | Renderer default | Description |
| --- | --- | --- | --- |
| `LARP_BYTE_VIEWS` | `0` | unset (on where supported) | `0` makes every buffer view by element instead of `ID3D12Device15::TryCreateShaderResourceView` byte-offset views. For bisecting `0x887A0005`. |
| `LARP_SHADER_OPT` | Decimal or `0x` hex bitmask | All passes | Selects cleanup passes on translated shaders. Use `0` to disable all passes when isolating a translation problem. |
| `LARP_SHADER_LOOP_LIMIT` | Positive 32-bit integer, decimal or `0x` hex | Per-stage limits | Diagnostics builds can override the translated loop iteration limit. Unset, invalid, `0` or `1048576` selects the stage defaults (128 for pixel, 256 for vertex or mesh, 4096 for compute). |
| `LARP_LOOP_REPORT` | `1` to enable, `0` to disable | Off | In a diagnostics build, logs the shader hash and loop offset when a translated loop hits its iteration limit. Any set value other than the literal `0` enables it. |
| `LARP_MESH_EDGE_FLAGS` | `1` to enable | Off | Reads each mesh primitive corner as a 9-bit vertex index plus an edge flag. By default all 10 bits form the index. |
| `LARP_DXIL` | Path to `dxil.dll` | Newest installed x64 Windows SDK validator, then DLL search path | Overrides the validator library used by `Rat.exe translate <path> --validate`. |
| `LARP_DEFER_DISCARDS` | `1`, `true`, `on` | off | Experimental AMD RDNA 2 pixel-shader workaround: moves eligible dx.op.discard calls to a shared exit so quad/derivative work can finish before lanes are killed. Opt-in for A/B testing only; blocks with post-discard side effects are left unchanged. |
| `LARP_OWNERLESS_VIEWS` | `<n>`, `0` | `1048576` | How many view-table entries with no resource to free them are kept. A placed view that no longer fits a shape record becomes one, and nothing else frees it: about 15,000 a second once the shapes are full, 16.7 GB after 70 minutes, and the frame time doubles. `0` keeps them all, as before. The oldest past the cap are dropped. A slot still naming a dropped entry reads as no view until the title writes that slot again. |
| `LARP_FAST_HEAP_TABLES` | `0`/`off` to disable (takes effect on restart) | on | Fast-path `(list.id(), heaps)` cache check in `draw::State::heap_buffers` and `view_shifts`. |
| `LARP_OPT_COPY_BATCH` | `0`/`off` to disable (takes effect on restart) | on | Unifies disjoint `pieces_send` + `small_send` + `heapfeed` copies into one `copy_send`, sorts/coalesces contiguous copies, and orders overlapping runs on one `ID3D12GraphicsCommandList7` with a `COPY_DEST` global enhanced barrier. |
| `LARP_DESCRIPTOR_STRIPES` | `0`, `1`, `2` (restart required) | `0` | Controls the locks that serialize writes to descriptor slots. Mode `0` and unrecognized values keep 64 locks selected by the low slot bits. Both experimental modes hash the slot and scale the lock count with heap size, starting at 64. Mode `1` caps it at 1,024 locks (64 KiB per heap). Mode `2` caps it at 16,384 (1 MiB). These modes may help when different slots contend for the same lock. Access to the same slot still serializes. |
| `LARP_OPT_VIEW_MIRROR` | `0`/`off` to disable (takes effect on restart) | on | Skips redundant `null_for` D3D12 calls via per-slot `null_kind`, shadows `strides` to avoid no-op WC GPU memory flushes, and uses a lock-free `is_buffer` bitset in `HostHeap::note_buffer` (on top of the striped `HostHeap::made`). |
| `LARP_OPT_LIST_REUSE` | `0`/`off` to disable (takes effect on restart) | on | Skips redundant `HostList::clear()` in `HostList::reset()` on already-released lists, guards empty `own_back()`, and batches `SPARE_STATES`/`IDLE` locks in `list::recycle()`. |
| `LARP_OPT_RELEASE_HELD` | `0`/`off` to disable (takes effect on restart) | on | Skips contending on `RELEASING` during speculative `queue::release_held` calls (`try_lock` + `RECHECK` handoff), and drops completed release-only COM uploads/shadows on a bounded low-priority `larp-reaper` thread. |
| `LARP_RESIDENCY_PRIORITY` | `0`, `off`, `false`, `no` to disable (takes effect on restart) | on | Sets tiered WDDM residency priorities (`ID3D12Device1::SetResidencyPriority`): `HIGH` for committed render targets, depth-stencil buffers, frame-generation/sharpening surfaces, and card buffer heaps; elevated (`NORMAL`–`HIGH` midpoint) for committed UAV textures, shader-writable card buffers, and CPU-visible VRAM (`GPU_UPLOAD` / NVAPI CVV); untouched `NORMAL` for read-only streamed textures; `LOW` for system-memory upload/read-back/shared heaps so WDDM evicts cold textures and staging memory before hot frame targets on 6–12 GiB GPUs. |
| `LARP_LOOP_EXIT` | `0`, `1` | `1` on Windows, `0` under Wine | Shader translation: a loop that reaches its iteration limit leaves through its own exit instead of returning from inside the loop. The AMD compiler kept the whole program's values live through such loops (for example 256 VGPRs with spills down to 144). A lane stopped by the limit then goes on after the loop (a pixel is no longer discarded there). Measured on an RX 7900 XT under Windows only, never under vkd3d-proton. Part of the shader cache key. |
| `LARP_JOIN_EDGES` | `0`, `1` | `1` on Windows, `0` under Wine | Shader translation: empty edge blocks are left out, so a loop whose exits all lead to one place has one exit block as DXC writes it. Fewer registers on AMD (for example 144 to 72 VGPRs). Exact: no instruction moves. Measured on an RX 7900 XT under Windows only, never under vkd3d-proton. Part of the shader cache key. |
| `LARP_NO_LIVE_QUADS` | `0`, `all`, `<hash1>,<hash2>` | `all` on AMD cards, `0` elsewhere | Shader translation: a pixel shader whose discarded pixels would stay with their 2x2 quad until the end (about 3,400 of this title's pixel shaders) is translated with them leaving at the discard instead. Texture detail right at the edge of alpha-tested surfaces can differ slightly. `0` (or `off`, `false`, `no`) turns it off, `all` (or `1`, `on`, `true`, `yes`) turns it on for any card, a list of 16-digit shader hashes (`0x` before them allowed) limits it to those; `all` in a list takes every shader, and an entry that is no hash is named in the log and leaves the value as unset. Part of the shader cache key: changing it translates the shaders again and recompiles the pipelines of the pixel shaders it changes. |
| `LARP_COHERENT_VIEWS` | `0`, `1` | on for AMD GPUs, off otherwise | Shader translation: marks UAV heap handles globally coherent in compute shaders that write UAVs, run `s_barrier`, and read UAVs. Fixes AMD RDNA WGP cross-CU L0 cache staleness (e.g. deformed NPC mouths in `0aa7934094794dbf`). Part of the shader cache key (its effective value, so a cache made on one vendor is not used on another). |
| `LARP_HEAP_FIRST_LANE` | `0`, `1` | `1` on Windows AMD, `0` on NVIDIA / Wine | Shader translation: scalarizes non-constant, uniform pixel-shader descriptor heap indices via `WaveReadLaneFirst` before the view/sampler heap clamp. Fixes `0x887A0006` (`DXGI_ERROR_DEVICE_HUNG`) view-heap page faults on Windows AMD without touching compute shaders (no green water/lights). Part of the shader cache key. |
| `LARP_EVEN_PACING` | `0`, `1` | `0` | Frame pacing: a frame begins at least one frame interval after the last one began, and is never begun early to catch up after a late one (otherwise a 45 ms frame at a 33 ms cap is followed by one 14 ms later, which frame generation shows as judder). From Zelbrad/VIda-LARP; not yet measured here. |
| `LARP_DXC_JOBS` | `<1..16>` | `min(cores, 4)` | Build-time worker cap for parallel `dxc` replacement shader compilation in `apps/larp/build.rs`. Every source goes through the pool, largest first; each `dxc` peaks near 260 MB, so the default stays near 1 GB. |
