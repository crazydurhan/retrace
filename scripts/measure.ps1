<#
.SYNOPSIS
    Measures how much of the computer a running Retrace uses, to compare two versions.

.DESCRIPTION
    Changes nothing. For numbers that can be compared, measure both versions with the same settings
    and the same game or desktop, and only after the replay is full.

.PARAMETER Seconds
    How long to measure.

.EXAMPLE
    .\dev -Measure
#>
[CmdletBinding()]
param(
    [ValidateRange(5, 3600)]
    [int]$Seconds = 60
)

# Runs on Windows PowerShell 5.1, which every Windows 10 and 11 installation has.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

# These classes have the same names in every Windows language, unlike the ones of Get-Counter.
$GpuEngine = "Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine"
$GpuMemory = "Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory"
$Thread = "Win32_PerfFormattedData_PerfProc_Thread"

function Get-Rows([string]$Class, [string]$Filter) {
    # Old graphics drivers do not have the GPU classes.
    return @(Get-CimInstance -ClassName $Class -Filter $Filter -ErrorAction SilentlyContinue)
}

function Get-Sum($Rows, [string]$Property) {
    $sum = 0.0
    foreach ($row in $Rows) {
        $sum += [double]$row.$Property
    }
    return $sum
}

# One reading of everything that has no running total.
function Get-Reading($Process) {
    $Process.Refresh()
    $id = $Process.Id
    $reading = @{
        "Memory (MB)" = $Process.PrivateMemorySize64 / 1MB
        "Threads" = $Process.Threads.Count
        "Handles" = $Process.HandleCount
        "Wake-ups per second" = Get-Sum (Get-Rows $Thread "IDProcess = $id") "ContextSwitchesPersec"
        "GPU memory (MB)" = (Get-Sum (Get-Rows $GpuMemory "Name LIKE 'pid[_]$id[_]%'") "DedicatedUsage") / 1MB
    }
    foreach ($row in Get-Rows $GpuEngine "Name LIKE 'pid[_]$id[_]%'") {
        # For example pid_4711_luid_0x00000000_0x0000D2A5_phys_0_eng_3_engtype_VideoEncode
        $name = "GPU $(($row.Name -split '_engtype_')[-1]) (%)"
        $reading[$name] = [double]$reading[$name] + [double]$row.UtilizationPercentage
    }
    return $reading
}

function Write-Result($Process, [double]$Cpu, $Readings) {
    $file = Get-Item -LiteralPath $Process.Path
    $running = [int]((Get-Date) - $Process.StartTime).TotalMinutes
    Write-Host ""
    Write-Host "$($Process.ProcessName) $($file.VersionInfo.FileVersion), built $($file.LastWriteTime.ToString('yyyy-MM-dd HH:mm')), running for $running min"
    Write-Host ("  {0,-28}{1,10}{2,10}" -f "", "average", "highest")
    Write-Host ("  {0,-28}{1,10:N2}" -f "CPU (%)", $Cpu)
    foreach ($name in ($Readings | ForEach-Object { $_.Keys } | Sort-Object -Unique)) {
        # A GPU engine that was not used at some moment is missing there, which means zero.
        $values = $Readings | ForEach-Object { [double]$_[$name] } | Measure-Object -Average -Maximum
        if ($values.Maximum -gt 0) {
            Write-Host ("  {0,-28}{1,10:N1}{2,10:N1}" -f $name, $values.Average, $values.Maximum)
        }
    }
}

$processes = @(Get-Process -Name "retrace-engine", "retrace-ui" -ErrorAction SilentlyContinue)
if (@($processes | Where-Object { $_.ProcessName -eq "retrace-engine" }).Count -eq 0) {
    throw "Retrace is not running. Start it and its recording first."
}

$system = Get-CimInstance -ClassName Win32_Processor | Select-Object -First 1
$cards = @(Get-CimInstance -ClassName Win32_VideoController | ForEach-Object { $_.Name }) -join ", "
Write-Host "Measuring for $Seconds seconds. Use the computer as usual."

# The first reading of a counter only gives it something to compare with.
$processes | ForEach-Object { [void](Get-Reading $_) }
$readings = @{}
$cpuBefore = @{}
foreach ($process in $processes) {
    $readings[$process.Id] = @()
    $cpuBefore[$process.Id] = $process.TotalProcessorTime
}

$watch = [Diagnostics.Stopwatch]::StartNew()
while ($watch.Elapsed.TotalSeconds -lt $Seconds) {
    Start-Sleep -Milliseconds 2000
    foreach ($process in $processes) {
        if ($process.HasExited) {
            throw "$($process.ProcessName) was closed during the measurement."
        }
        $readings[$process.Id] += Get-Reading $process
    }
}
$elapsed = $watch.Elapsed

Write-Host ""
Write-Host "$($system.Name.Trim()), $([Environment]::ProcessorCount) threads; $cards"
foreach ($process in $processes) {
    $process.Refresh()
    $used = ($process.TotalProcessorTime - $cpuBefore[$process.Id]).TotalMilliseconds
    $share = 100 * $used / $elapsed.TotalMilliseconds / [Environment]::ProcessorCount
    Write-Result $process $share $readings[$process.Id]
}
