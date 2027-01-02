; Windows installer (Inno Setup 6), for the current user: no administrator
; rights. One click installs and opens the app. Run by scripts/package-desktop.sh:
;   iscc /DVersion=X.Y.Z /DApp=<folder of clos.exe> /O<out> /F<name> clos.iss
; Quiet: clos-<version>-windows-x86_64-setup.exe /VERYSILENT

[Setup]
; never change it: how Windows knows an update from another program
AppId={{49F7BF77-B15B-4E10-AD62-85886923F95E}
AppName=Clos
AppVersion={#Version}
AppPublisher=Clos
AppPublisherURL=https://github.com/mgl/clos
AppSupportURL=https://github.com/mgl/clos/issues
VersionInfoDescription=Clos installer
DefaultDirName={autopf}\Clos
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 11
MinVersion=10.0.22000
DisableProgramGroupPage=yes
DisableDirPage=yes
DisableReadyPage=yes
DisableFinishedPage=yes
WizardStyle=modern dynamic
SetupIconFile=..\crates\app\icons\clos.ico
UninstallDisplayIcon={app}\clos.exe
UninstallDisplayName=Clos
Compression=lzma2/ultra64
SolidCompression=yes
; an update closes the app, and starts it at the end
CloseApplications=yes
RestartApplications=no

; the languages of the app that Inno Setup has (not Chinese): that of Windows,
; else English
ShowLanguageDialog=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "ko"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "pl"; MessagesFile: "compiler:Languages\Polish.isl"
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[Files]
Source: "{#App}\clos.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Clos"; Filename: "{app}\clos.exe"

[Registry]
; clos:// invite links open the app
Root: HKCU; Subkey: "Software\Classes\clos"; ValueType: string; ValueData: "URL:Clos"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\clos"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\clos\shell\open\command"; ValueType: string; ValueData: """{app}\clos.exe"" ""%1"""
; the choice to start with Windows, which the app writes
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Clos"; Flags: uninsdeletevalue dontcreatekey

[Run]
; not when an administrator deploys it quietly, but when the app updates itself
Filename: "{app}\clos.exe"; Flags: nowait; Check: Opens

[Code]
var
  Installed: Boolean;

function Updating: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|no}') = 'yes';
end;

function Opens: Boolean;
begin
  Result := Updating or not WizardSilent;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    Installed := True;
end;

{ an update that fails gives the user the app they had }
procedure DeinitializeSetup;
var
  Code: Integer;
begin
  if Updating and not Installed then
    Exec(ExpandConstant('{autopf}\Clos\clos.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;
