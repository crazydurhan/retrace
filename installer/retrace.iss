; Retrace — Per-User Inno Setup 6 Installer Script (Windows x64)
; Produces: installer\Output\Retrace-Setup-0.2.0-x64.exe
; Zero UAC prompt (PrivilegesRequired=lowest), installs to %LocalAppData%\Programs\Retrace.
; Bundles only dynamically linked LGPL-2.1+ FFmpeg DLLs (no GPL x264/x265/postproc).

#ifndef AppVersion
  #define AppVersion "0.2.0"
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
LicenseFile=LICENSES\FFMPEG-LGPL-2.1.txt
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

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:AutostartTask}"; GroupDescription: "{cm:StartupGroup}"

[Files]
; Retrace binaries
Source: "{#StagingDir}\{#EngineExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\{#UiExe}"; DestDir: "{app}"; Flags: ignoreversion

; Dynamically linked LGPL-2.1+ FFmpeg runtime DLLs (audited by bundle-windows.ps1)
Source: "{#StagingDir}\avcodec-*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\avformat-*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\avutil-*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\swresample-*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\swscale-*.dll"; DestDir: "{app}"; Flags: ignoreversion

; License notices (includes full GNU LGPL v2.1 text for FFmpeg)
Source: "{#StagingDir}\LICENSES\*"; DestDir: "{app}\LICENSES"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#UiExe}"; Comment: "Instant replay for Windows"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#UiExe}"; Tasks: desktopicon; Comment: "Instant replay for Windows"

[Registry]
Root: HKCU; Subkey: "{#RunRegKey}"; ValueType: string; ValueName: "{#AppName}"; ValueData: """{app}\{#EngineExe}"""; Flags: uninsdeletevalue; Tasks: autostart; Check: ShouldSetAutostart

[Run]
Filename: "{app}\{#EngineExe}"; Description: "{cm:StartEngine}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#UiExe}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent unchecked

[UninstallDelete]
; Clean up leftover application directory only; NEVER touch %UserProfile%\Videos\Retrace clips.
Type: filesandordirs; Name: "{app}\LICENSES"
; Installers that Retrace downloaded to update itself.
Type: filesandordirs; Name: "{localappdata}\{#AppName}\updates"
Type: dirifempty; Name: "{localappdata}\{#AppName}"

[Code]
const
  EVENT_MODIFY_STATE = $0002;
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{8F3B4D92-6A7C-4E15-9B2D-7C8E4F1A2B30}_is1';
  StartupApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';

var
  IsUpgrade: Boolean;
  AutostartWasOn: Boolean;
  AutostartPreselected: Boolean;
  RetraceWasStopped: Boolean;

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

{ Asks the engine to finish and waits, so a clip being saved is written completely. Versions
  before 0.2.0 have no quit event and are ended by the taskkill that follows. }
procedure QuitEngine();
var
  QuitEvent: THandle;
  Waited: Integer;
begin
  QuitEvent := OpenEvent(EVENT_MODIFY_STATE, False, 'Local\RetraceEngineQuit');
  if QuitEvent = 0 then
    Exit;
  SetEvent(QuitEvent);
  CloseHandle(QuitEvent);

  { The engine holds this mutex until its process ends. }
  Waited := 0;
  while CheckForMutexes('Local\RetraceEngineSingleton') and (Waited < 20000) do
  begin
    Sleep(100);
    Waited := Waited + 100;
  end;
end;

procedure StopRunningRetraceProcesses();
begin
  { The window first: it could start the engine again. }
  RunTaskkill('/IM "{#UiExe}"');
  Sleep(400);
  RunTaskkill('/F /IM "{#UiExe}"');
  QuitEngine();
  RunTaskkill('/F /IM "{#EngineExe}"');
  Sleep(250);
end;

function InitializeSetup(): Boolean;
begin
  IsUpgrade := RegValueExists(HKEY_CURRENT_USER, UninstallKey, 'UninstallString');
  AutostartWasOn := RegValueExists(HKEY_CURRENT_USER, '{#RunRegKey}', '{#AppName}');
  Result := True;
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
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningRetraceProcesses();
  RetraceWasStopped := True;
  Result := '';
end;

{ Retrace passes UPDATE and WINDOW when it updates itself. See crates/retrace-ui/src/updates. This
  also runs after a failed installation, so that the user is not left without a recording. }
procedure DeinitializeSetup();
var
  Update: String;
  ResultCode: Integer;
begin
  if not RetraceWasStopped then
    Exit;
  Update := ExpandConstant('{param:UPDATE|}');
  if (Update = 'recording') or (Update = 'idle') then
    Exec(ExpandConstant('{app}\{#EngineExe}'), '--after-update ' + Update, '', SW_HIDE, ewNoWait, ResultCode)
  else if Update = 'start' then
    Exec(ExpandConstant('{app}\{#EngineExe}'), '', '', SW_HIDE, ewNoWait, ResultCode);
  if ExpandConstant('{param:WINDOW|0}') = '1' then
    Exec(ExpandConstant('{app}\{#UiExe}'), '', '', SW_SHOWNORMAL, ewNoWait, ResultCode);
end;

function InitializeUninstall(): Boolean;
begin
  StopRunningRetraceProcesses();
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  AppDataDir: string;
  ClipsDir: string;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    { Ensure HKCU auto-start Run value is always removed on uninstall. }
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunRegKey}', '{#AppName}');
    RegDeleteValue(HKEY_CURRENT_USER, StartupApprovedKey, '{#AppName}');

    { Explicitly preserve saved clips under %UserProfile%\Videos\Retrace. }
    ClipsDir := ExpandConstant('{%USERPROFILE}\Videos\Retrace');
    AppDataDir := ExpandConstant('{userappdata}\Retrace');

    if DirExists(AppDataDir) then
    begin
      if SuppressibleMsgBox(
        'Delete Retrace settings and the gallery cache (' + AppDataDir + ')?' + #13#10 + #13#10 +
        'Note: Your saved clips (' + ClipsDir + ') will be kept.',
        mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2,
        IDNO
      ) = IDYES then
      begin
        DelTree(AppDataDir, True, True, True);
      end;
    end;
  end;
end;
