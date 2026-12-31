#Requires -Version 7.2
# Read-only smoke test for either an installed or unpacked release.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Directory,
    [Parameter(Mandatory)][string] $Version
)
$ErrorActionPreference = 'Stop'
$directory = (Get-Item -LiteralPath $Directory).FullName
$player = Join-Path $directory 'vcat.exe'
$cli = Join-Path $directory 'vcat.com'

function Assert-VcatSubsystem([string] $File, [int] $Expected) {
    $bytes = [IO.File]::ReadAllBytes($File)
    $pe = [BitConverter]::ToInt32($bytes, 0x3c)
    if ([BitConverter]::ToUInt16($bytes, $pe + 24 + 68) -ne $Expected) {
        throw "Unexpected Windows subsystem for $File."
    }
}

function Invoke-VcatProbe([string] $File, [string] $Arguments, [int] $Expected = 0) {
    $info = [Diagnostics.ProcessStartInfo]::new($File, $Arguments)
    $info.WorkingDirectory = "$env:SystemRoot\System32"
    $info.Environment['PATH'] = "$directory;$env:SystemRoot\System32;$env:SystemRoot"
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit(30000)) {
            $process.Kill($true)
            throw "$File $Arguments timed out."
        }
        if ($process.ExitCode -ne $Expected) {
            throw "$File $Arguments exited with $($process.ExitCode). $($stderr.Result)"
        }
        if ($Expected) {
            if ($stdout.Result -or !$stderr.Result.StartsWith('vcat: ')) {
                throw "Missing or misdirected CLI diagnostics for $File."
            }
        } elseif ($stderr.Result) {
            throw "$File $Arguments wrote an error. $($stderr.Result)"
        }
        $stdout.Result.Trim()
    } finally {
        $process.Dispose()
    }
}

Assert-VcatSubsystem $player 2
Assert-VcatSubsystem "$directory\vcat-start.exe" 2
Assert-VcatSubsystem $cli 3
foreach ($file in $player, $cli, $env:ComSpec) {
    $prefix = if ($file -eq $env:ComSpec) { '/d /c vcat ' } else { '' }
    if ((Invoke-VcatProbe $file "$prefix--version") -cne "vcat $Version") {
        throw "Wrong version or missing stdout for $file."
    }
    if ((Invoke-VcatProbe $file "$prefix--help") -notmatch 'vcat ctl') {
        throw "Unexpected help output for $file."
    }
    $null = Invoke-VcatProbe $file "$($prefix)ctl volume not-a-number" 1
}
Write-Host 'Player, Start menu, console forwarding and exit status verified.'
