<#
.SYNOPSIS
    Pulls the latest Retrace source, builds it, and starts it. Installs missing tools on request.

.PARAMETER NoPull
    Build what is on disk without running `git pull`.

.PARAMETER NoRun
    Build without starting Retrace.

.PARAMETER Test
    Run the test suite after the build.

.PARAMETER Installer
    Build the setup program instead of starting Retrace. Needs Inno Setup 6.

.PARAMETER Check
    Only report which tools were found. Changes nothing.

.EXAMPLE
    .\dev
    .\dev -Test
    .\dev -Installer
#>
[CmdletBinding()]
param(
    [switch]$NoPull,
    [switch]$NoRun,
    [switch]$Test,
    [switch]$Installer,
    [switch]$Check
)

# Runs on Windows PowerShell 5.1, which every Windows 10 and 11 installation has.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$FfmpegHome = Join-Path $env:LOCALAPPDATA "RetraceDev\ffmpeg-8.1"
$FfmpegUrl = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip"

function Write-Step([string]$Text) {
    Write-Host "==> $Text" -ForegroundColor Cyan
}

function Invoke-Tool([string]$Exe, [string[]]$Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "'$Exe $($Arguments -join ' ')' failed with exit code $LASTEXITCODE."
    }
}

function Test-Command([string]$Name) {
    return $null -ne (Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue)
}

# Newly installed tools change the saved PATH, not the one this window started with.
function Update-Path {
    $known = $env:Path -split ";"
    $saved = @([Environment]::GetEnvironmentVariable("Path", "Machine"),
        [Environment]::GetEnvironmentVariable("Path", "User"),
        (Join-Path $env:USERPROFILE ".cargo\bin")) -join ";"
    foreach ($dir in ($saved -split ";")) {
        if ($dir -and $known -notcontains $dir) {
            $env:Path += ";$dir"
            $known += $dir
        }
    }
}

function Find-LibClang {
    foreach ($dir in @($env:LIBCLANG_PATH, "$env:ProgramFiles\LLVM\bin")) {
        if ($dir -and (Test-Path -LiteralPath (Join-Path $dir "libclang.dll"))) {
            return $dir
        }
    }
    return $null
}

function Test-CppTools {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path -LiteralPath $vswhere)) {
        return $false
    }
    $found = & $vswhere -products "*" -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    return -not [string]::IsNullOrWhiteSpace(($found -join ""))
}

function Test-InnoSetup {
    if (Test-Command "ISCC.exe") {
        return $true
    }
    foreach ($base in @(${env:ProgramFiles(x86)}, $env:ProgramFiles, "$env:LOCALAPPDATA\Programs")) {
        if ($base -and (Test-Path -LiteralPath (Join-Path $base "Inno Setup 6\ISCC.exe"))) {
            return $true
        }
    }
    return $false
}

function Find-Ffmpeg {
    foreach ($dir in @($env:FFMPEG_DIR, $FfmpegHome)) {
        if ($dir -and (Test-Path -Path (Join-Path $dir "bin\avcodec-*.dll")) -and
            (Test-Path -LiteralPath (Join-Path $dir "include\libavcodec"))) {
            return $dir
        }
    }
    return $null
}

function Get-Tools {
    $tools = @(
        @{ Name = "Git"; Found = (Test-Command "git"); Install = @("Git.Git") }
        @{ Name = "Rust"; Found = (Test-Command "cargo"); Install = @("Rustlang.Rustup") }
        @{ Name = "Visual Studio C++ build tools"; Found = (Test-CppTools)
            Install = @("Microsoft.VisualStudio.2022.BuildTools", "--override",
                "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended") }
        @{ Name = "LLVM"; Found = ($null -ne (Find-LibClang)); Install = @("LLVM.LLVM") }
    )
    if ($Installer) {
        $tools += @{ Name = "Inno Setup 6"; Found = (Test-InnoSetup); Install = @("JRSoftware.InnoSetup") }
    }
    return $tools
}

function Install-MissingTools {
    $missing = @(Get-Tools | Where-Object { -not $_.Found })
    if ($missing.Count -eq 0) {
        return
    }
    Write-Host "Retrace needs these tools to build:"
    $missing | ForEach-Object { Write-Host "  - $($_.Name)" }
    if (-not (Test-Command "winget")) {
        throw "Install the tools above, then run this again. Automatic setup needs winget (App Installer in the Microsoft Store)."
    }
    if ((Read-Host "Install them now with winget? [y/N]") -notmatch "^\s*[ye]") {
        throw "Install the tools above, then run this again."
    }
    foreach ($tool in $missing) {
        Write-Step "Installing $($tool.Name)"
        $arguments = @("install", "--exact", "--source", "winget",
            "--accept-package-agreements", "--accept-source-agreements", "--id") + $tool.Install
        # The check below decides, since winget also reports a pending restart as a failure.
        & winget @arguments
    }
    Update-Path
    $still = @(Get-Tools | Where-Object { -not $_.Found } | ForEach-Object { $_.Name })
    if ($still.Count -gt 0) {
        throw "Not found after installation: $($still -join ', '). Restart Windows and run this again."
    }
}

function Install-Ffmpeg {
    Write-Step "Downloading FFmpeg 8.1 (LGPL)"
    $work = Join-Path ([IO.Path]::GetTempPath()) "retrace-ffmpeg-$PID"
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        $zip = Join-Path $work "ffmpeg.zip"
        Invoke-WebRequest -Uri $FfmpegUrl -OutFile $zip -UseBasicParsing
        Expand-Archive -LiteralPath $zip -DestinationPath (Join-Path $work "files")
        $root = Get-ChildItem -LiteralPath (Join-Path $work "files") -Directory | Select-Object -First 1
        New-Item -ItemType Directory -Path $FfmpegHome -Force | Out-Null
        Copy-Item -Path (Join-Path $root.FullName "*") -Destination $FfmpegHome -Recurse -Force
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force
    }
    if (-not (Find-Ffmpeg)) {
        throw "The FFmpeg download is incomplete. Delete $FfmpegHome and run this again."
    }
}

function Stop-Retrace {
    $running = @(Get-Process -Name "retrace-ui", "retrace-engine" -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        Write-Step "Closing Retrace (unsaved replay in memory is lost)"
        $running | Stop-Process -Force
        $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    }
}

function Invoke-Main {
    Update-Path

    if ($Check) {
        foreach ($tool in Get-Tools) {
            Write-Host ("{0,-32} {1}" -f $tool.Name, $(if ($tool.Found) { "found" } else { "missing" }))
        }
        Write-Host ("{0,-32} {1}" -f "FFmpeg 8.1", $(if (Find-Ffmpeg) { "found" } else { "missing, downloaded automatically" }))
        return
    }

    Install-MissingTools
    if (-not (Find-Ffmpeg)) {
        Install-Ffmpeg
    }

    if (-not $NoPull) {
        Write-Step "Getting the latest changes"
        Invoke-Tool "git" @("pull", "--ff-only")
    }

    $env:FFMPEG_DIR = Find-Ffmpeg
    $env:FFMPEG_BIN_DIR = Join-Path $env:FFMPEG_DIR "bin"
    $env:LIBCLANG_PATH = Find-LibClang
    $env:Path = "$env:FFMPEG_BIN_DIR;$env:Path;$env:LIBCLANG_PATH"
    # Same values as CI. Changing them makes Cargo rebuild everything.
    $env:RUSTFLAGS = "-C link-arg=/STACK:16777216"
    $env:RUST_MIN_STACK = "16777216"
    if (-not $Installer) {
        $env:CARGO_INCREMENTAL = "1"
    }

    # Windows cannot replace a program while it is running.
    Stop-Retrace

    Write-Step "Building (the first build takes much longer than later ones)"
    Invoke-Tool "cargo" @("build", "--release", "--locked", "-p", "retrace-engine", "-p", "retrace-ui")

    if ($Test) {
        Write-Step "Running tests"
        Invoke-Tool "cargo" @("test", "--workspace", "--locked", "--no-fail-fast")
    }

    if ($Installer) {
        & (Join-Path $RepoRoot "installer\bundle-windows.ps1") -SkipBuild
        return
    }

    $release = Join-Path $RepoRoot "target\release"
    Copy-Item -Path (Join-Path $env:FFMPEG_BIN_DIR "*.dll") -Destination $release -Force

    if ($NoRun) {
        Write-Step "Ready: $release\retrace-ui.exe"
    } else {
        Write-Step "Starting Retrace"
        # The window starts the engine next to it.
        Start-Process -FilePath (Join-Path $release "retrace-ui.exe")
    }
}

Push-Location $RepoRoot
try {
    Invoke-Main
} catch {
    Write-Host "Error: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
} finally {
    Pop-Location
}
