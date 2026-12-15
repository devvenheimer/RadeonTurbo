@echo off
setlocal
title RadeonTurbo - Select Game Folder
set "RUNTIME_ROOT=%~dp0"
if not exist "%RUNTIME_ROOT%bin\Series-S-Renderer\Rat.exe" (
    echo Place this helper next to RadeonTurbo.exe in the runtime folder.
    pause
    exit /b 1
)
powershell.exe -NoProfile -STA -Command ^
  "$ErrorActionPreference = 'Stop'; Add-Type -AssemblyName System.Windows.Forms;" ^
  "$dlg = New-Object System.Windows.Forms.FolderBrowserDialog;" ^
  "$dlg.Description = 'Select the folder containing game_scarlett_master.exe'; $dlg.ShowNewFolderButton = $false;" ^
  "if ($dlg.ShowDialog() -ne 'OK') { exit 2 }; $folder = $dlg.SelectedPath;" ^
  "if (-not (Test-Path -LiteralPath (Join-Path $folder 'game_scarlett_master.exe') -PathType Leaf)) { throw 'Missing game_scarlett_master.exe' };" ^
  "[IO.File]::WriteAllText((Join-Path $env:RUNTIME_ROOT 'game-dir.txt'), $folder + [Environment]::NewLine, [Text.UTF8Encoding]::new($false)); Write-Host ('Saved game folder: ' + $folder)"
set "result=%errorlevel%"
if "%result%"=="1" pause
exit /b %result%
