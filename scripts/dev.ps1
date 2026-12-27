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

.PARAMETER Measure
    Measure how much of the computer the running Retrace uses. Builds nothing.

.PARAMETER NewUpdateKey
    Make the key that signs updates. Needed once. Builds nothing.

.PARAMETER Check
    Only report which tools were found. Changes nothing.

.EXAMPLE
    .\dev
    .\dev -Test
    .\dev -Installer
    .\dev -Measure
#>
[CmdletBinding()]
param(
    [switch]$NoPull,
    [switch]$NoRun,
    [switch]$Test,
    [switch]$Installer,
    [switch]$Measure,
    [switch]$NewUpdateKey,
    [switch]$Check
)

# Runs on Windows PowerShell 5.1, which every Windows 10 and 11 installation has.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$RepoRoot = Split-Path -Parent $PSScriptRoot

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

# Brings Rust up to the version the source needs.
function Update-Rust {
    $manifest = Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw
    $needed = [version][regex]::Match($manifest, '(?m)^rust-version = "([\d.]+)"').Groups[1].Value
    if ((Get-RustVersion) -ge $needed) {
        return
    }
    if (-not (Test-Command "rustup")) {
        throw "Retrace needs Rust $needed or later. Install it from https://rustup.rs and run this again."
    }
    Write-Step "Updating Rust to $needed or later"
    Invoke-Tool "rustup" @("update", "stable", "--no-self-update")
    if ((Get-RustVersion) -lt $needed) {
        throw "Rust is still older than $needed. Run 'rustup show' in this folder to see which version is used."
    }
}

function Get-RustVersion {
    $text = (& rustc --version) -join ""
    if ($text -notmatch "rustc (\d+\.\d+)") {
        throw "Could not read the Rust version from '$text'."
    }
    return [version]$Matches[1]
}

function Stop-Retrace {
    $running = @(Get-Process -Name "retrace-ui", "retrace-engine" -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        Write-Step "Closing Retrace (unsaved replay in memory is lost)"
        # Lets the engine finish a clip that is being saved. The window goes first, since it could
        # start the engine again.
        $running | Where-Object { $_.Name -eq "retrace-ui" } | Stop-Process -Force
        $quit = $null
        if ([Threading.EventWaitHandle]::TryOpenExisting("Local\RetraceEngineQuit", [ref]$quit)) {
            [void]$quit.Set()
            $quit.Dispose()
            $running | Wait-Process -Timeout 20 -ErrorAction SilentlyContinue
        }
        $running = @($running | Where-Object { -not $_.HasExited })
    }
    if ($running.Count -gt 0) {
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
        return
    }

    if ($Measure) {
        & (Join-Path $PSScriptRoot "measure.ps1")
        return
    }

    if ($NewUpdateKey) {
        & (Join-Path $PSScriptRoot "new-update-key.ps1")
        return
    }

    Install-MissingTools
    if (-not $NoPull) {
        Write-Step "Getting the latest changes"
        $before = (Get-FileHash -LiteralPath $PSCommandPath).Hash
        Invoke-Tool "git" @("pull", "--ff-only")
        if ((Get-FileHash -LiteralPath $PSCommandPath).Hash -ne $before) {
            # PowerShell keeps running the version it loaded, so continue in the new one.
            & $PSCommandPath -NoPull -NoRun:$NoRun -Test:$Test -Installer:$Installer
            exit $LASTEXITCODE
        }
    }

    Update-Rust

    # After pulling, since the pinned FFmpeg version may have changed.
    if (-not $env:FFMPEG_DIR) {
        Write-Step "Preparing FFmpeg"
        $env:FFMPEG_DIR = & (Join-Path $PSScriptRoot "get-ffmpeg.ps1")
    }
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
exit 0
