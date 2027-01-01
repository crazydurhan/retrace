; Retrace — Per-User Inno Setup 6 Installer Script (Windows x64)
; Produces: installer\Output\Retrace-Setup-<version>-x64.exe
; Zero UAC prompt (PrivilegesRequired=lowest), installs to %LocalAppData%\Programs\Retrace.
; Bundles only dynamically linked LGPL-2.1+ FFmpeg DLLs (no GPL x264/x265/postproc).

#ifndef AppVersion
  #error Run bundle-windows.ps1, which passes the version of Cargo.toml
#endif

#ifndef StagingDir
  #define StagingDir "staging"
#endif

#define AppName "Retrace"
#define AppPublisher "Retrace Contributors"
#define EngineExe "retrace-engine.exe"
#define UiExe "retrace-ui.exe"
#define RunRegKey "Software\Microsoft\Windows\CurrentVersion\Run"

[Setup]
AppId={{8F3B4D92-6A7C-4E15-9B2D-7C8E4F1A2B30}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=Output
OutputBaseFilename=Retrace-Setup-{#AppVersion}-x64
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\assets\brand\retrace.ico
UninstallDisplayName={#AppName}
UninstallDisplayIcon={app}\{#UiExe}
CloseApplications=yes
RestartApplications=no
ChangesEnvironment=no
LicenseFile=..\LICENSE-MIT
ShowLanguageDialog=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"

[CustomMessages]
english.StartupGroup=Startup:
turkish.StartupGroup=Başlangıç:
english.AutostartTask=Start in the background when Windows starts
turkish.AutostartTask=Windows açılınca arka planda başlat
english.StartEngine=Start the Retrace background engine
turkish.StartEngine=Retrace'i arka planda başlat
english.DiskFull=There is not enough free space on the disk. Make some room and try again. Nothing was changed.
turkish.DiskFull=Diskte yeterli boş yer yok. Biraz yer açıp yeniden dene. Hiçbir şey değiştirilmedi.
english.FileInUse=Another program uses this file: %1%nClose it and try again. Nothing was changed.
turkish.FileInUse=Bu dosyayı başka bir program kullanıyor: %1%nOnu kapatıp yeniden dene. Hiçbir şey değiştirilmedi.
english.Opening=Opening Retrace
turkish.Opening=Retrace açılıyor
english.RemoveQuestion=Remove Retrace from this computer? Your saved clips stay.
turkish.RemoveQuestion=Retrace bu bilgisayardan kaldırılsın mı? Kaydettiğin klipler kalır.
english.RemoveSettings=Delete your settings and the data of the clip gallery too? Your saved clips stay.
turkish.RemoveSettings=Ayarların ve klip galerisinin verileri de silinsin mi? Kaydettiğin klipler kalır.
english.Removed=Retrace is removed.
turkish.Removed=Retrace kaldırıldı.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:AutostartTask}"; GroupDescription: "{cm:StartupGroup}"

[Files]
; The window that asks and shows the progress, see OpenOwnWindow. These are the files from below and
; are in the installer only once. They stand first because everything before them would have to be
; unpacked too.
Source: "images\mark-*.bmp"; Flags: dontcopy
Source: "{#StagingDir}\{#UiExe}"; Flags: dontcopy
Source: "{#StagingDir}\*.dll"; Flags: dontcopy

; Retrace binaries
Source: "{#StagingDir}\{#EngineExe}"; DestDir: "{app}"; Flags: ignoreversion; Check: IsWanted
Source: "{#StagingDir}\{#UiExe}"; DestDir: "{app}"; Flags: ignoreversion; Check: IsWanted

; Dynamically linked LGPL-2.1+ FFmpeg runtime DLLs (audited by bundle-windows.ps1)
Source: "{#StagingDir}\avcodec-*.dll"; DestDir: "{app}"; Flags: ignoreversion; Check: IsWanted
Source: "{#StagingDir}\avformat-*.dll"; DestDir: "{app}"; Flags: ignoreversion; Check: IsWanted
Source: "{#StagingDir}\avutil-*.dll"; DestDir: "{app}"; Flags: ignoreversion; Check: IsWanted
Source: "{#StagingDir}\swresample-*.dll"; DestDir: "{app}"; Flags: ignoreversion; Check: IsWanted
Source: "{#StagingDir}\swscale-*.dll"; DestDir: "{app}"; Flags: ignoreversion; Check: IsWanted

; Licenses of Retrace, FFmpeg (the full LGPL 2.1), the typeface, and the Rust packages
Source: "{#StagingDir}\LICENSES\*"; DestDir: "{app}\LICENSES"; Flags: ignoreversion recursesubdirs createallsubdirs; Check: IsWanted

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#UiExe}"; Comment: "Instant replay for Windows"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#UiExe}"; Tasks: desktopicon; Comment: "Instant replay for Windows"

[Registry]
Root: HKCU; Subkey: "{#RunRegKey}"; ValueType: string; ValueName: "{#AppName}"; ValueData: """{app}\{#EngineExe}"""; Flags: uninsdeletevalue; Tasks: autostart; Check: ShouldSetAutostart

[Run]
Filename: "{app}\{#EngineExe}"; Description: "{cm:StartEngine}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#UiExe}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent unchecked

[UninstallRun]
; Takes Retrace's files out of the games.
Filename: "{app}\{#EngineExe}"; Parameters: "--remove-game-files"; Flags: runhidden waituntilterminated; RunOnceId: "RemoveGameFiles"

[UninstallDelete]
; Clean up leftover application directory only; NEVER touch %UserProfile%\Videos\Retrace clips.
Type: filesandordirs; Name: "{app}\LICENSES"
; Installers that Retrace downloaded to update itself.
Type: filesandordirs; Name: "{localappdata}\{#AppName}\updates"
Type: dirifempty; Name: "{localappdata}\{#AppName}"

[Code]
const
  EVENT_MODIFY_STATE = $0002;
  { More than Retrace takes, as the old files are still there while the new ones are written. }
  FreeBytesNeeded = 400 * 1024 * 1024;
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{8F3B4D92-6A7C-4E15-9B2D-7C8E4F1A2B30}_is1';
  { Exists while files are being replaced. }
  InstallingMutex = 'Local\RetraceInstalling';
  { Exists while the window of the setup is there. }
  WindowMutex = 'Local\RetraceSetupWindow';
  { The window hides the card with this title. See crates/retrace-ui/src/installer.rs. }
  OpeningTitle = 'Retrace Setup is opening';
  StartupApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';

var
  IsUpgrade: Boolean;
  AutostartWasOn: Boolean;
  AutostartPreselected: Boolean;
  RetraceWasStopped: Boolean;
  { File in which the window of Retrace reads how far the installation is. }
  Report: String;
  ReportedPercent: Integer;
  Cancelled: Boolean;
  Opening: TSetupForm;
  { For the uninstaller. }
  AskedInWindow: Boolean;
  Answer: AnsiString;

function FindWindow(ClassName, WindowName: String): HWND;
  external 'FindWindowW@user32.dll stdcall';
function SetForegroundWindow(Wnd: HWND): BOOL;
  external 'SetForegroundWindow@user32.dll stdcall';
function OpenEvent(DesiredAccess: LongWord; InheritHandle: BOOL; Name: String): THandle;
  external 'OpenEventW@kernel32.dll stdcall';
function SetEvent(Event: THandle): BOOL;
  external 'SetEvent@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';

procedure RunTaskkill(const Arguments: String);
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), Arguments, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure WaitForMutex(const Name: String; const Milliseconds: Integer);
var
  Waited: Integer;
begin
  Waited := 0;
  while CheckForMutexes(Name) and (Waited < Milliseconds) do
  begin
    Sleep(100);
    Waited := Waited + 100;
  end;
end;

{ Asks the engine to finish and waits, so a clip being saved is written completely. Versions
  before 0.2.0 have no quit event and are ended by the taskkill that follows. }
procedure QuitEngine();
var
  QuitEvent: THandle;
begin
  QuitEvent := OpenEvent(EVENT_MODIFY_STATE, False, 'Local\RetraceEngineQuit');
  if QuitEvent = 0 then
    Exit;
  SetEvent(QuitEvent);
  CloseHandle(QuitEvent);

  { The engine holds this mutex until its process ends. }
  WaitForMutex('Local\RetraceEngineSingleton', 20000);
end;

procedure StopRunningRetraceProcesses();
begin
  { The window first: it could start the engine again. }
  RunTaskkill('/IM "{#UiExe}"');
  WaitForMutex('Local\RetraceUiSingleton', 3000);
  RunTaskkill('/F /IM "{#UiExe}"');
  QuitEngine();
  RunTaskkill('/F /IM "{#EngineExe}"');
  Sleep(250);
end;

{ Adds a step for the window. See crates/retrace-ui/src/installation.rs. }
procedure Tell(const Step: String);
var
  Lines: TArrayOfString;
  Tries: Integer;
begin
  if Report = '' then
    Exit;
  SetArrayLength(Lines, 1);
  Lines[0] := Step;
  { The window may be reading the file right now. }
  for Tries := 1 to 20 do
  begin
    if SaveStringsToUTF8FileWithoutBOM(Report, Lines, True) then
      Exit;
    Sleep(10);
  end;
end;

{ Asked before each file. The window cancels the first installation with a file. Setup cannot stop
  halfway when it is silent, so it skips the rest and then uninstalls what is there. }
function IsWanted(): Boolean;
begin
  if not Cancelled and not IsUpgrade and (Report <> '') then
    Cancelled := FileExists(Report + '.cancel');
  Result := not Cancelled;
end;

procedure CurInstallProgressChanged(CurProgress, MaxProgress: Integer);
var
  Percent: Integer;
begin
  if MaxProgress <= 0 then
    Exit;
  Percent := Round(CurProgress * 100.0 / MaxProgress);
  if Percent > ReportedPercent then
  begin
    ReportedPercent := Percent;
    Tell('percent ' + IntToStr(Percent));
  end;
end;

{ Unpacking the window and starting it can take some seconds. This card is there at once. }
procedure ShowOpening(const HasPicture: Boolean);
var
  Text: TNewStaticText;
  Picture: TBitmapImage;
  Left, Size: Integer;
begin
  Opening := CreateCustomForm(ScaleX(280), ScaleY(76), False, False);
  Opening.Caption := OpeningTitle;
  Opening.BorderStyle := bsNone;
  { Again, as the first size had a border. }
  Opening.ClientWidth := ScaleX(280);
  Opening.ClientHeight := ScaleY(76);
  Opening.Color := $00262420;
  Opening.Position := poScreenCenter;
  Left := ScaleX(24);
  if HasPicture then
  begin
    { The largest that fits. }
    Size := 64;
    while (Size > 32) and (Size > ScaleX(32)) do
      Size := Size - 16;
    ExtractTemporaryFile(Format('mark-%d.bmp', [Size]));
    Picture := TBitmapImage.Create(Opening);
    Picture.Parent := Opening;
    Picture.Bitmap.LoadFromFile(ExpandConstant(Format('{tmp}\mark-%d.bmp', [Size])));
    Picture.SetBounds(Left, (Opening.ClientHeight - Size) div 2, Size, Size);
    Left := Left + Size + ScaleX(16);
  end;
  Text := TNewStaticText.Create(Opening);
  Text.Parent := Opening;
  Text.Caption := CustomMessage('Opening');
  Text.Font.Color := $00E2E9E8;
  Text.Font.Size := 12;
  Text.Color := Opening.Color;
  Text.Left := Left;
  Text.Top := (Opening.ClientHeight - Text.Height) div 2;
  Opening.Show;
  Opening.Refresh;
end;

procedure HideOpening();
begin
  if Opening <> nil then
  begin
    Opening.Free;
    Opening := nil;
  end;
end;

{ Someone who does not see anything at once may open the installer twice. }
function BringToFront(const ClassName, Title: String): Boolean;
var
  Wnd: HWND;
begin
  Wnd := FindWindow(ClassName, Title);
  Result := Wnd <> 0;
  if Result then
    SetForegroundWindow(Wnd);
end;

function BringWindowToFront(): Boolean;
begin
  { The first class keeps folders of that name out, which have windows too. }
  Result := BringToFront('Zed::Window', 'Retrace Setup')
    or BringToFront('Zed::Window', 'Retrace kurulumu')
    or BringToFront('Zed::Window', 'Remove Retrace')
    or BringToFront('Zed::Window', 'Retrace''i kaldır')
    or BringToFront('TSetupForm', OpeningTitle);
end;

function InstalledVersion(): String;
begin
  Result := '';
  RegQueryStringValue(HKEY_CURRENT_USER, UninstallKey, 'DisplayVersion', Result);
end;

{ Shows Retrace's own window in place of these pages. It runs this installer again, silently.
  Returns False if the window could not be shown, for example because of an old graphics driver. }
function OpenOwnWindow(): Boolean;
var
  Exe, Folder: String;
  ResultCode: Integer;
begin
  Result := False;
  try
    ShowOpening(True);
    { An update may be running. Its files and this window would get in each other's way. }
    WaitForMutex(InstallingMutex, 60000);
    ExtractTemporaryFiles('{tmp}\*');
  except
    Log('Could not unpack the window: ' + GetExceptionMessage);
    Exit;
  end;
  { Under its usual name it would be closed together with the installed Retrace. }
  Exe := ExpandConstant('{tmp}\retrace-setup.exe');
  if not RenameFile(ExpandConstant('{tmp}\{#UiExe}'), Exe) then
    Exit;
  if not Exec(Exe, '--setup ' + AddQuotes(ExpandConstant('{srcexe}')) + ' "' + InstalledVersion() + '"',
    '', SW_SHOWNORMAL, ewWaitUntilTerminated, ResultCode) then
    Exit;
  Log(Format('The window ended with %d', [ResultCode]));
  Result := ResultCode = 0;
  if Result or not CheckForMutexes(InstallingMutex) then
    Exit;

  { The window is gone, but the installation that it started is not. If that one ends well, there
    is nothing left to ask. }
  WaitForMutex(InstallingMutex, 300000);
  Folder := '';
  RegQueryStringValue(HKEY_CURRENT_USER, UninstallKey, 'InstallLocation', Folder);
  Result := (InstalledVersion() = '{#AppVersion}') and
    Exec(AddBackslash(Folder) + '{#UiExe}', '', '', SW_SHOWNORMAL, ewNoWait, ResultCode);
end;

function InitializeSetup(): Boolean;
begin
  IsUpgrade := RegValueExists(HKEY_CURRENT_USER, UninstallKey, 'UninstallString');
  AutostartWasOn := RegValueExists(HKEY_CURRENT_USER, '{#RunRegKey}', '{#AppName}');
  Report := ExpandConstant('{param:REPORT|}');
  Result := True;
  { CLASSIC=1 is the way out if the window opens but cannot be read. }
  if WizardSilent() or (ExpandConstant('{param:CLASSIC|0}') = '1') then
    Exit;
  Result := not (BringWindowToFront() or OpenOwnWindow());
  HideOpening();
end;

{ On an upgrade, show the current autostart choice, which may have been changed in the app since. }
procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpSelectTasks) and IsUpgrade and not AutostartPreselected then
  begin
    AutostartPreselected := True;
    if AutostartWasOn then
      WizardSelectTasks('autostart')
    else
      WizardSelectTasks('!autostart');
  end;
end;

{ A silent upgrade asks nothing, so it must not change anything either. }
function ShouldSetAutostart(): Boolean;
begin
  Result := AutostartWasOn or not (IsUpgrade and WizardSilent());
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and not WizardIsTaskSelected('autostart') and not WizardSilent() then
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunRegKey}', '{#AppName}');
  { Windows removes Retrace with this. The usual one asks in windows that look nothing like it. }
  if CurStep = ssPostInstall then
    RegWriteStringValue(HKEY_CURRENT_USER, UninstallKey, 'UninstallString',
      AddQuotes(ExpandConstant('{uninstallexe}')) + ' /VERYSILENT /ASK=1');
  if (CurStep = ssDone) and not Cancelled then
    Tell('done ' + ExpandConstant('{app}'));
end;

function CanReplace(const FileName: String): Boolean;
var
  Stream: TFileStream;
begin
  try
    Stream := TFileStream.Create(FileName, fmOpenReadWrite or fmShareDenyNone);
    Stream.Free;
    Result := True;
  except
    Result := False;
  end;
end;

{ Returns an installed file that cannot be replaced, or nothing. A virus scanner may hold a file
  for a moment, so this tries for a while. }
function FindFileInUse(): String;
var
  Found: TFindRec;
  Tries: Integer;
begin
  for Tries := 1 to 20 do
  begin
    Result := '';
    if FindFirst(ExpandConstant('{app}\*'), Found) then
    try
      repeat
        if (Found.Attributes and FILE_ATTRIBUTE_DIRECTORY = 0) and
          not CanReplace(ExpandConstant('{app}\') + Found.Name) then
          Result := Found.Name;
      until (Result <> '') or not FindNext(Found);
    finally
      FindClose(Found);
    end;
    if Result = '' then
      Exit;
    Sleep(250);
  end;
end;

{ Setup cannot bring back files that it has replaced. So it finds out what could stop it halfway
  before it changes the first one. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Free, Total: Int64;
  Folder, FileName: String;
begin
  WaitForMutex(InstallingMutex, 120000);
  CreateMutex(InstallingMutex);
  StopRunningRetraceProcesses();
  RetraceWasStopped := True;
  Result := '';
  { The folder is not there yet the first time, but its drive is. }
  Folder := ExpandConstant('{app}');
  if not DirExists(Folder) then
    Folder := AddBackslash(ExtractFileDrive(Folder));
  if GetSpaceOnDisk64(Folder, Free, Total) and (Free < FreeBytesNeeded) then
    Result := CustomMessage('DiskFull')
  else if IsUpgrade then
  begin
    FileName := FindFileInUse();
    if FileName <> '' then
      Result := FmtMessage(CustomMessage('FileInUse'), [FileName]);
  end;
  if Result <> '' then
  begin
    FileName := Result;
    StringChangeEx(FileName, #13#10, ' ', True);
    StringChangeEx(FileName, #10, ' ', True);
    Tell('problem ' + FileName);
  end;
end;

{ Retrace passes UPDATE and WINDOW when it updates itself. See crates/retrace-ui/src/updates. This
  also runs after a failed installation, so that the user is not left without a recording. }
procedure DeinitializeSetup();
var
  Update: String;
  ResultCode, Tries: Integer;
begin
  if not RetraceWasStopped then
    Exit;
  if Cancelled then
  begin
    Exec(ExpandConstant('{uninstallexe}'), '/VERYSILENT /SUPPRESSMSGBOXES', '', SW_HIDE,
      ewWaitUntilTerminated, ResultCode);
    { The uninstaller goes on for a moment as a copy of itself. }
    Tries := 0;
    while FileExists(ExpandConstant('{app}\{#UiExe}')) and (Tries < 100) do
    begin
      Sleep(100);
      Tries := Tries + 1;
    end;
    Exit;
  end;
  Update := ExpandConstant('{param:UPDATE|}');
  if (Update = 'recording') or (Update = 'idle') then
    Exec(ExpandConstant('{app}\{#EngineExe}'), '--after-update ' + Update, '', SW_HIDE, ewNoWait, ResultCode)
  else if Update = 'start' then
    Exec(ExpandConstant('{app}\{#EngineExe}'), '', '', SW_HIDE, ewNoWait, ResultCode);
  if ExpandConstant('{param:WINDOW|0}') = '1' then
    Exec(ExpandConstant('{app}\{#UiExe}'), '', '', SW_SHOWNORMAL, ewNoWait, ResultCode);
end;

{ Asks in Retrace's own window, which stays open until everything is done. A copy of the program
  shows it, as the installed one is about to go. Returns False if the window could not be shown. }
function AskInWindow(): Boolean;
var
  Found: TFindRec;
  App, Temp, Exe: String;
  Waited, ResultCode: Integer;
  WasThere: Boolean;
begin
  Result := False;
  App := ExpandConstant('{app}\');
  Temp := ExpandConstant('{tmp}\');
  Exe := Temp + 'retrace-setup.exe';
  Report := Temp + 'report.txt';
  if not CopyFile(App + '{#UiExe}', Exe, False) then
    Exit;
  if FindFirst(App + '*.dll', Found) then
  try
    repeat
      if not CopyFile(App + Found.Name, Temp + Found.Name, False) then
        Exit;
    until not FindNext(Found);
  finally
    FindClose(Found);
  end;
  { Not in the folder of Retrace, or that could not be deleted. }
  if not Exec(Exe, '--uninstall ' + AddQuotes(Report), Temp, SW_SHOWNORMAL, ewNoWait, ResultCode) then
    Exit;

  Waited := 0;
  WasThere := False;
  while not LoadStringFromFile(Report + '.answer', Answer) do
  begin
    if CheckForMutexes(WindowMutex) then
      WasThere := True
    else if WasThere or (Waited > 25000) then
    begin
      { It may have answered with its last breath. }
      if LoadStringFromFile(Report + '.answer', Answer) then
        Break;
      Exit;
    end;
    Sleep(100);
    Waited := Waited + 100;
  end;
  AskedInWindow := True;
  Result := True;
end;

function InitializeUninstall(): Boolean;
begin
  Result := True;
  if ExpandConstant('{param:ASK|0}') <> '1' then
    Exit;
  if BringWindowToFront() then
  begin
    Result := False;
    Exit;
  end;
  ShowOpening(False);
  WaitForMutex(InstallingMutex, 120000);
  if not AskInWindow() then
  begin
    Answer := 'keep';
    if MsgBox(CustomMessage('RemoveQuestion'), mbConfirmation, MB_YESNO) = IDYES then
    begin
      Answer := 'remove';
      if MsgBox(CustomMessage('RemoveSettings'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        Answer := 'clean';
    end;
  end;
  HideOpening();
  Result := Answer <> 'keep';
end;

{ Only what Retrace has written there. Someone may keep clips in the same folder. }
procedure DeleteSettings();
var
  Folder: String;
begin
  Folder := ExpandConstant('{userappdata}\Retrace\');
  DelTree(Folder + 'config.*', False, True, False);
  DelTree(Folder + 'gallery.*', False, True, False);
  DelTree(Folder + 'library.*', False, True, False);
  DelTree(Folder + 'window.*', False, True, False);
  DelTree(Folder + 'microphone-muted', False, True, False);
  DelTree(Folder + 'google-drive.*', False, True, False);
  DelTree(Folder + 'sharing', True, True, True);
  DelTree(Folder + 'logs', True, True, True);
  DelTree(Folder + 'thumbs', True, True, True);
  RemoveDir(Folder);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopRunningRetraceProcesses();
  if CurUninstallStep = usPostUninstall then
  begin
    { Ensure HKCU auto-start Run value is always removed on uninstall. }
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunRegKey}', '{#AppName}');
    RegDeleteValue(HKEY_CURRENT_USER, StartupApprovedKey, '{#AppName}');

    if (Answer = '') and DirExists(ExpandConstant('{userappdata}\Retrace')) and
      (SuppressibleMsgBox(CustomMessage('RemoveSettings'), mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then
      Answer := 'clean';
    if Answer = 'clean' then
      DeleteSettings();
    if AskedInWindow then
      Tell('done ' + ExpandConstant('{app}'))
    else if Answer <> '' then
      SuppressibleMsgBox(CustomMessage('Removed'), mbInformation, MB_OK, IDOK);
  end;
end;

{ The window runs from the temporary folder, which is deleted after this. }
procedure DeinitializeUninstall();
begin
  if not AskedInWindow then
    Exit;
  WaitForMutex(WindowMutex, 600000);
  { Windows lets go of the program a moment later. }
  Sleep(500);
end;
