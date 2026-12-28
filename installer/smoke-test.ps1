<#
.SYNOPSIS
    Installs, upgrades, and uninstalls Retrace silently and checks what each step leaves behind.
    Meant for CI: it changes the current user's real installation.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Setup,
    # An older release to update from.
    [Parameter(Mandatory)][string]$OldSetup,
    # The compiled test `real_update` of retrace-ui.
    [Parameter(Mandatory)][string]$UpdateTest,
    # Each part starts and ends without an installed Retrace, so they can run on two computers.
    [ValidateSet("Window", "Update", "All")][string]$Part = "All",
    # Folder for pictures of the setup window.
    [string]$Pictures = $env:TEMP
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$App = Join-Path $env:LOCALAPPDATA "Programs\Retrace"
$Logs = Join-Path $env:APPDATA "Retrace\logs"
$Config = Join-Path $env:APPDATA "Retrace\config.toml"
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

function Test-Running([string]$Name) {
    return $null -ne (Get-Process -Name $Name -ErrorAction SilentlyContinue)
}

# Updates as the app does it and returns whether an engine runs afterwards.
function Invoke-Update([string]$State, [string[]]$More = @()) {
    Invoke-Setup $Setup (@("/LANG=turkish", "/UPDATE=$State") + $More) | Out-Host
    return Wait-Until { Test-Running "retrace-engine" } -Seconds 5
}

function Test-Takeover([string]$Text) {
    return Wait-Until { @(Get-ChildItem -Path $Logs -Filter "retrace-engine.*.log" |
        Select-String -SimpleMatch "took over after an update" | Where-Object { $_.Line -match $Text }).Count -gt 0 }
}

function Get-Hashes {
    return (Get-ChildItem -Path $App -File | Where-Object Name -NotLike "unins*" | Sort-Object Name | Get-FileHash).Hash -join " "
}

Add-Type -AssemblyName System.Drawing
Add-Type -Namespace Win32 -Name Windows -MemberDefinition @"
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string name);
[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr wnd, uint msg, IntPtr w, IntPtr l);
[DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr wnd);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr wnd, [Out] int[] rect);
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr wnd);
"@
[Win32.Windows]::SetProcessDPIAware() | Out-Null

# The window that Retrace shows in place of the installer's pages. Windows here are in English.
function Get-SetupWindow([string]$Title = "Retrace Setup") {
    return [Win32.Windows]::FindWindow("Zed::Window", $Title)
}

# The card that is there while the window is being unpacked.
function Test-Card {
    $card = [Win32.Windows]::FindWindow("TSetupForm", "Retrace Setup is opening")
    return ($card -ne 0) -and [Win32.Windows]::IsWindowVisible($card)
}

# Folders that installers have left in the temporary folder. Inno Setup removes the ones of its
# uninstaller the next time.
function Get-Leftovers {
    return @(Get-ChildItem -Path $env:TEMP -Directory -Filter "is-*.tmp" | Where-Object Name -NotLike "*-uninstall.tmp" | ForEach-Object FullName)
}

function Save-Picture([IntPtr]$Window, [string]$Name) {
    $r = [int[]]::new(4)
    if (-not [Win32.Windows]::GetWindowRect($Window, $r)) { return }
    $picture = [Drawing.Bitmap]::new($r[2] - $r[0], $r[3] - $r[1])
    $canvas = [Drawing.Graphics]::FromImage($picture)
    $canvas.CopyFromScreen($r[0], $r[1], 0, 0, $picture.Size)
    $picture.Save((Join-Path $Pictures "$Name.png"))
    $canvas.Dispose()
    $picture.Dispose()
}

# Clicks at a place of the window's content, in the units of its layout.
function Invoke-Click([IntPtr]$Window, [int]$X, [int]$Y) {
    $scale = [Win32.Windows]::GetDpiForWindow($Window) / 96
    $at = [IntPtr](([int]($Y * $scale) -shl 16) -bor [int]($X * $scale))
    [Win32.Windows]::PostMessage($Window, 0x200, [IntPtr]0, $at) | Out-Null
    Start-Sleep -Milliseconds 200
    [Win32.Windows]::PostMessage($Window, 0x201, [IntPtr]1, $at) | Out-Null
    Start-Sleep -Milliseconds 100
    [Win32.Windows]::PostMessage($Window, 0x202, [IntPtr]0, $at) | Out-Null
}

# Opens the installer as a double click does and returns it once its window is there.
function Open-Setup {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process -FilePath $Setup -PassThru
    Assert (Wait-Until { Test-Card }) "a card is there while the window is opening" | Out-Host
    Write-Host "the card took $($watch.ElapsedMilliseconds) ms"
    Assert (Wait-Until { (Get-SetupWindow) -ne 0 }) "the installer opens Retrace's window" | Out-Host
    Write-Host "the window took $($watch.ElapsedMilliseconds) ms"
    Start-Sleep -Seconds 1
    Assert (-not (Test-Card)) "the card makes room for it" | Out-Host
    return $p
}

# Removes Retrace as the Windows settings do it, and returns the uninstaller once it asks.
function Open-Uninstaller {
    $key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{8F3B4D92-6A7C-4E15-9B2D-7C8E4F1A2B30}_is1"
    $command = (Get-ItemProperty -Path $key).UninstallString
    Assert ($command -match '^"?(?<exe>.+?\.exe)"? (?<args>.+)$') "Windows knows how to remove Retrace" | Out-Host
    $p = Start-Process -FilePath $Matches.exe -ArgumentList $Matches.args -PassThru
    Assert (Wait-Until { (Get-SetupWindow "Remove Retrace") -ne 0 }) "the uninstaller opens Retrace's window" | Out-Host
    Start-Sleep -Seconds 1
    return $p
}

function Test-Wizard {
    return $null -ne (Get-Process | Where-Object { $_.ProcessName -like "Retrace-Setup*" -and $_.MainWindowTitle -like "Setup*Retrace*" })
}

function Close-Setup {
    Get-Process | Where-Object ProcessName -Like "Retrace-Setup*" | Stop-Process -Force
    Assert (Wait-Until { -not (Test-Wizard) }) "the installer is closed"
}

# Installs in Retrace's window by clicking at these places, one after the other.
function Install-InWindow([string]$Name, [int[][]]$Clicks) {
    $p = Open-Setup
    $window = Get-SetupWindow
    $number = 0
    Save-Picture $window "$Name-$number"
    foreach ($click in $Clicks) {
        Invoke-Click $window $click[0] $click[1]
        Start-Sleep -Milliseconds 1200
        $number++
        Save-Picture $window "$Name-$number"
    }
    Assert ($p.WaitForExit(120000)) "the installer ends"
    Assert (Test-Path -LiteralPath (Join-Path $App "retrace-engine.exe")) "Retrace is installed"
    Assert (Wait-Until { (Test-Running "retrace-ui") -and (Test-Running "retrace-engine") }) "Retrace opens and records"
    Assert ((Get-SetupWindow) -eq 0) "the setup window is gone"
}

# Retrace's own windows, for installing and removing.
function Test-Windows {
    # The setup window: closed again, opened twice, and broken.
    $p = Open-Setup
    $second = Start-Process -FilePath $Setup -PassThru
    Assert ($second.WaitForExit(20000)) "a second installer leaves the first one alone"
    [Win32.Windows]::PostMessage((Get-SetupWindow), 0x10, [IntPtr]0, [IntPtr]0) | Out-Null
    Assert ($p.WaitForExit(20000)) "closing the window ends the installer"
    Assert (-not (Test-Path -LiteralPath $App)) "nothing is installed then"

    Open-Setup | Out-Null
    Get-Process -Name "retrace-setup" | Stop-Process -Force
    Assert (Wait-Until { Test-Wizard }) "the installer's own pages appear if the window fails"
    Close-Setup
    # That one could not clean up.
    $leftovers = @(Get-Leftovers)

    # Cancelled while files are being copied.
    $p = Open-Setup
    $window = Get-SetupWindow
    Invoke-Click $window 600 359
    Assert (Wait-Until { Test-Path -LiteralPath $App }) "an installation begins"
    Save-Picture $window "cancel-0"
    Invoke-Click $window 430 500
    Start-Sleep -Milliseconds 300
    Save-Picture $window "cancel-1"
    Assert (Wait-Until { -not (Test-Path -LiteralPath $App) -and -not (Test-Path -Path $Config) }) "cancelling takes everything back"
    Start-Sleep -Seconds 2
    Save-Picture $window "cancel-2"
    Assert (-not (Test-Autostart)) "autostart too"
    [Win32.Windows]::PostMessage($window, 0x10, [IntPtr]0, [IntPtr]0) | Out-Null
    Assert ($p.WaitForExit(20000)) "the window can be closed then"

    # The window ends while files are being copied.
    $p = Open-Setup
    Invoke-Click (Get-SetupWindow) 600 359
    Assert (Wait-Until { Test-Path -LiteralPath $App }) "another installation begins"
    Get-Process -Name "retrace-setup" | Stop-Process -Force
    Assert ($p.WaitForExit(120000)) "an installation goes on without its window"
    Assert (Wait-Until { (Test-Running "retrace-ui") -and (Test-Running "retrace-engine") }) "Retrace opens and records all the same"

    # Removed in Windows: kept first, and then with the settings but without the clips.
    $p = Open-Uninstaller
    $window = Get-SetupWindow "Remove Retrace"
    Save-Picture $window "remove-0"
    Invoke-Click $window 523 437
    Assert ($p.WaitForExit(20000)) "the uninstaller can be left"
    Assert (Test-Running "retrace-engine") "Retrace goes on recording then"
    $clips = Join-Path $env:USERPROFILE "Videos\Retrace"
    $clip = Join-Path $clips "smoke-test.mp4"
    New-Item -ItemType Directory -Force -Path $clips | Out-Null
    Set-Content -Path $clip -Value "a clip"
    Open-Uninstaller | Out-Null
    $window = Get-SetupWindow "Remove Retrace"
    Invoke-Click $window 796 352
    Start-Sleep -Milliseconds 500
    Save-Picture $window "remove-1"
    Invoke-Click $window 430 437
    Start-Sleep -Milliseconds 300
    Save-Picture $window "remove-2"
    Assert (Wait-Until { -not (Test-Path -LiteralPath $App) }) "Retrace is removed"
    Assert (Wait-Until { -not (Test-Path -Path $Config) -and -not (Test-Path -Path $Logs) }) "its settings are gone"
    Assert (Test-Path -Path $clip) "the clips stay"
    Remove-Item -Path $clip
    Start-Sleep -Seconds 2
    Save-Picture $window "remove-3"
    [Win32.Windows]::PostMessage($window, 0x10, [IntPtr]0, [IntPtr]0) | Out-Null
    Assert (Wait-Until { (Get-SetupWindow "Remove Retrace") -eq 0 }) "the window can be closed then"
    $clean = Wait-Until { -not (Get-Leftovers | Where-Object { $_ -notin $leftovers }) }
    if (-not $clean) { Get-Leftovers | Where-Object { $_ -notin $leftovers } | Get-ChildItem -Recurse | Out-Host }
    Assert $clean "no temporary files stay"

    # A disk without enough room.
    $disk = Join-Path $env:TEMP "small.vhdx"
    "create vdisk file=`"$disk`" maximum=200 type=expandable", "select vdisk file=`"$disk`"", "attach vdisk",
        "create partition primary", "format fs=ntfs quick", "assign letter=R" | diskpart | Out-Host
    $report = Join-Path $env:TEMP "small.txt"
    $p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/LANG=english", "/DIR=R:\Retrace", "/REPORT=$report" -PassThru
    Assert ($p.WaitForExit(60000) -and $p.ExitCode -ne 0) "nothing is installed on a full disk"
    Assert ((Get-Content -Path $report -Raw) -match "problem There is not enough free space") "the window learns why"
    Assert (-not (Test-Path -Path "R:\Retrace\*")) "no files are left there"
    # Windows may hold the file for longer, so it stays where it is.
    "select vdisk file=`"$disk`"", "detach vdisk" | diskpart | Out-Host

    # The recommended settings.
    $icon = Join-Path ([Environment]::GetFolderPath("Desktop")) "Retrace.lnk"
    Install-InWindow "install" @(, @(600, 359))
    Assert (Test-Autostart) "the recommended settings register autostart"
    Assert (-not (Test-Path -LiteralPath $icon)) "they put no icon on the desktop"
    Assert ((Get-Content -Path $Config -Raw) -match "duration_secs = 60\b") "the answers are in the settings"
    Install-InWindow "again" @(, @(600, 415))
    Get-Process -Name "retrace-ui" | Stop-Process -Force
    Invoke-Setup (Join-Path $App "unins000.exe")
    Assert (Wait-Until { -not (Test-Path -LiteralPath (Join-Path $App "retrace-engine.exe")) }) "it can be uninstalled"
    Remove-Item -Path $Config

    # Choose my settings, 2 min, continue, continue, no autostart, desktop icon, install.
    Install-InWindow "ask" @(@(600, 418), @(733, 286), @(780, 560), @(780, 560), @(798, 192), @(798, 270), @(790, 560))
    Assert (-not (Test-Autostart)) "autostart can be declined"
    Assert (Test-Path -LiteralPath $icon) "an icon on the desktop can be asked for"
    Assert ((Get-Content -Path $Config -Raw) -match "duration_secs = 120\b") "the chosen length is in the settings"
    Get-Process -Name "retrace-ui" | Stop-Process -Force
    Invoke-Setup (Join-Path $App "unins000.exe")
    Assert (Wait-Until { -not (Test-Path -LiteralPath (Join-Path $App "retrace-engine.exe")) }) "it can be uninstalled again"
    Assert (-not (Test-Path -LiteralPath $icon)) "the icon is gone too"
    Get-ChildItem -Path $Logs -Filter "retrace-engine.*.log" | Remove-Item
}

# Silent installations and updates.
function Test-Updates {
    # From the last release to this version, by the code that the window runs.
    Invoke-Setup $OldSetup
    New-Item -ItemType Directory -Force -Path (Split-Path $Config) | Out-Null
    Set-Content -Path $Config -Value "[video]`nfps = 48"
    $engine = @(Start-Engine)[-1]
    $old = Get-Hashes

    # A file that cannot be replaced: the old version stays whole and records again.
    $dll = @(Get-ChildItem -Path $App -Filter "avutil-*.dll")[0].FullName
    $lock = [IO.File]::Open($dll, "Open", "Read", "Read")
    $p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE=recording" -PassThru
    Assert ($p.WaitForExit(120000) -and $p.ExitCode -ne 0) "an update that cannot replace a file fails"
    $lock.Dispose()
    Assert ((Get-Hashes) -eq $old) "a failed update changes no file"
    Assert (Wait-Until { Test-Running "retrace-engine" }) "the old version starts again"

    $env:RETRACE_TEST_SETUP = (Resolve-Path $Setup).Path
    & $UpdateTest --ignored | Out-Host
    Assert ($LASTEXITCODE -eq 0) "the window's code installs the update"
    Assert ((Get-Hashes) -ne $old) "the files are the new ones"
    Assert (Test-Takeover "was_recording.*true") "the new engine records again"
    Assert ((Get-Content -Path $Config -Raw) -match "fps = 48") "the settings are kept"
    $attempt = Join-Path $env:LOCALAPPDATA "Retrace\updates\installing.txt"
    Assert (Wait-Until { (Test-Running "retrace-ui") -and -not (Test-Path -Path $attempt) }) "the window opens and tells that it worked"
    Get-Process -Name "retrace-ui" | Stop-Process -Force
    Invoke-Setup (Join-Path $App "unins000.exe")
    Assert (Wait-Until { -not (Test-Path -LiteralPath (Join-Path $App "retrace-engine.exe")) }) "an updated Retrace can be uninstalled"
    Get-ChildItem -Path $Logs -Filter "retrace-engine.*.log" | Remove-Item

    Invoke-Setup $Setup @("/TASKS=autostart")
    Assert (Test-Autostart) "installing registers autostart"
    $engine = @(Start-Engine)[-1]

    # Automatic clips: the engine tells CS2 its address and hears what the game sends there.
    $steam = Join-Path $env:TEMP "smoke-steam"
    $cs2 = Join-Path $steam "steamapps\common\Counter-Strike Global Offensive\game\csgo\cfg"
    $game = Join-Path $cs2 "gamestate_integration_retrace.cfg"
    $dota2 = Join-Path $steam "steamapps\common\dota 2 beta\game\dota\cfg"
    $dota2Folder = Join-Path $dota2 "gamestate_integration"
    New-Item -ItemType Directory -Force -Path $cs2, $dota2 | Out-Null
    New-Item -Force -Path "HKCU:\Software\Valve\Steam" | Out-Null
    New-ItemProperty -Path "HKCU:\Software\Valve\Steam" -Name "SteamPath" -Value $steam.Replace("\", "/") | Out-Null
    Get-Process -Name "retrace-engine" | Stop-Process -Force
    $engine.WaitForExit()
    Add-Content -Path $Config -Value "`n[auto_clips]`ncs2 = true`ndota2 = true"
    $engine = @(Start-Engine)[-1]
    Assert (Wait-Until { Test-Path -LiteralPath $game }) "CS2 gets a file"
    Assert (Wait-Until { Test-Path -Path (Join-Path $dota2Folder "*.cfg") }) "Dota 2 gets a file"
    $text = Get-Content -LiteralPath $game -Raw
    Assert ($text -match '"uri" "(?<uri>[^"]+)"') "it has an address"
    $uri = $Matches.uri
    Assert ($text -match '"token" "(?<token>\w{32})"') "it has a token"
    $body = @{ provider = @{ steamid = "1" }; auth = @{ token = $Matches.token } } | ConvertTo-Json
    $answer = Invoke-WebRequest -Uri $uri -Method Post -Body $body -ContentType "application/json" -UseBasicParsing
    Assert ($answer.StatusCode -eq 200) "the engine answers the game"
    Assert (Wait-Until { @(Get-ChildItem -Path $Logs -Filter "retrace-engine.*.log" |
        Select-String -SimpleMatch "CS2 is connected").Count -gt 0 }) "the engine understands the game"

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
    Assert (-not (Test-Running "retrace-ui")) "no window opens if none was open"

    $windowLogs = Join-Path $Logs "retrace-ui.*.log"
    Remove-Item -Path $windowLogs -ErrorAction SilentlyContinue
    Assert (Invoke-Update "idle" @("/WINDOW=1")) "an update starts an engine that did not record"
    Assert (Test-Takeover "was_recording.*false") "it does not record now either"
    Assert (Wait-Until { Test-Path -Path $windowLogs }) "the window opens again"
    Get-Process -Name "retrace-ui" | Stop-Process -Force

    # Nothing is downloaded, so the window's program has nothing to do and ends without a window.
    $helper = Start-Process -FilePath (Join-Path $App "retrace-ui.exe") -ArgumentList "--install-update", "start" -PassThru
    Assert ($helper.WaitForExit(20000)) "without an update nothing is installed"

    Assert (-not (Invoke-Update "quit")) "after quitting, an update leaves Retrace closed"
    Assert (Invoke-Update "start") "an update at the start goes on starting"
    Get-Process -Name "retrace-engine" | Stop-Process -Force
    Assert (Wait-Until { -not (Test-Running "retrace-engine") }) "the engine is closed for the next step"

    $engine = @(Start-Engine)[-1]
    # As if turned on in the app's settings.
    New-ItemProperty -Path $RunKey -Name "Retrace" -Value "`"$App\retrace-engine.exe`"" | Out-Null
    Invoke-Setup (Join-Path $App "unins000.exe")
    Assert (Wait-Until { -not (Test-Path -LiteralPath (Join-Path $App "retrace-engine.exe")) }) "uninstalling removes the app"
    Assert ($engine.WaitForExit(5000)) "uninstalling closes the engine"
    Assert (-not (Test-Autostart)) "uninstalling removes autostart"
    Assert (-not (Test-Path -LiteralPath $game)) "uninstalling removes the file from CS2"
    Assert (-not (Test-Path -LiteralPath $dota2Folder)) "uninstalling removes the folder from Dota 2"
    Remove-Item -Path "HKCU:\Software\Valve\Steam"
}

try {
    New-Item -ItemType Directory -Force -Path $Pictures | Out-Null
    if ($Part -ne "Update") { Test-Windows }
    if ($Part -ne "Window") { Test-Updates }
} catch {
    Get-ChildItem -Path $Logs -Filter "installer.log" -ErrorAction SilentlyContinue | Get-Content -Tail 60
    Get-ChildItem -Path $Logs -Filter "retrace-setup.*.log" -ErrorAction SilentlyContinue | Get-Content -Tail 40
    Get-ChildItem -Path $Logs -Filter "retrace-engine.*.log" -ErrorAction SilentlyContinue | Get-Content -Tail 40
    throw
}
