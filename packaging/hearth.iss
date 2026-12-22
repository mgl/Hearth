; Windows installer (Inno Setup 6), for the current user: no administrator
; rights. Run by scripts/package-desktop.sh:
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
WizardStyle=modern dynamic
SetupIconFile=..\crates\app\icons\hearth.ico
UninstallDisplayIcon={app}\hearth.exe
UninstallDisplayName=Hearth
Compression=lzma2/ultra64
SolidCompression=yes
; an update closes the app, and offers to start it at the end
CloseApplications=yes
RestartApplications=no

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
; the app updating itself: it quits, and comes back
Filename: "{app}\hearth.exe"; Flags: nowait; Check: Updating
Filename: "{app}\hearth.exe"; Description: "{cm:LaunchProgram,Hearth}"; Flags: nowait postinstall skipifsilent

[Code]
function Updating: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|no}') = 'yes';
end;
