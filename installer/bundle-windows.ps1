<#
.SYNOPSIS
    Builds Retrace release binaries (optional), audits & stages LGPL-only FFmpeg DLLs,
    and compiles the per-user Inno Setup 6 Windows installer.

.PARAMETER FfmpegBinDir
    Directory containing dynamically linked LGPL FFmpeg DLLs (avcodec-*.dll, avformat-*.dll,
    avutil-*.dll, swresample-*.dll, swscale-*.dll). Falls back to $env:FFMPEG_BIN_DIR or
    "$env:FFMPEG_DIR\bin".

.PARAMETER SkipBuild
    Skip `cargo build --release --workspace` when binaries are already built in TargetDir.

.PARAMETER RequireImportScan
    Fail with a non-zero exit code if neither dumpbin.exe, llvm-objdump, nor objdump is available
    to perform the PE import table audit (Layer 2). Enable this in CI.
#>
[CmdletBinding()]
param(
    [string]$FfmpegBinDir = "",
    [string]$TargetDir = "",
    [string]$StagingDir = "",
    [string]$IsccPath = "",
    [switch]$SkipBuild,
    [switch]$RequireImportScan
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Resolve-Path (Join-Path $ScriptDir "..")
if ((Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw) -notmatch '(?m)^version = "(?<version>[^"]+)"') {
    throw "Cargo.toml has no version"
}
$Version = $Matches.version

if ([string]::IsNullOrWhiteSpace($FfmpegBinDir)) {
    $envBin = [Environment]::GetEnvironmentVariable("FFMPEG_BIN_DIR")
    $envDir = [Environment]::GetEnvironmentVariable("FFMPEG_DIR")
    if (-not [string]::IsNullOrWhiteSpace($envBin)) {
        $FfmpegBinDir = $envBin
    } elseif (-not [string]::IsNullOrWhiteSpace($envDir)) {
        $FfmpegBinDir = Join-Path $envDir "bin"
    }
}

if ([string]::IsNullOrWhiteSpace($FfmpegBinDir) -or -not (Test-Path -LiteralPath $FfmpegBinDir -PathType Container)) {
    throw "FFmpeg bin directory not found. Pass -FfmpegBinDir or set FFMPEG_BIN_DIR / FFMPEG_DIR."
}

$ResolvedFfmpegBin = (Resolve-Path -LiteralPath $FfmpegBinDir).Path
if ([string]::IsNullOrWhiteSpace($TargetDir)) {
    $TargetDir = Join-Path $RepoRoot "target\release"
}
if ([string]::IsNullOrWhiteSpace($StagingDir)) {
    $StagingDir = Join-Path $ScriptDir "staging"
}

$LicenseFile = Join-Path $ScriptDir "LICENSES\FFMPEG-LGPL-2.1.txt"
if (-not (Test-Path -LiteralPath $LicenseFile -PathType Leaf) -or (Get-Item -LiteralPath $LicenseFile).Length -lt 1000) {
    throw "Required LGPL license file missing or truncated: $LicenseFile"
}

if (-not $SkipBuild) {
    Write-Host "==> Building release workspace..." -ForegroundColor Cyan
    Push-Location $RepoRoot
    try {
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release --workspace failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$EngineSrc = Join-Path $TargetDir "retrace-engine.exe"
$UiSrc = Join-Path $TargetDir "retrace-ui.exe"
foreach ($bin in @($EngineSrc, $UiSrc)) {
    if (-not (Test-Path -LiteralPath $bin -PathType Leaf)) {
        throw "Required Retrace executable missing: $bin"
    }
}

# Prepare clean staging directory
if (Test-Path -LiteralPath $StagingDir) {
    Remove-Item -LiteralPath $StagingDir -Recurse -Force
}
New-Item -ItemType Directory -Path $StagingDir -Force | Out-Null
$LicensesStage = Join-Path $StagingDir "LICENSES"
New-Item -ItemType Directory -Path $LicensesStage -Force | Out-Null

# Stage Retrace binaries and license text
Copy-Item -LiteralPath $EngineSrc -Destination (Join-Path $StagingDir "retrace-engine.exe") -Force
Copy-Item -LiteralPath $UiSrc -Destination (Join-Path $StagingDir "retrace-ui.exe") -Force
Copy-Item -LiteralPath $LicenseFile -Destination (Join-Path $LicensesStage "FFMPEG-LGPL-2.1.txt") -Force
Copy-Item -LiteralPath (Join-Path $RepoRoot "crates\retrace-ui\assets\fonts\OFL.txt") -Destination (Join-Path $LicensesStage "BARLOW-OFL-1.1.txt") -Force

foreach ($license in @("LICENSE-MIT", "LICENSE-APACHE")) {
    Copy-Item -LiteralPath (Join-Path $RepoRoot $license) -Destination (Join-Path $LicensesStage "$license.txt") -Force
}
& (Join-Path $ScriptDir "third-party-licenses.ps1") -OutFile (Join-Path $LicensesStage "THIRD-PARTY.txt")

# Copy only the required dynamically linked LGPL FFmpeg DLL families
$RequiredDllPatterns = @(
    "avcodec-*.dll",
    "avformat-*.dll",
    "avutil-*.dll",
    "swresample-*.dll",
    "swscale-*.dll"
)

$CopiedDlls = @()
foreach ($pattern in $RequiredDllPatterns) {
    $dllMatches = @(Get-ChildItem -LiteralPath $ResolvedFfmpegBin -Filter $pattern -File)
    if ($dllMatches.Count -eq 0) {
        throw "Required LGPL FFmpeg DLL matching '$pattern' not found in $ResolvedFfmpegBin"
    }
    foreach ($dll in $dllMatches) {
        $dest = Join-Path $StagingDir $dll.Name
        Copy-Item -LiteralPath $dll.FullName -Destination $dest -Force
        $CopiedDlls += (Get-Item -LiteralPath $dest)
    }
}

Write-Host "==> Running LGPL-2.1+ compliance audit..." -ForegroundColor Cyan

# 1. Reject any GPL / nonfree companion DLLs in staging and source bin dir
$ForbiddenDllRegex = '^(lib)?(x264|x265|xvid|postproc|faac|fdk[-_]aac)'
$AllStagedDlls = @(Get-ChildItem -LiteralPath $StagingDir -Filter "*.dll" -File)
foreach ($dll in $AllStagedDlls) {
    if ($dll.Name -imatch $ForbiddenDllRegex) {
        throw "LGPL COMPLIANCE FAILURE: Forbidden GPL/nonfree DLL staged: $($dll.Name)"
    }
}

$SourceForbiddenDlls = @(
    Get-ChildItem -LiteralPath $ResolvedFfmpegBin -Filter "*.dll" -File |
        Where-Object { $_.Name -imatch $ForbiddenDllRegex }
)
if ($SourceForbiddenDlls.Count -gt 0) {
    $names = ($SourceForbiddenDlls | ForEach-Object { $_.Name }) -join ", "
    throw "LGPL COMPLIANCE FAILURE: FFmpeg bin dir contains GPL/nonfree DLLs ($names). Use an LGPL-only build (e.g. BtbN win64-lgpl-shared)."
}

# 2. Check PE import tables using dumpbin/llvm-objdump/objdump
$DumpbinCmd = Get-Command "dumpbin.exe" -ErrorAction SilentlyContinue
$ObjdumpCmd = Get-Command "llvm-objdump" -ErrorAction SilentlyContinue
if (-not $ObjdumpCmd) {
    $ObjdumpCmd = Get-Command "objdump" -ErrorAction SilentlyContinue
}

if (-not $DumpbinCmd -and -not $ObjdumpCmd) {
    $msg = "Neither dumpbin.exe, llvm-objdump, nor objdump was found on PATH; cannot perform PE import table audit (Layer 2)."
    if ($RequireImportScan) {
        throw "LGPL COMPLIANCE FAILURE: $msg"
    }
    Write-Warning "$msg Install LLVM or pass -RequireImportScan in CI."
} else {
    $ForbiddenImportRegex = '(?i)(?<![a-z0-9])(?:lib)?(?:x264|x265|xvid|postproc|fdk[-_]aac|faac)(?:[._\-0-9a-z]*\.dll|(?![a-z]))'
    foreach ($dll in $CopiedDlls) {
        $importText = ""
        if ($DumpbinCmd) {
            $importText = (& $DumpbinCmd.Source /IMPORTS $dll.FullName 2>&1) -join "`n"
        } else {
            $importText = (& $ObjdumpCmd.Source -p $dll.FullName 2>&1) -join "`n"
        }
        if ($LASTEXITCODE -ne 0) {
            throw "LGPL COMPLIANCE FAILURE: PE import inspection failed on $($dll.Name) (exit code $LASTEXITCODE)."
        }
        if ($importText -and $importText -match $ForbiddenImportRegex) {
            throw "LGPL COMPLIANCE FAILURE: $($dll.Name) imports forbidden GPL/nonfree library marker matching '$($Matches[0])'."
        }
    }
}

# 3. Scan copied FFmpeg DLLs (specifically avcodec-*.dll & siblings) for GPL/nonfree build flags & encoder markers.
# Note: use negative lookbehind (?<!L) before "GPL version" so "LGPL version 2.1" does not false-positive,
# and (?<!--disable-) before lib* names so FFmpeg's embedded configure "--disable-lib*" flags do not false-positive.
$ForbiddenBytePatterns = @(
    '--enable-gpl',
    '--enable-nonfree',
    '(?<!L)GPL version [23]',
    '\bx264_encoder_open(?:_\d+)?\b',
    '\bx265_encoder_open(?:_\d+)?\b',
    '\bx265_api_get(?:_\d+)?\b',
    '(?<!--disable-)\blibx264',
    '(?<!--disable-)\blibx265',
    '(?<!--disable-)\blibxvid(?:core|[-_\d]+)?\b',
    '(?<!--disable-)\blibfdk[-_]aac'
)

foreach ($dll in $CopiedDlls) {
    $bytes = [System.IO.File]::ReadAllBytes($dll.FullName)
    $ascii = [System.Text.Encoding]::ASCII.GetString($bytes)
    foreach ($pat in $ForbiddenBytePatterns) {
        if ([System.Text.RegularExpressions.Regex]::IsMatch($ascii, $pat, [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)) {
            throw "LGPL COMPLIANCE FAILURE: $($dll.Name) contains forbidden GPL/nonfree marker matching regex '$pat'."
        }
    }
}

Write-Host "    LGPL audit passed for $($CopiedDlls.Count) FFmpeg DLL(s)." -ForegroundColor Green

# Locate Inno Setup Compiler (ISCC.exe)
if ([string]::IsNullOrWhiteSpace($IsccPath)) {
    $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        $IsccPath = $cmd.Source
    } else {
        $candidates = @()
        foreach ($envName in @("ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA")) {
            $base = [Environment]::GetEnvironmentVariable($envName)
            if (-not [string]::IsNullOrWhiteSpace($base)) {
                if ($envName -eq "LOCALAPPDATA") {
                    $candidates += (Join-Path $base "Programs\Inno Setup 6\ISCC.exe")
                } else {
                    $candidates += (Join-Path $base "Inno Setup 6\ISCC.exe")
                }
            }
        }
        foreach ($candidate in $candidates) {
            if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                $IsccPath = $candidate
                break
            }
        }
    }
}

if ([string]::IsNullOrWhiteSpace($IsccPath) -or -not (Test-Path -LiteralPath $IsccPath -PathType Leaf)) {
    throw "ISCC.exe (Inno Setup 6) not found. Install Inno Setup 6 or pass -IsccPath."
}

$IssPath = Join-Path $ScriptDir "retrace.iss"
$ResolvedStaging = (Resolve-Path -LiteralPath $StagingDir).Path

Write-Host "==> Compiling Inno Setup installer via $IsccPath..." -ForegroundColor Cyan
& $IsccPath "/DAppVersion=$Version" "/DStagingDir=$ResolvedStaging" $IssPath
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

$SetupExe = Join-Path $ScriptDir "Output\Retrace-Setup-$Version-x64.exe"
if (-not (Test-Path -LiteralPath $SetupExe -PathType Leaf)) {
    throw "Expected installer output not found: $SetupExe"
}

$Info = Get-Item -LiteralPath $SetupExe
$Hash = (Get-FileHash -LiteralPath $SetupExe -Algorithm SHA256).Hash
$SizeMb = [math]::Round($Info.Length / 1MB, 2)
Write-Host "==> Installer ready: $($Info.FullName) ($SizeMb MB)" -ForegroundColor Green
Write-Host "    SHA-256: $Hash" -ForegroundColor Green
