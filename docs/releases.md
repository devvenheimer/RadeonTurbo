# RadeonTurbo packages and updates

## Windows x64 preview

- [Standalone launcher](https://github.com/devvenheimer/RadeonTurbo/releases/download/v0.1.0-preview.1/RadeonTurbo.exe) — select **Download & install** to fetch the matching ZIP from GitHub. After SHA-256 verification the launcher extracts to a temporary directory, checks the files and installs to `%LOCALAPPDATA%\RadeonTurbo`. It reuses this installation on subsequent launches. No automatic updates or game downloads.
- [Portable ZIP](https://github.com/devvenheimer/RadeonTurbo/releases/download/v0.1.0-preview.1/RadeonTurbo-Windows-x64.zip) — extract to a new writable folder for an offline or custom-location setup. Run the included launcher from there. Use this option if the default install directory is already occupied by an incomplete setup.
- [SHA-256 checksums](https://github.com/devvenheimer/RadeonTurbo/releases/download/v0.1.0-preview.1/SHA256SUMS.txt) cover both downloads.

## Runtime layout

A packaged Windows runtime includes the launcher, renderer and matching support files. Game files are supplied separately.

| Location under `<runtime-folder>` | Contents |
| --- | --- |
| `RadeonTurbo.exe` | Graphical launcher |
| `bin\Series-S-Renderer\Rat.exe` | Series S renderer and CLI |
| `bin\Series-S-Renderer\D3D12\` | D3D12 runtime files |
| `bin\Series-S-Renderer\shader-replace\` | Compiled replacements, binding files and shader variants |
| `bin\fsr\` | FidelityFX loader and supporting libraries |
| `cache\` | Reusable shader and pipeline data |
| `data\` | Saves, storage and per-game settings |
| `logs\` | Local session and compilation logs |
| `launcher.json` and `game-dir.txt` | Saved launcher preferences and game location |

Local state may appear only after first use. See [setup](setup-and-quickstart.md) for the initial launch.

## Verify a download

Replace the placeholder with the downloaded archive's path. In PowerShell, run

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath "<package-path>" | Select-Object Hash, Path
```

Compare all 64 hexadecimal characters with the trusted SHA-256 value for that exact archive. If they differ, stop and obtain a fresh copy. A locally calculated hash alone cannot establish the origin of a download.

If the release provides hashes for individual binaries, run these commands from the extracted runtime folder and compare each file against its own entry.

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath ".\RadeonTurbo.exe"
Get-FileHash -Algorithm SHA256 -LiteralPath ".\bin\Series-S-Renderer\Rat.exe"
```

## Update an existing runtime

1. Close the launcher, game and any compilation process. Back up `data\` and `launcher.json`. Keep `cache\`, `game-dir.txt` and any custom `controls.ini` or `options.ini`.
2. Extract the update separately. Replace `RadeonTurbo.exe` and `bin\Series-S-Renderer\Rat.exe` with the new pair. Use the matching `D3D12\`, `shader-replace\` and `bin\fsr\` trees supplied with that release. Avoid merging obsolete shader variants into a new set.
3. Keep the existing `cache\`, `data\` and `launcher.json` in the runtime root. If switching folders, copy your local state to the new root before starting it.
4. Confirm the game folder and load your save. A renderer or driver change can trigger a fresh compilation even when the cache is intact.

## Build the standalone download

The default launcher build is the offline version bundled inside the ZIP. The optional `bootstrap` feature compiles the expected SHA-256 into the standalone launcher. The download URL in `launcher/src/bootstrap.rs` must point to the exact ZIP being hashed. For this preview, run from the repository root with the official ZIP in the current folder.

```powershell
$env:RADEONTURBO_ZIP_SHA256 = (Get-FileHash .\RadeonTurbo-Windows-x64.zip -Algorithm SHA256).Hash
cargo build --release --locked --manifest-path launcher/Cargo.toml --features bootstrap
```
