#Requires -Version 7.2
# Run after build.ps1 and generation of target/notices.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*)?\z')]
    [string] $Version
)

$ErrorActionPreference = 'Stop'

function Assert-X64Binary([IO.FileInfo] $File) {
    $reader = [IO.BinaryReader]::new($File.OpenRead())
    try {
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw "Expected an x64 PE binary: $File"
        }
    } finally {
        $reader.Dispose()
    }
}

function Get-VcatRuntime {
    Get-Item -LiteralPath 'target\release\vcat.exe'
    Get-Item -LiteralPath 'target\release\vcat-start.exe'
    Get-Item -LiteralPath 'target\release\vcat.com'
    $dlls = Get-ChildItem -LiteralPath 'target\release' -File -Filter '*.dll'
    foreach ($name in 'avformat', 'avcodec', 'avfilter', 'avutil', 'swscale', 'swresample') {
        $matching = @($dlls | Where-Object { $_.Name -match "^$name-[0-9]+\.dll$" })
        if ($matching.Count -ne 1) {
            throw "Expected one $name-<version>.dll in target/release, found $($matching.Count)."
        }
        $matching[0]
    }
}

function Get-NsisCompiler([string] $Destination) {
    # Tauri mirrors the unmodified NSIS distribution from SourceForge.
    $uri = 'https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip'
    $sha256 = 'ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8'
    $archive = 'target\nsis-3.13.zip'
    if (!(Test-Path -LiteralPath $archive -PathType Leaf)) {
        Invoke-WebRequest -Uri $uri -OutFile $archive -MaximumRetryCount 2
    }
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $sha256) {
        throw "NSIS archive checksum mismatch. Check $archive before retrying."
    }
    Expand-Archive -LiteralPath $archive -DestinationPath $Destination
    Join-Path $Destination 'nsis-3.13\Bin\makensis.exe'
}

Push-Location -LiteralPath "$PSScriptRoot\..\.."
try {
    $runtime = @(Get-VcatRuntime)
    foreach ($file in $runtime) { Assert-X64Binary $file }
    $noticeRoot = Get-Item -LiteralPath 'target\notices'
    if (!$noticeRoot.PSIsContainer -or ($noticeRoot.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Expected a directory at target/notices.'
    }
    $notices = @(Get-ChildItem -LiteralPath $noticeRoot.FullName -Force -Recurse)
    $licenses = @($notices | Where-Object { !$_.PSIsContainer })
    if (!$licenses.Count) { throw 'No notices found in target/notices.' }
    $root = (Get-Location).Path
    $target = (Get-Item -LiteralPath 'target').FullName
    $work = New-Item -ItemType Directory -Path "target\nsis-$([guid]::NewGuid())"
    try {
        # Generate one file list for installation and selective removal. Never glob
        # target/release or recursively remove directories on a user's machine.
        # Use the same video types as Playlist::open.
        $extensions = @(
            'mkv mp4 mov m4v avi webm wmv flv 3gp 3g2 ts m2ts mts'
            'm2v mpg mpeg vob ogv asf divx f4v mxf ivf rm rmvb'
        ) -split ' '
        $payload = @(
            '!macro VideoTypes Action'
            foreach ($ext in $extensions) {
                '  !insertmacro ${Action} ".' + $ext + '"'
            }
            '!macroend'
            '!macro Payload Action'
            foreach ($file in $runtime + $licenses) {
                $source = [IO.Path]::GetRelativePath($root, $file.FullName)
                # Cargo may hard-link the final executable to target/release/deps.
                if ($source.Contains('$') -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                    throw "Unsupported NSIS input path: $source"
                }
                $dir = if ($source.StartsWith('target\notices\', [StringComparison]::OrdinalIgnoreCase)) {
                    '\' + [IO.Path]::GetRelativePath($target, $file.DirectoryName)
                } else { '' }
                '  !insertmacro ${Action} "' + $source + '" "' + $dir + '" "' + $file.Name + '"'
            }
            '!macroend'
            '!macro RemoveEmptyNoticeDirectories'
            foreach ($item in $notices | Where-Object PSIsContainer | Sort-Object { $_.FullName.Length } -Descending) {
                if ($item.Name.Contains('$') -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                    throw "Unsupported notices directory: $item"
                }
                '  RMDir "$INSTDIR\' + [IO.Path]::GetRelativePath($target, $item.FullName) + '"'
            }
            '  RMDir "$INSTDIR\notices"'
            '!macroend'
        )
        $include = "target\$($work.Name)\payload.nsh"
        Set-Content -LiteralPath $include -Value $payload -Encoding utf8BOM
        $compiler = Get-NsisCompiler $work.FullName
        $numericVersion = ($Version -split '-', 2)[0] + '.0'
        $size = [Math]::Ceiling((($runtime + $licenses) | Measure-Object Length -Sum).Sum / 1KB)
        $filename = "vcat-$Version-windows-x64-setup.exe"
        $setup = "target\$($work.Name)\$filename"
        $options = @(
            '/NOCD', '/NOCONFIG', '/INPUTCHARSET', 'UTF8', '/V2', '/WX'
            "/DVERSION=$Version", "/DNUMERIC_VERSION=$numericVersion", "/DSIZE_KB=$size"
            "/DPAYLOAD=$include", "/DOUTPUT=$setup", 'packaging\windows\vcat.nsi'
        )
        & $compiler @options
        if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE." }
        if ((Get-Item -LiteralPath $setup).VersionInfo.ProductVersion -cne $Version) {
            throw 'Unexpected installer product version.'
        }
        $output = "dist\$filename"
        $null = New-Item -ItemType Directory -Force -Path dist
        Move-Item -LiteralPath $setup -Destination $output -Force
        Write-Host "Built $output"
    } finally {
        if ($work.Parent.FullName -eq $target -and $work.Name -match '^nsis-[a-f0-9-]{36}$') {
            Remove-Item -LiteralPath $work.FullName -Recurse -Force
        }
    }
} finally {
    Pop-Location
}
