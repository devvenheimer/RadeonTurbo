# Read a live or finished log. Count complete windows at a single render size
# and without generated frames. The first interval after each change is mixed.
param(
    [Parameter(Mandatory)][string]$Log,
    [int]$MinimumDraws = 3500,
    [switch]$Samples,
    [switch]$GpuPasses,
    [string]$FromUtc,
    [string]$UntilUtc
)
$ErrorActionPreference = 'Stop'
if ($GpuPasses -and $Samples) { throw 'Choose either -GpuPasses or -Samples.' }
# The report timestamp is the end of each window. UTC strings in the log
# sort chronologically, including across midnight. Validate inputs first.
foreach ($bound in @($FromUtc, $UntilUtc)) {
    if ($bound) {
        [void][datetime]::ParseExact($bound, 'yyyy-MM-ddTHH:mm:ss', [Globalization.CultureInfo]::InvariantCulture)
    }
}
if ($FromUtc -and $UntilUtc -and $FromUtc -ge $UntilUtc) { throw 'FromUtc must precede UntilUtc.' }
$profileSize = $null
$passTotals = @{}
$frameTotals = @{}
function Get-WindowMedian([double[]]$Values) {
    if (!$Values.Count) { return }
    [array]::Sort($Values)
    $middle = $Values.Count -shr 1
    if ($Values.Count % 2) { return $Values[$middle] }
    ($Values[$middle - 1] + $Values[$middle]) / 2
}
$size = $null
$titleAA = $false
$generated = $null
$mixed = $true
$pending = $null
$p99 = $null
$longest = $null
$relay = $null
$batches = $null
$rows = foreach ($raw in Get-Content -LiteralPath $Log -Encoding UTF8) {
    $line = $raw -replace '\x1b\[[0-9;]*m', ''
    if ($line -match '^profile: 1920x1080 (.+) frame_generation=off') {
        $profileSize = $null
        $generated = $false
        $titleAA = $Matches[1] -eq 'Title 1/1'
        $size = if ($titleAA) { '1920x1080 output, render size unknown' }
        $mixed = $true
        $pending = $null
        $p99 = $null
    } elseif ($titleAA -and $line -match 'role=Resolve width=(\d+) height=(\d+)') {
        # A 1/1 settings field can still select two-thirds TAA. Report
        # the observed lighting target separately from the swap chain.
        $next = "$($Matches[1])x$($Matches[2]) resolve -> 1920x1080"
        if ($next -ne $size) { $mixed = $true }
        $size = $next
    } elseif ($line -match 'frame generation: (off|on|running)\b') {
        $next = $Matches[1] -ne 'off'
        if ($next -ne $generated) { $mixed = $true }
        $generated = $next
    } elseif ($line -match 'upscaler: the title made its FidelityFX context .*max_render=(\d+x\d+) max_upscale=(\d+x\d+)') {
        $titleAA = $false
        $size = "$($Matches[1]) max -> $($Matches[2])"
        $mixed = $true
    } elseif ($line -match 'FidelityFX: first successful dispatch render=\[(\d+), (\d+)\] output=\[(\d+), (\d+)\]') {
        $size = "$($Matches[1])x$($Matches[2]) dispatch -> $($Matches[3])x$($Matches[4])"
        $mixed = $true
    } elseif ($line -match 'times between presents .*99th ([\d.]+),') {
        $p99 = [double]$Matches[1]
        if ($line -match 'longest ([\d.]+)') { $longest = [double]$Matches[1] }
    } elseif ($line -match 'relay waits ms/frame: (.+)') {
        $relay = [ordered]@{}
        foreach ($item in ($Matches[1] -split ' ')) {
            if ($item -match '^(sync|value|stale|read|step|capacity|fence)=([\d.]+)$') {
                $relay[$Matches[1]] = [double]$Matches[2]
            } elseif ($item -match '^compact_batches=([\d.]+)$') {
                $batches = [double]$Matches[1]
            }
        }
    } elseif ($line -match '([\d.]+) fps, .* ms/frame .* (\d+) draws/frame; .*\((\d+) being made\).*about (\d+)% busy') {
        $pending = $null
        $profileSize = $null
        $time = $line.Substring(0,19)
        if ($size -and !$mixed -and $generated -eq $false -and [int]$Matches[2] -ge $MinimumDraws -and [int]$Matches[3] -eq 0 -and
            (!$FromUtc -or $time -ge $FromUtc) -and (!$UntilUtc -or $time -lt $UntilUtc)) {
            $pending = [pscustomobject]@{
                Time = $time
                Size = $size
                FPS = [double]$Matches[1]
                Draws = [int]$Matches[2]
                Busy = [int]$Matches[4]
                P99 = $p99
                LongestMs = $longest
                RelayWaitMs = $relay
                TopRelayWait = $null
                TopRelayWaitMs = $null
                CompactBatchesPerFrame = $batches
                PrepareMs = $null
                GpuWaitMs = $null
                UsedMiB = $null
                BudgetMiB = $null
                FreeMiB = $null
            }
            # host.rs reports submission time spent waiting for the GPU.
            # This counter is distinct from a pass's GPU timestamps.
            if ($line -match '([\d.]+) ms preparing') { $pending.PrepareMs = [double]$Matches[1] }
            if ($line -match '([\d.]+) ms on the GPU') { $pending.GpuWaitMs = [double]$Matches[1] }
            if ($relay) {
                foreach ($cause in $relay.Keys) {
                    if ($relay[$cause] -gt 0 -and $relay[$cause] -gt $pending.TopRelayWaitMs) {
                        $pending.TopRelayWait = $cause
                        $pending.TopRelayWaitMs = $relay[$cause]
                    }
                }
            }
        }
        $mixed = $false
        $p99 = $null
        $longest = $null
        $relay = $null
        $batches = $null
    } elseif ($pending -and $line -match "card's own in use (\d+) MB of a budget of (\d+) MB") {
        $pending.UsedMiB = [int]$Matches[1]
        $pending.BudgetMiB = [int]$Matches[2]
        $pending.FreeMiB = $pending.BudgetMiB - $pending.UsedMiB
        $profileSize = $pending.Size
        $pending
        $pending = $null
    } elseif ($GpuPasses -and $profileSize -and
        $line -match 'by what ran \(LARP_CARD_TIMES\), per frame over (\d+) frames: .*?longest stretch in ms\): (.*?); the draws of all pipelines') {
        $frames = [int]$Matches[1]
        $entries = $Matches[2] -split '; '
        if ($frames -gt 0) {
            # Only the top 40 are logged. Count all profiled frames in
            # the denominator, leaving unreported time out of the sum.
            $frameTotals[$profileSize] += $frames
            foreach ($entry in $entries) {
                if ($entry -notmatch '^((?:compute |draws: |layer: ).+?) ([\d.]+) \([\d.]+, [\d.]+\)$') { continue }
                $name = $Matches[1]
                $key = "$profileSize|$name"
                if (!$passTotals.ContainsKey($key)) {
                    $passTotals[$key] = [pscustomobject]@{ Size=$profileSize; Pass=$name; Milliseconds=0.0; Frames=0 }
                }
                $passTotals[$key].Milliseconds += [double]$Matches[2] * $frames
                $passTotals[$key].Frames += $frames
            }
        }
        $profileSize = $null
    }
}
if ($Samples) { return $rows }
if (!$rows) { Write-Warning 'No complete gameplay samples without frame generation yet.'; return }
if ($GpuPasses) {
    if (!$passTotals.Count) { Write-Warning 'No pass timings in these windows. Launch with -GpuTiming to collect them.'; return }
    $passTotals.Values | ForEach-Object {
        [pscustomobject]@{
            Size = $_.Size
            Pass = $_.Pass
            ReportedMsPerFrame = [Math]::Round($_.Milliseconds / $frameTotals[$_.Size], 3)
            ListedFrames = $_.Frames
            ProfiledFrames = $frameTotals[$_.Size]
        }
    } | Sort-Object ReportedMsPerFrame -Descending
    return
}
foreach ($group in ($rows | Group-Object Size)) {
    $g = $group.Group
    [pscustomobject]@{
        RenderToOutput = $group.Name
        Windows = $g.Count
        MedianFPS = Get-WindowMedian $g.FPS
        WindowsAt30FPS = @($g | Where-Object { $_.FPS -ge 30 }).Count
        WindowsOverBudget = @($g | Where-Object { $_.FreeMiB -lt 0 }).Count
        MedianDraws = Get-WindowMedian $g.Draws
        MedianBusyPercent = Get-WindowMedian $g.Busy
        MedianWindowP99ms = Get-WindowMedian @($g.P99 | Where-Object { $null -ne $_ })
        MedianPrepareMs = Get-WindowMedian @($g.PrepareMs | Where-Object { $null -ne $_ })
        MedianGpuWaitMs = Get-WindowMedian @($g.GpuWaitMs | Where-Object { $null -ne $_ })
        MedianUsedMiB = Get-WindowMedian $g.UsedMiB
        MedianBudgetMiB = Get-WindowMedian $g.BudgetMiB
        MedianFreeMiB = Get-WindowMedian $g.FreeMiB
    }
}
