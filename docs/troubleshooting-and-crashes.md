# Troubleshooting and crashes

Start with the latest `<runtime-folder>\logs\launcher-play-*.log`. For a helper launch, look for `series-s-1080p-*.log` instead. Compare the timestamp with the last entry in `<runtime-folder>\data\7952987A\crashes.log` if one exists. Save a copy before retrying.

## Read the exit code

An exit code identifies the kind of failure. The last error and the module or offset in the crash entry help narrow down the cause.

| Decimal | Hex | Meaning | First check |
| --- | --- | --- | --- |
| `-2005270523` | `0x887A0005` | DXGI device removed | Check for a driver reset or VRAM pressure. Retry at stock GPU settings with ray tracing and frame generation off. |
| `-1073741819` | `0xC0000005` | Access violation | Record the faulting module. If it is `amdxc64.dll` during compilation, check the Radeon driver and try a clean pipeline cache. |
| `-1073740791` | `0xC0000409` | Fail-fast termination | If the log says `WaterTarget: no host copy of the texture`, check the selected GPU and memory headroom. |
| `-2147483645` | `0x80000003` | Breakpoint or assertion | Check the last crash offset and verify game assets. If this started after a settings change, revert it. |

## Check the installation

- **Renderer missing** — Verify `<runtime-folder>\bin\Series-S-Renderer\Rat.exe` and its adjacent `D3D12\` and `shader-replace\` directories. Restore matching files from the [package](releases.md). With FSR selected, check `<runtime-folder>\bin\fsr\amd_fidelityfx_loader_dx12.dll` as well.
- **Crash when entering the world** — Verify the complete game archives and `<game-folder>\data\ttdb\graphics\ttdb_graphics.ttpf`. The latter is 34,411,776 bytes in the referenced game build. Restore missing or damaged files from your own complete copy. Recheck the selected folder in Settings.
- **Crash after changing resolution or importing settings** — Restore the launcher's recommended resolution. With the game closed, back up and rename `data\7952987A\settings.ini` to test with fresh game settings. Keep `saves\` and `storage\` intact.
- **Precompile reports an unknown argument** — Use `Rat.exe precompile --jobs 12` as a separate command in the [runtime environment](environment-variables.md). It builds from an existing pipeline catalog. Play once first if there is no catalog.

## GPU selection and VRAM

1. On a laptop, open **Windows Settings → System → Display → Graphics**. Add `<runtime-folder>\bin\Series-S-Renderer\Rat.exe` as a desktop app. Select **Options → High performance**, verify the dedicated GPU name and save. Restart the game and check the adapter in the session log.
2. Check for a current Radeon driver. A message about missing D3D12 enhanced barriers indicates a capability or driver issue. Clearing the shader cache cannot add a missing device feature.
3. On an 8 GB card, close browsers, overlays and recording tools. Exit Steam and Discord or disable hardware acceleration in both and restart them. Try Series S at 1080p with FSR Quality, frame generation off and ray tracing off.
4. If memory pressure persists, test a custom stream budget of 3200 MB in the launcher. For a direct run, add `--stream-budget 3200` before `--execute`. Lower it further only if needed. This caps streamed geometry and textures, so watch for reduced detail or repeated loading. `--card-budget` separately lowers the renderer's overall memory budget. Change one setting per run.

## Recover the shader cache

Close the game and any compilation process first. For a direct launch, check `Rat.exe config` with the same environment and check for a custom `LARP_PIPELINE_CACHE_DIR`.

1. Confirm the cache is writable and has free space. A new driver, renderer or shader set can cause a one-time rebuild.
2. For a suspected stale manifest, move `warm-manifest-v1.bin` out of the active `cache\pipelines\blobs-*\` folder and retry. Keep the catalog and compiled blobs for this test.
3. If the failure persists during compilation, rename the affected `blobs-*` folder to keep a backup. For a completely fresh test, rename `cache\` to an unused backup name. Expect extra compilation on the next run. A full reset also removes the previous catalog from use until you play again.
4. Keep `data\` separate. It contains the profile and saves. Reclaim disk space from old cache backups only after confirming the game runs.

## Report a crash

From PowerShell in `<runtime-folder>`, point the renderer at the same data directory used for play and run `Rat.exe zip-logs`.

```powershell
$env:LARP_DATA_DIR = Join-Path $PWD.Path 'data'
.\bin\Series-S-Renderer\Rat.exe zip-logs
```

Read the printed archive path and file list. With this layout, the command checks `bin\logs\` and `bin\Series-S-Renderer\logs\` for session logs. It can miss files in the launcher's top-level `logs\` folder. If the relevant log is missing, attach a separately reviewed copy or an excerpt covering the failure.

The command masks common Windows user-profile paths, but other personal details can remain. Open the ZIP and review each file. Remove names, private paths, account details and unrelated logs before sharing. Keep game files, saves and shader caches private.

In **GitHub Issues**, include the runtime version, Windows version, GPU and VRAM, Radeon driver, launch method, settings, exit code, and the shortest steps that reproduce the failure. Mention whether it happens during compilation, at world entry or later, and attach only the sanitized diagnostics.
