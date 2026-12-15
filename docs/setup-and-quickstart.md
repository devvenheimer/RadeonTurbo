# Set up RadeonTurbo on Windows

Use a packaged Windows runtime and a complete, unpacked copy of your game. The source checkout alone cannot launch the game. In this guide, `<runtime-folder>` contains RadeonTurbo and `<game-folder>` contains your game files. Keep them separate.

## Check the files

1. Choose a [Windows download](releases.md). In the standalone launcher, click **Download & install** to set up `%LOCALAPPDATA%\RadeonTurbo`. For a portable setup, extract the whole ZIP to a new writable folder on an SSD. Keep the renderer and its libraries together.

   ```text
   <runtime-folder>\
     RadeonTurbo.exe
     bin\
       Series-S-Renderer\
         Rat.exe
         D3D12\
         shader-replace\
       fsr\
         amd_fidelityfx_loader_dx12.dll
     cache\
     data\
     logs\
   ```

   The runtime can create `cache\`, `data\` and `logs\` as needed. Keep the full FSR distribution and all shader subfolders.

2. Check that `<game-folder>` contains `game_scarlett_master.exe`, the game archives (including `appdata0.rpf`, `common.rpf` and `levels.rpf`) and `data\ttdb\graphics\ttdb_graphics.ttpf`. The folder picker checks only the executable. Missing assets can still cause a crash when entering the world.
3. Use a current Radeon driver and a D3D12 GPU with enhanced barriers. DXR tier 1.1 is required for hardware ray queries. On a dual-GPU laptop, open **Settings → System → Display → Graphics** in Windows, add `<runtime-folder>\bin\Series-S-Renderer\Rat.exe` as a desktop app and select **Options → High performance → Save**. Check that Windows names your dedicated GPU.

## Start the game

1. Open `RadeonTurbo.exe`. Under **Settings**, choose **Browse** and select `<game-folder>`.
2. Start with the recommended Series S settings. On an 8 GB card, leave frame generation and ray tracing off for the first run. If VRAM is tight, close Steam and Discord or disable their hardware acceleration and restart them.
3. Connect your controller before launching so the game picks the right button prompts. Start the game from **Play** and let initial shader compilation finish. Later runs can reuse the cache.
4. Click the game window to capture the mouse. Press **F10** for settings or **F9** for performance information. See [controls and input](controls-and-input.md) for keyboard layouts and controller setup.

If the game closes, check the latest `logs\launcher-play-*.log` and follow the [crash guide](troubleshooting-and-crashes.md). For manual launches, see [Series S helpers](launchers/README.md) or the [renderer CLI](environment-variables.md).

## Move a save

Close the game and back up both profiles. Copy the original profile's **`saves\` and `storage\` together** into `<runtime-folder>\data\7952987A\`. Keep the destination's settings and temporary files separate from the migration.

```text
<runtime-folder>\data\7952987A\saves\
<runtime-folder>\data\7952987A\storage\
```

Check for an extra nested `7952987A` directory before launching. If the old profile came from a direct CLI run, use `Rat.exe config` in that same environment to locate its data directory. Keep the backup until you have loaded the expected save.
