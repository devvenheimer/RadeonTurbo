# No game files or GPU required. Run from either Windows PowerShell or pwsh.
$ErrorActionPreference = 'Stop'
$report = Join-Path $PSScriptRoot 'measure-series-s.ps1'
$log = [IO.Path]::GetTempFileName()
function Write-TestWindow([string]$Time, [int]$Fps, [int]$Frames, [int]$Pending, [string]$Passes) {
    "2026-12-12T$($Time)Z times between presents 95th 40.0, 99th 50.0, longest 319.5; change from one to the next"
    if ($Fps -eq 30 -or $Fps -eq 10) {
        'relay waits ms/frame: sync=1.30 value=0.00 stale=0.00 read=12.00 step=0.00 capacity=0.00 fence=0.00 compact_batches=20.25'
    }
    $wait = if ($Fps -eq 30) { '; 13.3 ms on the GPU' } else { '' }
    "2026-12-12T$($Time)Z $Fps fps, 40 ms/frame (2 ms preparing$wait), 3500 draws/frame; pipelines ($Pending being made) about 90% busy"
    "card's own in use 6100 MB of a budget of 6000 MB"
    "time by what ran (LARP_CARD_TIMES), per frame over $Frames frames: the heaviest as ms a frame (stretches a frame, the longest stretch in ms): $Passes; the draws of all pipelines by their last stage"
}
try {
    $a = 'compute abcdef 1.000 (1.0, 2.000)'
    $b = 'compute abcdef 4.000 (1.0, 5.000); layer: example 2.000 (1.0, 3.000)'
    $lines = @(
        'profile: 1920x1080 FSR native frame_generation=off'
        'FidelityFX: first successful dispatch render=[1920, 1080] output=[1920, 1080]'
        Write-TestWindow '15:30:00' 10 50 0 $a # mixed
        Write-TestWindow '15:30:05' 20 100 0 $a
        Write-TestWindow '15:30:10' 30 150 0 $b
        Write-TestWindow '15:30:15' 20 100 1 $a # warming
        'frame generation: running'
        Write-TestWindow '15:30:20' 60 300 0 $a
        Write-TestWindow '15:30:25' 60 300 0 $a
    )
    [IO.File]::WriteAllLines($log, [string[]]$lines)
    $all = & $report -Log $log
    if ($all.Windows -ne 2 -or $all.MedianFPS -ne 25 -or $all.WindowsAt30FPS -ne 1 -or
        $all.WindowsOverBudget -ne 2 -or $all.MedianWindowP99ms -ne 50) { throw 'Incorrect gameplay selection' }
    if ($all.MedianPrepareMs -ne 2 -or $all.MedianGpuWaitMs -ne 13.3 -or
        $all.MedianUsedMiB -ne 6100 -or $all.MedianBudgetMiB -ne 6000 -or
        $all.MedianFreeMiB -ne -100) { throw 'Incorrect GPU wait or memory accounting' }
    $slice = @(& $report -Log $log -Samples -FromUtc '2026-12-12T15:30:05' -UntilUtc '2026-12-12T15:30:10')
    if ($slice.Count -ne 1 -or $slice[0].FPS -ne 20) { throw 'UTC bounds failed' }
    if ($null -ne $slice[0].GpuWaitMs) { throw 'Missing wait must stay unknown' }
    if ($null -ne $slice[0].TopRelayWait) { throw 'Previous window leaked into the next' }
    $sample = @(& $report -Log $log -Samples)[1]
    if ($sample.LongestMs -ne 319.5 -or $sample.TopRelayWait -ne 'read' -or
        $sample.TopRelayWaitMs -ne 12 -or $sample.RelayWaitMs.sync -ne 1.3 -or
        $sample.CompactBatchesPerFrame -ne 20.25) { throw 'Incorrect relay wait or longest frame' }
    $gpu = @(& $report -Log $log -GpuPasses)
    if ($gpu.Count -ne 2 -or $gpu[0].ReportedMsPerFrame -ne 2.8 -or $gpu[0].ProfiledFrames -ne 250 -or
        $gpu[1].ListedFrames -ne 150 -or $gpu[1].ReportedMsPerFrame -ne 1.2) { throw 'Frame weighting failed' }
    $late = @(& $report -Log $log -GpuPasses -FromUtc '2026-12-12T15:30:10')
    if ($late.Count -ne 2 -or $late[0].ReportedMsPerFrame -ne 4) { throw 'Filtered pass timings failed' }
    'Series S report checks passed'
} finally {
    Remove-Item -LiteralPath $log
}
