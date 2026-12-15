# RadeonTurbo FAQ

## Which folder should I select?

Select the directory that directly contains `game_scarlett_master.exe`. Keep its archives and `data\ttdb\graphics\ttdb_graphics.ttpf` in their original locations. The launcher, cache and saves live in a separate [runtime folder](setup-and-quickstart.md).

## Is 1080p always rendered at full resolution?

No. The output can stay at 1920×1080 while the internal resolution changes. **FSR Native AA** uses all 1920×1080 pixels on Radeon. **Quality** renders at about 1280×720 and reconstructs the output. **Adaptive** starts at 1600×896 and adjusts during gameplay with AMD FSR and frame generation off. The helper's `Native` setting uses the game's own 1:1 mode.

## What should I try on an 8 GB card?

Use Series S, turn off ray tracing and frame generation, and close other GPU-heavy apps. Steam and Discord can also use VRAM in the background. Try disabling hardware acceleration in each and restarting them. If problems persist, try a custom streaming budget of 3200 MB (`--stream-budget 3200` for the CLI). A lower budget can reduce texture detail. See [VRAM and laptop checks](troubleshooting-and-crashes.md#gpu-selection-and-vram).

## Why did the shaders compile again?

Updates to the renderer, replacement shaders, driver or graphics settings can invalidate earlier work. Keep `cache\` across updates. If compilation repeats on every identical launch, check write access and confirm you are using the same cache directory. Follow the [cache recovery steps](troubleshooting-and-crashes.md#recover-the-shader-cache) before discarding cached work.

## Why are my settings different on the command line?

`RadeonTurbo.exe` saves launcher preferences in `launcher.json` and sets the renderer environment at launch. Direct `Rat.exe` commands use the current shell's environment. The [CLI guide](environment-variables.md) shows how to point both methods at the same cache and saves. A setting fixed at launch may be locked in **F10**.

## Why is my save missing?

With the GUI, look under `<runtime-folder>\data\7952987A\`. A direct run can use a different data directory. Check `Rat.exe config` in the shell used to run the game. Back up the profile before [moving both saves and storage](setup-and-quickstart.md#move-a-save).

## Why do I see keyboard prompts with a controller?

Automatic prompts are selected at startup. Connect the controller before launch and close tools that create duplicate virtual pads. For mouse capture, DualSense effects and SDL controllers, see [controls and input](controls-and-input.md).

## How do I report a crash?

Find the matching session log and exit code, then follow the [reporting checklist](troubleshooting-and-crashes.md#report-a-crash). Review the contents of the `Rat.exe zip-logs` archive before posting it to GitHub Issues.
