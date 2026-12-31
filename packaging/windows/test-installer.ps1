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
$registered = 'Software\RegisteredApplications'
$capabilities = 'Software\io.github.siroio.vcat\Capabilities'
$video = 'io.github.siroio.vcat.Video'
$videoKey = "Software\Classes\$video"
$extensions = 'mkv mp4 mov m4v avi webm wmv flv 3gp 3g2 ts m2ts mts m2v mpg mpeg vob ogv asf divx f4v mxf ivf rm rmvb'.Split(' ')
function Read-UserValue([string] $Path, [string] $Name = '') {
    [Microsoft.Win32.Registry]::GetValue("HKEY_CURRENT_USER\$Path", $Name, $null)
}

if ($null -ne (Read-UserValue $registered 'vcat')) { throw 'vcat already registered.' }
foreach ($path in $install, $shortcut, $key, $config, "HKCU:\$videoKey", "HKCU:\$capabilities") {
    if (Test-Path -LiteralPath $path) { throw "Refusing to touch an existing file or installation: $path" }
}

function Invoke-SilentSetup([string] $File, [int] $ExpectedExitCode = 0) {
    # Wait for the whole process tree, including the temporary copy of the uninstaller.
    $process = Start-Process -FilePath $File -ArgumentList '/S' -WindowStyle Hidden -Wait -PassThru
    if ($process.ExitCode -ne $ExpectedExitCode) {
        throw "$File /S exited with $($process.ExitCode), expected $ExpectedExitCode."
    }
}

function Get-VideoDefaults {
    foreach ($ext in $extensions) {
        $default = Read-UserValue "Software\Classes\.$ext"
        $choice = Read-UserValue "Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.$ext\UserChoice" 'ProgId'
        "$ext=$default/$choice"
        $others = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Software\Classes\.$ext\OpenWithProgids")
        if ($others) {
            try {
                foreach ($other in $others.GetValueNames()) {
                    if ($other -ne $video) { "$ext/openwith=$other" }
                }
            } finally { $others.Dispose() }
        }
    }
}

$defaults = Get-VideoDefaults
function Assert-VideoRegistration([bool] $Installed) {
    if (Compare-Object $defaults (Get-VideoDefaults)) { throw 'Changed a default app.' }
    $app = Read-UserValue $registered 'vcat'
    if ($Installed) {
        if ($app -ne $capabilities -or (Read-UserValue $app 'ApplicationName') -ne 'vcat' -or
            !(Read-UserValue $app 'ApplicationDescription') -or
            (Read-UserValue "$videoKey\shell\open\command") -ne ('"{0}" -- "%1"' -f $exe)) {
            throw 'Missing or incorrect default app candidate.'
        }
    } elseif ($null -ne $app -or (Test-Path -LiteralPath "HKCU:\$videoKey") -or
              (Test-Path -LiteralPath "HKCU:\$capabilities")) {
        throw 'Application registration left behind.'
    }
    foreach ($ext in $extensions) {
        $item = Read-UserValue "Software\Classes\.$ext\OpenWithProgids" $video
        if ($Installed) {
            if ($item -ne '' -or (Read-UserValue "$capabilities\FileAssociations" ".$ext") -ne $video) {
                throw "Missing file association for .$ext."
            }
        } elseif ($null -ne $item) {
            throw "Uninstaller left .$ext registration."
        }
    }
}

# Launch the regular updater while the installed executable is locked.
# Its Welcome page must be usable before closing the player.
function Test-SetupWelcome {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class VcatSetupProbe {
    delegate bool Window(IntPtr h, IntPtr unused);
    [DllImport("user32.dll")] static extern bool EnumThreadWindows(int id, Window callback, IntPtr unused);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr h, int id);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr h, uint msg, IntPtr wp, IntPtr lp);
    public static bool CancelWelcome(int thread) {
        bool found = false;
        EnumThreadWindows(thread, (h, _) => {
            // A blocking message box lacks the wizard's Back and Cancel pair.
            if (GetDlgItem(h, 3) != IntPtr.Zero && GetDlgItem(h, 2) != IntPtr.Zero &&
                IsWindowEnabled(GetDlgItem(h, 1)))
                found = PostMessageW(h, 0x111, (IntPtr)2, IntPtr.Zero); // WM_COMMAND, IDCANCEL
            return !found;
        }, IntPtr.Zero);
        return found;
    }
}
'@
    $wizard = Start-Process -FilePath $setup -WindowStyle Hidden -PassThru
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while (!$wizard.HasExited -and $timer.Elapsed.TotalSeconds -lt 25) {
            $wizard.Refresh()
            foreach ($thread in $wizard.Threads) {
                if ([VcatSetupProbe]::CancelWelcome($thread.Id)) {
                    if (!$wizard.WaitForExit(10000)) { throw 'Cancel failed.' }
                    return
                }
            }
            Start-Sleep -Milliseconds 100
        }
        throw 'The update wizard could not open while the player was in use.'
    } finally {
        if (!$wizard.HasExited) { $wizard.Kill($true) }
        $wizard.Dispose()
    }
}

$target = "$root\target"
$files = @{}
foreach ($file in Get-ChildItem -LiteralPath "$target\release" -File) {
    if ($file.Name -match '^(vcat(-start)?\.exe|vcat\.com|(avformat|avcodec|avfilter|avutil|swscale|swresample)-[0-9]+\.dll)$') {
        $files[$file.Name] = (Get-FileHash -LiteralPath $file.FullName).Hash
    }
}
if ($files.Count -ne 9) { throw 'Expected both launchers, player and six FFmpeg DLLs.' }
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
    foreach ($name in $files.Keys) {
        if ((Get-FileHash -LiteralPath "$install\$name").Hash -ne $files[$name]) {
            throw "Incorrect installed file: $name"
        }
    }
    Assert-VideoRegistration $true
    & "$PSScriptRoot/test-entrypoints.ps1" -Directory $install -Version $Version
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
    Test-SetupWelcome
    Invoke-SilentSetup $setup -ExpectedExitCode 2
} finally {
    $lock.Dispose()
}
Remove-Item -LiteralPath (Join-Path $install ([IO.Path]::GetRelativePath($target, $notices[0].FullName)))
Invoke-SilentSetup $setup
Assert-VcatInstalled
Invoke-SilentSetup $uninstall
Assert-VideoRegistration $false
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

# Exercise both the original GUI-only package and the separate CLI introduced
# in beta.2. Only install prior releases whose bytes match our test fixtures.
$previous = [ordered]@{
    '0.1.0-beta.1' = '818e5b042cebcb46e831960013486a68bf2fa5776e8878ec143ea5d9525fc1eb'
    '0.1.0-beta.2' = 'dc7dc33df1dbeb3d0cc5bdb160c71083bf3fd21be71f2e6316a97916da6ca739'
}
foreach ($from in $previous.Keys) {
    $name = "vcat-$from-windows-x64-setup.exe"
    $old = Join-Path $env:RUNNER_TEMP $name
    $uri = "https://github.com/siroio/vcat/releases/download/v$from/$name"
    Invoke-WebRequest -Uri $uri -OutFile $old -MaximumRetryCount 2
    if ((Get-FileHash -LiteralPath $old).Hash -ne $previous[$from]) {
        throw "Unexpected $from installer checksum."
    }
    Invoke-SilentSetup $old
    if ((Get-ItemProperty -LiteralPath $key).DisplayVersion -cne $from -or
        (Test-Path -LiteralPath "$install\vcat.com") -ne ($from -ne '0.1.0-beta.1')) {
        throw "Incomplete $from installation."
    }
    Invoke-SilentSetup $setup
    Assert-VcatInstalled
    Invoke-SilentSetup $uninstall
    Assert-VideoRegistration $false
    if ((Get-FileHash -LiteralPath $config).Hash -ne $configHash -or
        (Get-FileHash -LiteralPath $extra).Hash -ne $extraHash) { throw 'Upgrade changed user files.' }
    Write-Host "Upgraded $from to $Version with settings intact."
}
