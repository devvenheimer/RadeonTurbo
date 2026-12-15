@echo off
setlocal
powershell.exe -NoProfile -File "%~dp0Series-S-1080p.ps1" -Scale NativeAA %*
set "result=%errorlevel%"
if not "%result%"=="0" (
    echo Series S 1080p failed. Check the message above and the session log.
    pause
)
exit /b %result%
