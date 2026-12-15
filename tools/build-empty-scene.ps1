# Create an isolated Native AA replacement folder for the no-RT experiment.
# Run after the release build. Never edit the original HLSL or its compiled variants.
param(
    [string]$Base = (Join-Path $PSScriptRoot '..\target\shader-replace'),
    [string]$Dxc = $env:DXC
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$Base = (Resolve-Path -LiteralPath $Base).Path
if (!$Dxc) {
    $Dxc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\dxc.exe" |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (!$Dxc) { throw 'Set DXC to the Windows SDK x64 dxc.exe.' }
$dir = Join-Path $root 'shaders\replace'
$output = Join-Path $root 'target\shader-replace-empty-scene'
if (Test-Path -LiteralPath $output) { throw "Choose a clean build by moving the previous output from $output" }
$work = Join-Path $root ('target\empty-scene-' + [guid]::NewGuid().ToString('N'))
$stage = Join-Path $work 'shader-replace'

# Read the same PSV0 binding records and SFI0 capability bit as shader_replace.rs.
function Get-ShaderContract([string]$Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    $part = @{}
    for ($i = 0; $i -lt [BitConverter]::ToUInt32($bytes,28); $i++) {
        $at = [BitConverter]::ToUInt32($bytes,32+4*$i)
        $part[[Text.Encoding]::ASCII.GetString($bytes,$at,4)] = $at + 8
    }
    if (!$part.PSV0 -or !$part.SFI0) { throw "Missing DXIL metadata in $Path" }
    $flags = [BitConverter]::ToUInt64($bytes,$part.SFI0)
    $table = $part.PSV0 + 4 + [BitConverter]::ToUInt32($bytes,$part.PSV0)
    $count = [BitConverter]::ToUInt32($bytes,$table)
    $stride = [BitConverter]::ToUInt32($bytes,$table+4)
    $bindings = @(for ($i = 0; $i -lt $count; $i++) {
        $offset = $table + 8 + $i*$stride
        [BitConverter]::ToString($bytes,$offset,20)
    })
    [pscustomobject]@{ RayQuery=($flags -band 0x100000) -ne 0; Bindings=$bindings }
}

# Fail closed if a shader's expected scene bindings or query sites change.
# Columns are program hash, acceleration-structure count and trace count.
$programs = @(
    @('17829ac71aab4e8d', 2, 2), @('32ed072b9f845048', 1, 1),
    @('3592426e3e9142d8', 3, 8), @('36f04a4ed0ad1d9b', 2, 4),
    @('6d7fe7745ab9c6d8', 3, 7), @('a1b20bc47e3c9597', 2, 4),
    @('afeea48bbb9913ad', 3, 3), @('b58eb3ca6ee46427', 3, 8),
    @('caf96a3229145fa6', 1, 1), @('e8c962358d862e3f', 3, 5),
    @('f22a76fcb967ee59', 3, 5), @('f607780aa8e502d0', 2, 2)
)
$scene = [regex]'(?m)^([ \t]*)(?:uniform )?RaytracingAccelerationStructure (\w+) : register\(t\d+, space1\);'
$query = [regex]'(?m)^([ \t]*(?:static )?)RayQuery<[^>\r\n]+> (\w+);'
New-Item -ItemType Directory -Path $work | Out-Null
try {
    Copy-Item -LiteralPath $Base -Destination $stage -Recurse
    foreach ($row in $programs) {
        $hash, $scenes, $sites = $row
        $name = "$hash.compute"
        $hlsl = [IO.File]::ReadAllText("$dir\$name.hlsl")
        if ($scene.Matches($hlsl).Count -ne $scenes -or $query.Matches($hlsl).Count -ne $sites -or
            [regex]::Matches($hlsl, '\.TraceRayInline\(').Count -ne $sites) {
            throw "Re-audit the bindings and queries for $name"
        }
        $hlsl = $scene.Replace($hlsl, '$1static const uint $2 = 0u;')
        $hlsl = $query.Replace($hlsl, '$1EmptySceneQuery $2;')
        $file = "$work\$name.hlsl"
        [IO.File]::WriteAllText($file, '#include "empty_scene.hlsli"' + [Environment]::NewLine + $hlsl)
        foreach ($size in 1000000, 2097152) {
            $sub = if ($size -eq 1000000) { "$name.dxil" } else { "heap-2097152\$name.dxil" }
            $to = "$stage\no-ray-queries\$sub"
            if (!(Test-Path -LiteralPath "$stage\$sub") -or (Test-Path -LiteralPath $to)) {
                throw "Missing base shader or existing no-query override for $sub"
            }
            & $Dxc -nologo -T cs_6_6 -E main -HV 2021 -O3 -Qstrip_reflect -Qstrip_debug -I $dir -I "$root\shaders" "-DLARP_VIEW_HEAP_SIZE=$($size)u" $file -Fo $to
            if ($LASTEXITCODE) { throw "DXC compile failed for $sub" }
            $contract = Get-ShaderContract $to
            $baseContract = Get-ShaderContract "$stage\$sub"
            if ($contract.RayQuery -or !$baseContract.RayQuery -or
                @($contract.Bindings | Where-Object { $_ -notin $baseContract.Bindings }).Count) {
                throw "Unexpected binding or ray-query requirement for $sub"
            }
            $dump = & $Dxc -dumpbin $to
            if ($LASTEXITCODE -or !$dump -or ($dump -match 'dx\.op\.(rayQuery|allocateRayQuery|traceRayInline)|Raytracing tier 1\.1')) {
                throw "Invalid or ray-query-dependent DXIL for $sub"
            }
            $original = & $Dxc -dumpbin "$stage\$sub"
            $layout = '^;\s*(NumThreads|WaveSize)='
            if ($LASTEXITCODE -or !($dump -match 'NumThreads=') -or
                (($original -match $layout) -join ',') -ne (($dump -match $layout) -join ',')) {
                throw "Thread layout mismatch for $sub"
            }
            $writes = @($dump -match 'call .*@dx.op.(bufferStore|rawBufferStore|textureStore|atomic)').Count
            if (!$writes) { throw "No output writes remain in $sub" }
            [pscustomobject]@{ Hash=$hash; Heap=$size; Bytes=(Get-Item $to).Length; Writes=$writes }
        }
    }
    Move-Item -LiteralPath $stage -Destination $output
} finally {
    $full = [IO.Path]::GetFullPath($work)
    if ([IO.Path]::GetDirectoryName($full) -eq "$root\target" -and
        [IO.Path]::GetFileName($full) -match '^empty-scene-[0-9a-f]{32}$' -and
        !(Get-Item -LiteralPath $full).LinkType -and !(Get-ChildItem -LiteralPath $full -Recurse -Force -Attributes ReparsePoint)) {
        Remove-Item -LiteralPath $full -Recurse -Force
    }
}
