# Series S launch helpers

These optional Windows scripts use `bin\Series-S-Renderer\Rat.exe`. Copy the four scripts in this directory together into `<runtime-folder>`, alongside `RadeonTurbo.exe`. Keep the [runtime layout](../setup-and-quickstart.md) intact.

1. Run `1-Select-Game-Folder.bat` to choose the folder containing `game_scarlett_master.exe`. It writes the folder path to the first line of `game-dir.txt` in UTF-8. You can also use the file saved by the GUI. If the GUI already has a folder saved in `launcher.json`, change it in Settings too.
2. Run `Series-S-1080p.cmd` for adaptive FSR or `Series-S-Native-1080p.cmd` for FSR Native AA. Both use `Series-S-1080p.ps1`, target 1920×1080 and disable frame generation and ray tracing. They set `LARP_NO_MODS=1` to disable the `mods\` directory loader. Separate DLL proxies are unaffected. The wrappers use the machine's PowerShell script policy.
3. Check `logs\series-s-1080p-*.log` for renderer diagnostics. The helpers use `cache\` and `data\` in the same folder as the GUI.

## PowerShell options

Run these examples from `<runtime-folder>`. Choose one command per run.

```powershell
.\Series-S-1080p.ps1 -Scale NativeAA -CheckOnly
.\Series-S-1080p.ps1 -Scale Quality -StreamBudget 3200
.\Series-S-1080p.ps1 -Scale NativeAA -Precompile
```

| Option | Effect |
| --- | --- |
| `-Scale` | `Adaptive` by default. Other choices are `NativeAA`, `90`, `83`, `UltraQuality`, `Quality` and `Native`. `Native` uses the game's 1:1 mode with FSR off. |
| `-CheckOnly` | Checks the required paths for the selected command and runs its help. It does not start gameplay or test the GPU. |
| `-Intro` | Keeps the normal intro. |
| `-StreamBudget` | Sets a lower streaming limit in MB for play or preload. Leave it unset for the renderer's normal budget. |
| `-Precompile` | Runs `Rat.exe precompile --jobs 12` on a catalog from previous runs. No game folder is needed. |
| `-Preload` | Runs a warm-up through the game executable and exits before gameplay. Use the same scale as for play. |
| `-GpuTiming` | Enables per-pass GPU timing with additional overhead. |
| `-LegacyRoots`, `-ResidentCompute` | For diagnostics at any scale, omit the AMD root signature optimization or keep cached compute pipelines resident. |

The script builds its own child environment and clears inherited `LARP_*` values. It reads optional `frame_rate`, `fsr_upscaler_version` and `fsr_fg_version` entries from `options.ini` in the runtime folder. It does not load `launcher.json`. For other overrides, use the [direct CLI](../environment-variables.md).
