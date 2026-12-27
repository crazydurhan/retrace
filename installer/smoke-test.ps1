<#
.SYNOPSIS
    Installs, upgrades, and uninstalls Retrace silently and checks what each step leaves behind.
    Meant for CI: it changes the current user's real installation.
#>
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Setup)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$App = Join-Path $env:LOCALAPPDATA "Programs\Retrace"
$Logs = Join-Path $env:APPDATA "Retrace\logs"
$RunKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$Pipe = "retrace-ipc-$((Get-Process -Id $PID).SessionId)"

function Assert([bool]$Condition, [string]$What) {
    if (-not $Condition) { throw "FAILED: $What" }
    Write-Host "ok: $What"
}

function Wait-Until([scriptblock]$Condition, [int]$Seconds = 30) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while (-not (& $Condition)) {
        if ((Get-Date) -gt $deadline) { return $false }
        Start-Sleep -Milliseconds 200
    }
    return $true
}

function Test-Autostart {
    return $null -ne (Get-ItemProperty -Path $RunKey -Name "Retrace" -ErrorAction SilentlyContinue)
}

function Invoke-Setup([string]$Exe, [string[]]$More = @()) {
    $p = Start-Process -FilePath $Exe -ArgumentList (@("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART") + $More) -PassThru
    if (-not $p.WaitForExit(120000)) { throw "$Exe did not finish" }
    Assert ($p.ExitCode -eq 0) "$(Split-Path -Leaf $Exe) succeeded"
}

function Start-Engine {
    $engine = Start-Process -FilePath (Join-Path $App "retrace-engine.exe") -PassThru
    Assert (Wait-Until { [IO.Directory]::GetFiles("\\.\pipe\") -match [regex]::Escape($Pipe) }) "engine listens on its session's pipe"
    return $engine
}

function Get-CleanStops {
    return @(Get-ChildItem -Path $Logs -Filter "retrace-engine.*.log" -ErrorAction SilentlyContinue |
        Select-String -SimpleMatch "retrace-engine stopped").Count
}

function Get-Retrace([string]$Name) {
    return @(Get-Process -Name $Name -ErrorAction SilentlyContinue)
}

# Updates as the app does it and returns whether an engine runs afterwards.
function Invoke-Update([string]$State, [string[]]$More = @()) {
    Invoke-Setup $Setup (@("/LANG=turkish", "/UPDATE=$State") + $More) | Out-Host
    return Wait-Until { (Get-Retrace "retrace-engine").Count -gt 0 } -Seconds 5
}

function Test-Takeover([string]$Text) {
    return Wait-Until { @(Get-ChildItem -Path $Logs -Filter "retrace-engine.*.log" |
        Select-String -SimpleMatch "took over after an update" | Where-Object { $_.Line -match $Text }).Count -gt 0 }
}

try {
    Invoke-Setup $Setup @("/TASKS=autostart")
    Assert (Test-Autostart) "installing registers autostart"
    $engine = @(Start-Engine)[-1]

    $stops = Get-CleanStops
    Remove-ItemProperty -Path $RunKey -Name "Retrace"
    Invoke-Setup $Setup
    Assert ($engine.WaitForExit(5000)) "upgrading closes the engine"
    Assert ((Get-CleanStops) -eq $stops + 1) "the engine shut down by itself"
    Assert (-not (Test-Autostart)) "upgrading keeps autostart off"

    $engine = @(Start-Engine)[-1]
    Assert (Invoke-Update "recording") "an update starts the engine again"
    Assert $engine.HasExited "the update closed the old engine"
    Assert (Test-Takeover "was_recording.*true") "the new engine records again"
    Assert ((Get-Retrace "retrace-ui").Count -eq 0) "no window opens if none was open"

    $windowLogs = Join-Path $Logs "retrace-ui.*.log"
    Remove-Item -Path $windowLogs -ErrorAction SilentlyContinue
    Assert (Invoke-Update "idle" @("/WINDOW=1")) "an update starts an engine that did not record"
    Assert (Test-Takeover "was_recording.*false") "it does not record now either"
    Assert (Wait-Until { Test-Path -Path $windowLogs }) "the window opens again"
    Get-Retrace "retrace-ui" | Stop-Process -Force

    # Nothing is downloaded, so the window's program has nothing to do and ends without a window.
    $helper = Start-Process -FilePath (Join-Path $App "retrace-ui.exe") -ArgumentList "--install-update", "start" -PassThru
    Assert ($helper.WaitForExit(20000)) "without an update nothing is installed"

    Assert (-not (Invoke-Update "quit")) "after quitting, an update leaves Retrace closed"
    Assert (Invoke-Update "start") "an update at the start goes on starting"
    Get-Retrace "retrace-engine" | Stop-Process -Force
    Assert (Wait-Until { (Get-Retrace "retrace-engine").Count -eq 0 }) "the engine is closed for the next step"

    $engine = @(Start-Engine)[-1]
    # As if turned on in the app's settings.
    New-ItemProperty -Path $RunKey -Name "Retrace" -Value "`"$App\retrace-engine.exe`"" | Out-Null
    Invoke-Setup (Join-Path $App "unins000.exe")
    Assert (Wait-Until { -not (Test-Path -LiteralPath (Join-Path $App "retrace-engine.exe")) }) "uninstalling removes the app"
    Assert ($engine.WaitForExit(5000)) "uninstalling closes the engine"
    Assert (-not (Test-Autostart)) "uninstalling removes autostart"
} catch {
    Get-ChildItem -Path $Logs -Filter "retrace-engine.*.log" -ErrorAction SilentlyContinue | Get-Content -Tail 40
    throw
}
