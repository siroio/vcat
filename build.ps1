#Requires -Version 5.1
# .\build.ps1 [-DebugBuild] [-Test]
[CmdletBinding()]
param(
    [switch] $DebugBuild,
    [switch] $Test
)

$ErrorActionPreference = 'Stop'

function Find-VcatFfmpegSdk {
    if ($env:FFMPEG_DIR) {
        return (Get-Item -LiteralPath $env:FFMPEG_DIR).FullName
    }
    $dir = Get-Item -LiteralPath $PSScriptRoot
    while ($dir) {
        $sdk = Join-Path $dir.FullName '.local\ffmpeg-master-latest-win64-lgpl-shared'
        if (Test-Path -LiteralPath $sdk -PathType Container) { return $sdk }
        $dir = $dir.Parent
    }
    throw 'Set FFMPEG_DIR to an existing FFmpeg shared SDK with bin, include and lib directories.'
}

$sdk = Find-VcatFfmpegSdk
$bin = Join-Path $sdk 'bin'
$dlls = Get-ChildItem -LiteralPath $bin -File -Filter '*.dll'
$runtime = foreach ($name in 'avformat', 'avcodec', 'avfilter', 'avutil', 'swscale', 'swresample') {
    $files = @($dlls | Where-Object { $_.Name -match "^$name-\d+\.dll$" })
    if ($files.Count -ne 1) {
        throw "Expected one $name-<version>.dll in $bin, found $($files.Count)."
    }
    $files[0]
}
if ($Test -and !(Test-Path -LiteralPath (Join-Path $bin 'ffmpeg.exe') -PathType Leaf)) {
    throw "Decoder tests require ffmpeg.exe in $bin."
}

$oldPath = $env:PATH
$oldSdk = $env:FFMPEG_DIR
Push-Location -LiteralPath $PSScriptRoot
try {
    $env:FFMPEG_DIR = $sdk
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    if ($DebugBuild) {
        $output = Join-Path $target 'debug'
        cargo build --locked
    } else {
        $output = Join-Path $target 'release'
        cargo build --release --locked
    }
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE." }

    $exe = Join-Path $output 'vcat.exe'
    if (!(Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "Missing $exe. Check CARGO_TARGET_DIR."
    }
    # vcat.exe is the Explorer entry point. Keep terminal commands synchronous
    # with a console companion resolved by the default Windows PATHEXT.
    $launcher = @(
        '--edition=2024', '-C', 'opt-level=s', '-C', 'panic=abort',
        '-C', 'target-feature=+crt-static', '-C', 'strip=symbols',
        '-C', 'link-arg=/DEBUG:NONE', 'packaging/windows/start.rs'
    )
    & rustc @launcher -o (Join-Path $output 'vcat-start.exe')
    if ($LASTEXITCODE) { throw 'Compiling the Start menu launcher failed.' }
    & rustc @launcher --cfg console_launcher -o (Join-Path $output 'vcat.com')
    if ($LASTEXITCODE) { throw 'Compiling the terminal launcher failed.' }
    foreach ($dll in $runtime) {
        Copy-Item -LiteralPath $dll.FullName -Destination $output -Force
    }
    Write-Host "Built $exe"

    if ($Test) {
        # Cargo's test executable locations vary across toolchain versions.
        $env:PATH = "$bin;$oldPath"
        cargo test --workspace --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo test failed with exit code $LASTEXITCODE." }
    }
} finally {
    $env:PATH = $oldPath
    $env:FFMPEG_DIR = $oldSdk
    Pop-Location
}
