# 1080p output with separate renderer and process-local overrides.
param(
    [ValidateSet('Adaptive','Native','NativeAA','90','83','Quality','UltraQuality')]
    [string]$Scale = 'Adaptive',
    [switch]$CheckOnly,
    [switch]$Intro,
    [switch]$Preload,
    [switch]$Precompile,
    [switch]$LegacyRoots,
    [switch]$GpuTiming,
    [switch]$ResidentCompute,
    [ValidateRange(1, 3977)][int]$StreamBudget
)
$ErrorActionPreference = 'Stop'
$runtimeRoot = $PSScriptRoot
$bin = Join-Path $runtimeRoot 'bin'
$exe = Join-Path $bin 'Series-S-Renderer\Rat.exe'
if ($Preload -and $Precompile) { throw 'Choose either -Preload or -Precompile.' }
$factor = switch ($Scale) {
    'Adaptive' { 'adaptive' }
    'Native' { '1/1' }
    'NativeAA' { 'native' }
    '90' { '0.9' }
    # 1600x896 of 1920x1080.
    '83' { '0.833' }
    # 1280x720 of 1920x1080.
    'Quality' { 'quality' }
    'UltraQuality' { 'ultra quality' }
}
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw 'Copy the helpers to the runtime folder containing bin\Series-S-Renderer\Rat.exe.'
}
if (-not $Precompile) {
    $pathFile = Join-Path $runtimeRoot 'game-dir.txt'
    if (-not (Test-Path -LiteralPath $pathFile -PathType Leaf)) {
        throw 'Select a game folder first with 1-Select-Game-Folder.bat.'
    }
    $folder = ([string](Get-Content -LiteralPath $pathFile -Encoding UTF8 -TotalCount 1)).Trim().Trim('"')
    if (-not $folder) { throw 'The first line of game-dir.txt must contain the game folder.' }
    $title = Join-Path $folder 'game_scarlett_master.exe'
    if (-not (Test-Path -LiteralPath $title -PathType Leaf)) { throw "Missing file $title" }
    if ($Scale -ne 'Native') {
        $loader = Join-Path $bin 'fsr\amd_fidelityfx_loader_dx12.dll'
        if (-not (Test-Path -LiteralPath $loader -PathType Leaf)) { throw "Missing file $loader" }
    }
}

# Leave both budgets to the renderer unless explicitly comparing stream targets.
# Keep the normal cap and FidelityFX versions from options.ini.
$settings = @{
    LARP_CACHE_DIR = (Join-Path $runtimeRoot 'cache')
    LARP_DATA_DIR = (Join-Path $runtimeRoot 'data')
    LARP_FSR_PATH = (Join-Path $bin 'fsr')
    LARP_FRAME_RATE = '60'
    LARP_DS_TRIGGERS = '1'
    LARP_PROMPTS = 'auto'
    LARP_TRAINER = '1'
    LARP_AUDIO_LOCK = '1'
    LARP_DSP_REVERB = '0'
    LARP_NO_MODS = '1'
    LARP_ANTILAG2 = '1'
    LARP_PIPELINE_WAIT_MS = '8'
    LARP_DSTORAGE_STAGING_MB = '64'
    LARP_OPT_RECORD_PRIORITY = '1'
    LARP_TEX_COMPACT = '1'
    LARP_TEXTURE_AT_CACHE = '1'
    LARP_COPY_MEMO = '1'
    LARP_RESOLUTION = '1920x1080'
    LARP_UPSCALER = if ($Scale -eq 'Native') { 'off' } else { 'fsr' }
    LARP_UPSCALER_SCALE = $factor
    LARP_FRAME_GENERATION = 'off'
    LARP_FSR_PROXY = '0'
    LARP_NO_RT = '1'
    LARP_AMBIENT_REFLECT_FIX = '1'
    LARP_ONE_QUEUE = '0'
    LARP_CARD_TIMES = '0'
    LARP_PRELOAD_THREADS = '12'
    LARP_PIPELINE_HOLD_PRIORITY = 'normal'
    MIMALLOC_PURGE_DELAY = '10'
}
if ($GpuTiming) { $settings.LARP_CARD_TIMES = '1' }
$workers = 'auto'
if ($Scale -eq 'NativeAA') {
    $workers = '8'
    $settings.LARP_SUBRENDER_WORKERS = $workers
}
if ($Scale -eq 'NativeAA' -and !$ResidentCompute) {
    $settings.LARP_DEFER_CACHED_COMPUTE = 'history'
}
if ($Scale -eq 'NativeAA' -and !$LegacyRoots) {
    $settings.LARP_AMD_DRAWN_ROOTS = '1'
}
$options = Join-Path $runtimeRoot 'options.ini'
if (Test-Path -LiteralPath $options) {
    foreach ($line in Get-Content -LiteralPath $options) {
        switch -Regex (($line -replace '[;#].*$', '').Trim()) {
            '^frame_rate\s*=\s*(30|40|60|120|240)$' { $settings.LARP_FRAME_RATE = $Matches[1] }
            '^fsr_upscaler_version\s*=\s*([0-9]+(?:\.[0-9]+){0,2})$' { $settings.LARP_FSR_VERSION = $Matches[1] }
            '^fsr_fg_version\s*=\s*([0-9]+(?:\.[0-9]+){0,2})$' { $settings.LARP_FSR_FG_VERSION = $Matches[1] }
        }
    }
}

# One warm-up run: make the pipelines earlier runs listed, write their blobs and
# the warm manifest, then exit before any input. The manifest is keyed to the
# executable and profile. Use the same profile to preload and play.
if ($Preload) {
    $settings.LARP_PRELOAD = '1'
    $settings.LARP_PRELOAD_FLUSH_S = '300'
    # Leave display mode identical for preload and play so their manifest identities match.
}

# Isolate the child from other launchers' scale, texture and thread overrides.
$start = New-Object System.Diagnostics.ProcessStartInfo
$start.FileName = $exe
$start.WorkingDirectory = $runtimeRoot
$start.UseShellExecute = $false
$vars = $start.EnvironmentVariables
foreach ($key in @($vars.Keys)) {
    if ($key -like 'LARP_*') { $vars.Remove($key) }
}
foreach ($key in $settings.Keys) { $vars[$key] = $settings[$key] }
$start.Arguments = if ($Precompile) {
    'precompile --jobs 12'
} else {
    $a = 'run "' + $title + '" --console series-s'
    if ($StreamBudget) { $a += " --stream-budget $StreamBudget" }
    $a
}
$target = if ($StreamBudget) { "$StreamBudget MiB" } else { 'renderer default' }
$mode = if ($Precompile) { 'Precompile' } elseif ($Preload) { 'Preload' } else { 'Play' }
$renderer = if ($Scale -eq 'Native') { 'Title 1/1' } else { "FSR $factor" }
$roots = if ($settings.LARP_AMD_DRAWN_ROOTS) { 'amd-drawn' } else { 'legacy' }
$compute = if ($settings.LARP_DEFER_CACHED_COMPUTE) { 'history' } else { 'resident' }
Write-Host "RadeonTurbo | Series S | $mode | 1920x1080 $renderer | Frame generation off | Cap $($settings.LARP_FRAME_RATE) | Stream $target | Roots $roots"
if ($GpuTiming) { Write-Host 'GPU pass timings enabled. Profiling adds overhead.' }
if ($CheckOnly) {
    $start.Arguments += ' --help'
    $check = [Diagnostics.Process]::Start($start)
    $check.WaitForExit()
    exit $check.ExitCode
}
if (-not $Precompile) {
    $start.Arguments += ' --execute --'
    if (-not $Intro) { $start.Arguments += ' -skipToIIS' }
}
if (Get-Process -Name 'Rat', 'larp' -ErrorAction SilentlyContinue) {
    throw 'Close the running game or preload before starting another instance.'
}
$logs = Join-Path $runtimeRoot 'logs'
[void][IO.Directory]::CreateDirectory($logs)
$log = Join-Path $logs ("series-s-1080p-$Scale-" + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.log')
Write-Host "Session log $log"
$start.RedirectStandardError = $true
$writer = [IO.StreamWriter]::new($log, $false)
try {
    $writer.WriteLine("profile: 1920x1080 $renderer frame_generation=off")
    $writer.WriteLine("renderer=$exe workers=$workers")
    $writer.WriteLine("console=series-s mode=$mode roots=$roots cap=$($settings.LARP_FRAME_RATE) gpu_timing=$($settings.LARP_CARD_TIMES) compute=$compute stream=$target")
    $game = [Diagnostics.Process]::Start($start)
    $writer.AutoFlush = $true
    while ($null -ne ($line = $game.StandardError.ReadLine())) {
        $writer.WriteLine($line)
        if ($Precompile -or $line -match ' fps, .* ms/frame|ERROR|adaptive 1080p|max_render=|first successful dispatch|every queued one|preload done|host copies: packing|category target') { Write-Host $line }
    }
    $game.WaitForExit()
    $code = $game.ExitCode
} finally {
    $writer.Dispose()
    if ($game) { $game.Dispose() }
}
exit $code
