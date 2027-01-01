<#
.SYNOPSIS
    Writes the licenses of all Rust crates that are part of the Windows programs into one file.
    A text that several crates share is written once.
#>
[CmdletBinding()]
param([Parameter(Mandatory)][string]$OutFile)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }

$Lines = & cargo tree --manifest-path (Join-Path $RepoRoot "Cargo.toml") --locked --workspace `
    --edges normal --target x86_64-pc-windows-msvc --prefix none --no-dedupe --format "{p}|{l}|{r}"
if ($LASTEXITCODE -ne 0) { throw "cargo tree failed with exit code $LASTEXITCODE" }

# -match follows the language of Windows, and in Turkish "I" is not the capital of "i".
$LicenseName = New-Object Text.RegularExpressions.Regex(
    '^(licen[sc]e|copying|notice|unlicense|copyright)', "IgnoreCase, CultureInvariant")

# The comparer tells texts apart that differ only in upper and lower case.
$Texts = New-Object Collections.Specialized.OrderedDictionary([StringComparer]::Ordinal)
$WithoutText = @()
foreach ($line in ($Lines | Where-Object { $_ } | Sort-Object -Unique)) {
    $package, $license, $repository = $line -split '\|'
    $name, $version = ($package -split ' ')[0, 1]
    if ($name -like "retrace-*") { continue }
    $title = "$name $($version.TrimStart('v')) ($license)"

    $folder = @(Get-ChildItem -Path (Join-Path $CargoHome "registry\src\*\$name-$($version.TrimStart('v'))") -Directory)
    if ($folder.Count -eq 0) { throw "The source of $title was not found in $CargoHome" }
    $files = @(Get-ChildItem -LiteralPath $folder[0].FullName -File |
        Where-Object { $LicenseName.IsMatch($_.Name) } | Sort-Object Name)
    if ($files.Count -eq 0) { $WithoutText += "$title $repository" }
    foreach ($file in $files) {
        $text = ([IO.File]::ReadAllText($file.FullName) -replace "`r`n", "`n").Trim()
        if (-not $Texts.Contains($text)) { $Texts[$text] = @() }
        $Texts[$text] += $title
    }
}
if ($Texts.Count -eq 0) { throw "No license texts were found" }

$Rule = "=" * 80
$Out = New-Object Text.StringBuilder
[void]$Out.Append("Retrace contains the following open source software.`n")
foreach ($entry in $Texts.GetEnumerator()) {
    [void]$Out.Append("`n$Rule`n$((@($entry.Value) | Select-Object -Unique) -join "`n")`n$Rule`n`n$($entry.Key)`n")
}
if ($WithoutText.Count -gt 0) {
    [void]$Out.Append("`n$Rule`nThese packages name their license but do not include its text:`n$Rule`n`n$($WithoutText -join "`n")`n")
}
[IO.File]::WriteAllText($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutFile), $Out.ToString())
Write-Host "    Licenses of other projects: $($Texts.Count) texts, $($WithoutText.Count) packages without one."
