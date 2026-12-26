<#
.SYNOPSIS
    Downloads the exact FFmpeg build that Retrace ships and prints its folder.

.DESCRIPTION
    CI and dev.ps1 both use this script, so every installer contains the same reviewed build. To
    update FFmpeg, change the three values below together. Use a month-end autobuild: BtbN deletes
    the daily ones after two weeks. The hash is in the release's checksums.sha256.
#>
[CmdletBinding()]
param([string]$CacheDir = (Join-Path $env:LOCALAPPDATA "RetraceDev"))

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$Release = "autobuild-2026-11-30-12-45"
$Package = "ffmpeg-n8.1.3-1018-g945159fc5b-win64-lgpl-shared-8.1"
$Sha256 = "ee25bbe9f737686b2184ff119cada3f3db3371e73d9a5839c63feaee84537d4e"

$target = Join-Path $CacheDir $Package
if (-not (Test-Path -LiteralPath $target)) {
    $work = Join-Path $CacheDir "download-$PID"
    New-Item -ItemType Directory -Path $work -Force | Out-Null
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        $zip = Join-Path $work "ffmpeg.zip"
        Invoke-WebRequest -Uri "https://github.com/BtbN/FFmpeg-Builds/releases/download/$Release/$Package.zip" -OutFile $zip -UseBasicParsing
        $actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
        if ($actual -ne $Sha256) {
            throw "The FFmpeg download does not match the expected SHA-256 ($actual)."
        }
        Expand-Archive -LiteralPath $zip -DestinationPath $work
        # Moved last, so an interrupted run never leaves a half-filled folder behind.
        Move-Item -LiteralPath (Join-Path $work $Package) -Destination $target
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force
    }
}
Write-Output $target
