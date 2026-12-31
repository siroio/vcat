#Requires -Version 7.2
# Destructive smoke test for a disposable GitHub-hosted Windows runner only.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*)?\z')]
    [string] $Version
)

$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Run only on a disposable GitHub-hosted Windows runner.'
}

$root = (Get-Item -LiteralPath "$PSScriptRoot\..\..").FullName
$setup = (Get-Item -LiteralPath "$root\dist\vcat-$Version-windows-x64-setup.exe").FullName
$install = "$env:LOCALAPPDATA\Programs\vcat"
$exe = "$install\vcat.exe"
$start = "$install\vcat-start.exe"
$uninstall = "$install\Uninstall.exe"
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'vcat.lnk'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\vcat'
$config = "$env:APPDATA\vcat\config.toml"
$extra = "$install\notices\追加のファイル.txt"
foreach ($path in $install, $shortcut, $key, $config) {
    if (Test-Path -LiteralPath $path) { throw "Refusing to touch an existing file or installation: $path" }
}

function Invoke-SilentSetup([string] $File, [int] $ExpectedExitCode = 0) {
    # Wait for the whole process tree, including the temporary copy of the uninstaller.
    $process = Start-Process -FilePath $File -ArgumentList '/S' -WindowStyle Hidden -Wait -PassThru
    if ($process.ExitCode -ne $ExpectedExitCode) {
        throw "$File /S exited with $($process.ExitCode), expected $ExpectedExitCode."
    }
}

function Invoke-InstalledVcat([string] $Argument) {
    # Do not let the SDK or build directory supply missing DLLs.
    $info = [Diagnostics.ProcessStartInfo]::new($exe, $Argument)
    $info.WorkingDirectory = $env:RUNNER_TEMP
    $info.Environment['PATH'] = "$env:SystemRoot\System32;$env:SystemRoot"
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $process = [Diagnostics.Process]::Start($info)
    try {
        $output = $process.StandardOutput.ReadToEndAsync()
        if (!$process.WaitForExit(30000)) {
            $process.Kill($true)
            throw "vcat $Argument timed out."
        }
        if ($process.ExitCode) { throw "vcat $Argument exited with $($process.ExitCode)." }
        $output.Result.Trim()
    } finally {
        $process.Dispose()
    }
}

$target = "$root\target"
$files = @{}
foreach ($file in Get-ChildItem -LiteralPath "$target\release" -File) {
    if ($file.Name -match '^(vcat(-start)?\.exe|(avformat|avcodec|avfilter|avutil|swscale|swresample)-[0-9]+\.dll)$') {
        $files[$file.Name] = (Get-FileHash -LiteralPath $file.FullName).Hash
    }
}
if ($files.Count -ne 8) { throw 'Expected the launcher, player and six FFmpeg DLLs.' }
$notices = @(Get-ChildItem -LiteralPath "$target\notices" -Force -Recurse -File)
if (!$notices.Count) { throw 'Expected dependency notices.' }
foreach ($file in $notices) {
    $files[[IO.Path]::GetRelativePath($target, $file.FullName)] = (Get-FileHash -LiteralPath $file.FullName).Hash
}

function Assert-VcatInstalled {
    $entry = Get-ItemProperty -LiteralPath $key
    if ($entry.DisplayName -ne 'vcat' -or $entry.DisplayVersion -cne $Version -or
        $entry.InstallLocation -ne $install -or $entry.UninstallString -ne ('"{0}"' -f $uninstall) -or
        $entry.QuietUninstallString -ne ('"{0}" /S' -f $uninstall)) {
        throw 'Incorrect Installed Apps registration.'
    }
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($shortcut)
    if ($link.TargetPath -ne $start -or $link.IconLocation.Split(',')[0] -ne $exe) {
        throw 'Incorrect Start menu shortcut.'
    }
    # IMAGE_OPTIONAL_HEADER64.Subsystem must be WINDOWS_GUI. Keep vcat.exe
    # as a regular console application for editors and command pipelines.
    $bytes = [IO.File]::ReadAllBytes($start)
    $header = [BitConverter]::ToInt32($bytes, 0x3c)
    if ([BitConverter]::ToUInt16($bytes, $header + 24 + 68) -ne 2) {
        throw 'The Start menu launcher would allocate a console.'
    }
    foreach ($name in $files.Keys) {
        if ((Get-FileHash -LiteralPath "$install\$name").Hash -ne $files[$name]) {
            throw "Incorrect installed file: $name"
        }
    }
    if ((Invoke-InstalledVcat '--version') -cne "vcat $Version") { throw 'Wrong version of vcat.' }
    if ((Invoke-InstalledVcat '--help') -notmatch 'vcat ctl') { throw 'Unexpected vcat --help output.' }
}

$null = New-Item -ItemType Directory -Path "$env:APPDATA\vcat" -Force
Set-Content -LiteralPath $config -Value 'playback.autoplay = false'
$configHash = (Get-FileHash -LiteralPath $config).Hash
Invoke-SilentSetup $setup
Assert-VcatInstalled
if (@(Get-ChildItem -LiteralPath $install -Recurse -Force -File).Count -ne ($files.Count + 1)) {
    throw 'Unexpected files installed.'
}

# Refuse an update while files are in use, then repair a missing notice.
Set-Content -LiteralPath $extra -Value 'Preserve this file'
$extraHash = (Get-FileHash -LiteralPath $extra).Hash
$lock = [IO.File]::Open($exe, 'Open', 'Read', 'None')
try {
    Invoke-SilentSetup $setup -ExpectedExitCode 2
} finally {
    $lock.Dispose()
}
Remove-Item -LiteralPath (Join-Path $install ([IO.Path]::GetRelativePath($target, $notices[0].FullName)))
Invoke-SilentSetup $setup
Assert-VcatInstalled
Invoke-SilentSetup $uninstall
foreach ($path in $key, $shortcut, $uninstall) {
    if (Test-Path -LiteralPath $path) { throw "Uninstall left $path." }
}
foreach ($name in $files.Keys) {
    if (Test-Path -LiteralPath "$install\$name") { throw "Uninstall left $name." }
}
if ((Get-FileHash -LiteralPath $config).Hash -ne $configHash -or
    (Get-FileHash -LiteralPath $extra).Hash -ne $extraHash) {
    throw 'User files were changed or deleted.'
}
Write-Host "vcat $Version installed, ran, reinstalled and uninstalled with user files intact."
