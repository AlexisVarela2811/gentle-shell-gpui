; Windows installer for Gentle Shell (Inno Setup 6). Per-user: no admin rights,
; installs into %LOCALAPPDATA%\Programs\Gentle Shell, so the in-app updater can
; replace the exe there. Built by the Release workflow:
;   ISCC /DAppVersion=<version> /DSourceExe=<path to gentle-shell-gpui.exe>
;        /DServerExe=<path to gentle-shell-server.exe>
;        /DConptyDir=<folder conpty.ps1 filled>
;        /DOutputDir=<dir> /DIconFile=<path to icon.ico> installer.iss
; Output: gentle-shell-gpui-<version>-windows-x86_64-setup.exe

#ifndef AppVersion
  #error AppVersion is required (/DAppVersion=...)
#endif

; Windows wants a purely numeric file version: drop a prerelease suffix.
#define NumericVersion Pos("-", AppVersion) > 0 ? Copy(AppVersion, 1, Pos("-", AppVersion) - 1) : AppVersion

[Setup]
; Never change: Windows matches upgrades and the uninstaller by this id.
AppId={{EA8317C7-3FC6-4F38-B4D6-C32357A71260}
AppName=Gentle Shell
AppVersion={#AppVersion}
AppVerName=Gentle Shell {#AppVersion}
AppPublisher=Ismael Osuna
AppPublisherURL=https://github.com/Gentleman-Programming/gentle-shell-gpui
AppSupportURL=https://github.com/Gentleman-Programming/gentle-shell-gpui/issues
AppUpdatesURL=https://github.com/Gentleman-Programming/gentle-shell-gpui/releases
; The same product name and version as the programs, as code signing requires.
VersionInfoVersion={#NumericVersion}
VersionInfoProductName=Gentle Shell
VersionInfoProductTextVersion={#AppVersion}
; Shown before installing: what leaves the computer. An in-place upgrade shows
; it again; the in-app updater doesn't run this installer.
InfoBeforeFile=privacy.txt
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\Gentle Shell
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir={#OutputDir}
OutputBaseFilename=gentle-shell-gpui-{#AppVersion}-windows-x86_64-setup
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\gentle-shell-gpui.exe
UninstallDisplayName=Gentle Shell
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running Gentle Shell before replacing it, and start it again after.
CloseApplications=yes
; Only the app is asked to. Windows can't close its server nor the terminals'
; OpenConsole.exe, neither of which has a window, and one that can't be closed
; ends Setup there: a silent one stops with exit code 5 before any file, and
; before StopServer. The terminals' go with the app; StopServer ends the server.
CloseApplicationsFilter=gentle-shell-gpui.exe
RestartApplications=yes
; `gsd` goes on the user PATH: tell running programs the environment changed.
ChangesEnvironment=yes
#if Ver >= EncodeVer(6, 7, 0)
; Inno Setup 6.7 turns Windows' RedirectionGuard on for Setup by default, and
; a Setup that didn't ask for admin rights passes it on to the programs it
; starts: the app launched at the end (and restarted after an update), then
; the server it starts and every agent in it, which then can't follow the
; junctions pnpm makes in Gentle Shell's own install (error 448; the launcher
; says "no active Gentle Shell version", #720). It protects an elevated
; Setup from junctions a standard user planted; this one runs as that user
; and writes only where that user already can, so there is nothing to guard.
RedirectionGuard=no
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "notelemetry"; Description: "Turn off Gentle AI's anonymous usage telemetry"; GroupDescription: "Privacy:"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
; The server this machine's agents run in, so they outlive the app. One
; still running is stopped first (a running exe can't be overwritten); its
; sessions come back when the app starts it again.
Source: "{#ServerExe}"; DestDir: "{app}"; Flags: ignoreversion; BeforeInstall: StopServer
; Microsoft's pseudoconsole for the terminals (conpty.ps1). The library is
; loaded from beside the app, and starts the host beside it.
Source: "{#ConptyDir}\OpenConsole.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ConptyDir}\conpty.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ConptyDir}\ConPTY-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
; `gsd`: open Gentle Shell from any terminal folder (see crates/app/src/platform/gsd.rs).
Source: "gsd.cmd"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Gentle Shell"; Filename: "{app}\gentle-shell-gpui.exe"
Name: "{autodesktop}\Gentle Shell"; Filename: "{app}\gentle-shell-gpui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\gentle-shell-gpui.exe"; Description: "{cm:LaunchProgram,Gentle Shell}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; The previous files an in-app update leaves until the next start.
Type: files; Name: "{app}\gentle-shell-gpui.exe.old"
Type: files; Name: "{app}\gentle-shell-server.exe.old"
Type: files; Name: "{app}\OpenConsole.exe.old"
Type: files; Name: "{app}\conpty.dll.old"
Type: files; Name: "{app}\ConPTY-LICENSE.txt.old"
; The pseudoconsole itself, when the app brought it (its updates and repair
; write files this installer didn't).
Type: files; Name: "{app}\OpenConsole.exe"
Type: files; Name: "{app}\conpty.dll"
Type: files; Name: "{app}\ConPTY-LICENSE.txt"

[UninstallRun]
Filename: "{app}\gentle-shell-server.exe"; Parameters: "stop"; Flags: runhidden; RunOnceId: "StopServer"

[Registry]
; Append {app}\bin to the user PATH once; the uninstaller takes it out again.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Check: NeedsAddPath(ExpandConstant('{app}\bin'))
; Gentle AI's own opt-out. It stays after uninstalling: other installs of
; Gentle AI read it too, and losing it would turn their telemetry back on.
Root: HKCU; Subkey: "Environment"; ValueType: string; ValueName: "GENTLE_AI_TELEMETRY"; ValueData: "0"; Tasks: notelemetry

[Code]
function SetEnvironmentVariable(Name, Value: string): Boolean;
  external 'SetEnvironmentVariableW@kernel32.dll stdcall';

// The app opened by the last page inherits Setup's environment, which was
// read before the opt-out was saved.
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('notelemetry') then
    SetEnvironmentVariable('GENTLE_AI_TELEMETRY', '0');
end;

procedure StopServer;
var
  Server, Old: string;
  Code: Integer;
begin
  Server := ExpandConstant('{app}\gentle-shell-server.exe');
  if not FileExists(Server) then
    exit;
  Exec(Server, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code);
  // One that didn't stop keeps its file, which Setup could only skip, leaving
  // the old server. A running exe can be renamed, so the new one goes in its
  // place: the app then replaces the server that runs, and deletes this file
  // on a later start.
  Old := Server + '.old';
  DeleteFile(Old);
  if RenameFile(Server, Old) then
    DeleteFile(Old);
end;

function PathHasEntry(Path, Entry: string): Boolean;
begin
  Result := Pos(';' + Uppercase(Entry) + ';', ';' + Uppercase(Path) + ';') > 0;
end;

function NeedsAddPath(Entry: string): Boolean;
var
  Path: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    Path := '';
  Result := not PathHasEntry(Path, Entry);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path, Entry: string;
  P: Integer;
begin
  if CurUninstallStep <> usUninstall then
    exit;
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    exit;
  Entry := ExpandConstant('{app}\bin');
  Path := ';' + Path + ';';
  P := Pos(';' + Uppercase(Entry) + ';', Uppercase(Path));
  if P = 0 then
    exit;
  Delete(Path, P, Length(Entry) + 1);
  Path := Copy(Path, 2, Length(Path) - 2);
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path);
end;
