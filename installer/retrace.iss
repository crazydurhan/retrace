; Retrace — Per-User Inno Setup 6 Installer Script (Windows x64)
; Produces: installer\Output\Retrace-Setup-0.1.2-x64.exe
; Zero UAC prompt (PrivilegesRequired=lowest), installs to %LocalAppData%\Programs\Retrace.
; Bundles only dynamically linked LGPL-2.1+ FFmpeg DLLs (no GPL x264/x265/postproc).

#ifndef AppVersion
  #define AppVersion "0.1.2"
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

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start in the background when Windows starts"; GroupDescription: "Startup:"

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
Root: HKCU; Subkey: "{#RunRegKey}"; ValueType: string; ValueName: "{#AppName}"; ValueData: """{app}\{#EngineExe}"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\{#EngineExe}"; Description: "Start the Retrace background engine"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#UiExe}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent unchecked

[UninstallDelete]
; Clean up leftover application directory only; NEVER touch %UserProfile%\Videos\Retrace clips.
Type: filesandordirs; Name: "{app}\LICENSES"

[Code]
procedure StopProcessByImage(const ImageName: string);
var
  ResultCode: Integer;
begin
  { Send a polite close request first. Note: retrace-engine currently flushes cleanly via
    tray Quit / IpcRequest::ShutdownEngine / Ctrl-C (IPC/WM_CLOSE graceful exit is a future
    improvement), so taskkill /F /IM follows below if the process is still running. }
  if Exec(
    ExpandConstant('{sys}\taskkill.exe'),
    '/IM "' + ImageName + '" /T',
    '',
    SW_HIDE,
    ewWaitUntilTerminated,
    ResultCode
  ) and (ResultCode = 0) then
  begin
    Sleep(400);
  end;
  { Force fallback if the process is still alive before file replacement/removal. }
  Exec(
    ExpandConstant('{sys}\taskkill.exe'),
    '/F /IM "' + ImageName + '" /T',
    '',
    SW_HIDE,
    ewWaitUntilTerminated,
    ResultCode
  );
end;

procedure StopRunningRetraceProcesses();
begin
  StopProcessByImage('{#UiExe}');
  StopProcessByImage('{#EngineExe}');
  Sleep(250);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningRetraceProcesses();
  Result := '';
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

    { Explicitly preserve saved clips under %UserProfile%\Videos\Retrace. }
    ClipsDir := ExpandConstant('{%USERPROFILE}\Videos\Retrace');
    AppDataDir := ExpandConstant('{userappdata}\Retrace');

    if DirExists(AppDataDir) then
    begin
      if MsgBox(
        'Delete Retrace settings and the gallery cache (' + AppDataDir + ')?' + #13#10 + #13#10 +
        'Note: Your saved clips (' + ClipsDir + ') will be kept.',
        mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2
      ) = IDYES then
      begin
        DelTree(AppDataDir, True, True, True);
      end;
    end;
  end;
end;
