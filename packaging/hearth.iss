; Windows installer (Inno Setup 6), for the current user: no administrator
; rights. One click installs and opens the app. Run by scripts/package-desktop.sh:
;   iscc /DVersion=X.Y.Z /DApp=<folder of hearth.exe> /O<out> /F<name> hearth.iss
; Quiet: hearth-<version>-windows-x86_64-setup.exe /VERYSILENT

[Setup]
; never change it: how Windows knows an update from another program
AppId={{49F7BF77-B15B-4E10-AD62-85886923F95E}
AppName=Hearth
AppVersion={#Version}
AppPublisher=Hearth
AppPublisherURL=https://github.com/mgl/hearth
AppSupportURL=https://github.com/mgl/hearth/issues
VersionInfoDescription=Hearth installer
DefaultDirName={autopf}\Hearth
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
SetupIconFile=..\crates\app\icons\hearth.ico
UninstallDisplayIcon={app}\hearth.exe
UninstallDisplayName=Hearth
Compression=lzma2/ultra64
SolidCompression=yes
; an update closes the app, and starts it at the end
CloseApplications=yes
RestartApplications=no

; the language of Windows, English if it is not here
ShowLanguageDialog=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ar"; MessagesFile: "compiler:Languages\Arabic.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "it"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "ko"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "nl"; MessagesFile: "compiler:Languages\Dutch.isl"
Name: "pl"; MessagesFile: "compiler:Languages\Polish.isl"
Name: "pt"; MessagesFile: "compiler:Languages\Portuguese.isl"
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "tr"; MessagesFile: "compiler:Languages\Turkish.isl"

[Files]
Source: "{#App}\hearth.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Hearth"; Filename: "{app}\hearth.exe"

[Registry]
; hearth:// invite links open the app
Root: HKCU; Subkey: "Software\Classes\hearth"; ValueType: string; ValueData: "URL:Hearth"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\hearth"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\hearth\shell\open\command"; ValueType: string; ValueData: """{app}\hearth.exe"" ""%1"""

[Run]
; not when an administrator deploys it quietly, but when the app updates itself
Filename: "{app}\hearth.exe"; Flags: nowait; Check: Opens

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
    Exec(ExpandConstant('{autopf}\Hearth\hearth.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;
