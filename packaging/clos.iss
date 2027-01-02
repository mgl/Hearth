; Windows installer (Inno Setup 6), for the current user: no administrator
; rights. One click installs and opens the app. Run by scripts/package-desktop.sh:
;   iscc /DVersion=X.Y.Z /DApp=<folder of clos.exe> /O<out> /F<name> clos.iss
; Quiet: clos-<version>-windows-x86_64-setup.exe /VERYSILENT
;
; To uninstall, from the settings of Windows: the uninstaller speaks of the
; backup first, then asks whether the profile stays (it does, unless the user
; says twice that it goes). Quiet, unins000.exe /VERYSILENT keeps the profile;
; /PROFILE=erase deletes it, /PROFILE=keep asks nothing either. The app does
; the same from its settings, and `clos.exe --uninstall=keep`.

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
; else English. This file starts with a byte order mark, which
; older Inno Setup 6 need to read the texts below as UTF-8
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

[CustomMessages]
en.BackupTitle=Do you have a backup of your profile?
en.BackupText=Your identity, contacts and messages are only on your devices. Without a backup and its passphrase, nobody can bring them back: not your relay, not the authors of Clos.%n%nClos can make a backup now, then finish uninstalling.
en.BackupOpen=Open Clos to back up
en.BackupSkip=Go on without a backup
en.ProfileTitle=Keep your profile on this computer?
en.ProfileText=If it stays, install Clos again and you are back where you left.%n%nIf you delete it, your identity, contacts, groups and messages go from this computer, on all your relays.
en.ProfileKeep=Keep my profile
en.ProfileErase=Delete my profile
en.SureTitle=Delete your profile for good?
en.SureText=Nobody can bring it back without a backup and its passphrase, or another of your devices.
en.SureKeep=Keep my profile
en.SureErase=Delete it for good
fr.BackupTitle=Avez-vous une sauvegarde de votre profil ?
fr.BackupText=Votre identité, vos contacts et vos messages ne sont que sur vos appareils. Sans sauvegarde et sa phrase secrète, personne ne peut vous les rendre : ni votre relais, ni les auteurs de Clos.%n%nClos peut faire une sauvegarde maintenant, puis terminer la désinstallation.
fr.BackupOpen=Ouvrir Clos pour sauvegarder
fr.BackupSkip=Continuer sans sauvegarde
fr.ProfileTitle=Garder votre profil sur cet ordinateur ?
fr.ProfileText=S’il reste, réinstallez Clos et vous retrouvez tout comme vous l’avez laissé.%n%nSi vous le supprimez, votre identité, vos contacts, vos groupes et vos messages disparaissent de cet ordinateur, sur tous vos relais.
fr.ProfileKeep=Garder mon profil
fr.ProfileErase=Supprimer mon profil
fr.SureTitle=Supprimer définitivement votre profil ?
fr.SureText=Personne ne peut vous le rendre sans une sauvegarde et sa phrase secrète, ou un autre de vos appareils.
fr.SureKeep=Garder mon profil
fr.SureErase=Supprimer définitivement
de.BackupTitle=Hast du eine Sicherung deines Profils?
de.BackupText=Deine Identität, deine Kontakte und deine Nachrichten liegen nur auf deinen Geräten. Ohne Sicherung und ihre Passphrase kann sie niemand zurückbringen: weder dein Relay noch die Autoren von Clos.%n%nClos kann jetzt eine Sicherung erstellen und die Deinstallation danach abschließen.
de.BackupOpen=Clos öffnen und sichern
de.BackupSkip=Ohne Sicherung fortfahren
de.ProfileTitle=Dein Profil auf diesem Computer behalten?
de.ProfileText=Wenn es bleibt, installierst du Clos erneut und findest alles so vor, wie du es verlassen hast.%n%nWenn du es löschst, verschwinden deine Identität, deine Kontakte, Gruppen und Nachrichten von diesem Computer, auf allen deinen Relays.
de.ProfileKeep=Mein Profil behalten
de.ProfileErase=Mein Profil löschen
de.SureTitle=Dein Profil endgültig löschen?
de.SureText=Ohne eine Sicherung und ihre Passphrase oder ein anderes deiner Geräte kann es niemand zurückbringen.
de.SureKeep=Mein Profil behalten
de.SureErase=Endgültig löschen
es.BackupTitle=¿Tienes una copia de seguridad de tu perfil?
es.BackupText=Tu identidad, tus contactos y tus mensajes solo están en tus dispositivos. Sin una copia de seguridad y su frase de contraseña, nadie puede devolvértelos: ni tu relay ni los autores de Clos.%n%nClos puede hacer una copia ahora y terminar después la desinstalación.
es.BackupOpen=Abrir Clos para hacer la copia
es.BackupSkip=Continuar sin copia
es.ProfileTitle=¿Conservar tu perfil en este ordenador?
es.ProfileText=Si se queda, vuelve a instalar Clos y lo encontrarás todo como lo dejaste.%n%nSi lo eliminas, tu identidad, tus contactos, tus grupos y tus mensajes desaparecen de este ordenador, en todos tus relays.
es.ProfileKeep=Conservar mi perfil
es.ProfileErase=Eliminar mi perfil
es.SureTitle=¿Eliminar tu perfil definitivamente?
es.SureText=Nadie puede devolvértelo sin una copia de seguridad y su frase de contraseña, u otro de tus dispositivos.
es.SureKeep=Conservar mi perfil
es.SureErase=Eliminar definitivamente
ptbr.BackupTitle=Você tem um backup do seu perfil?
ptbr.BackupText=Sua identidade, seus contatos e suas mensagens estão apenas nos seus dispositivos. Sem um backup e a frase secreta dele, ninguém pode trazê-los de volta: nem o seu relay, nem os autores do Clos.%n%nO Clos pode fazer um backup agora e depois concluir a desinstalação.
ptbr.BackupOpen=Abrir o Clos para fazer backup
ptbr.BackupSkip=Continuar sem backup
ptbr.ProfileTitle=Manter seu perfil neste computador?
ptbr.ProfileText=Se ele ficar, instale o Clos de novo e tudo estará como você deixou.%n%nSe você o excluir, sua identidade, seus contatos, grupos e mensagens saem deste computador, em todos os seus relays.
ptbr.ProfileKeep=Manter meu perfil
ptbr.ProfileErase=Excluir meu perfil
ptbr.SureTitle=Excluir seu perfil para sempre?
ptbr.SureText=Ninguém pode trazê-lo de volta sem um backup e a frase secreta dele, ou outro dos seus dispositivos.
ptbr.SureKeep=Manter meu perfil
ptbr.SureErase=Excluir para sempre
pl.BackupTitle=Czy masz kopię zapasową swojego profilu?
pl.BackupText=Twoja tożsamość, kontakty i wiadomości są tylko na twoich urządzeniach. Bez kopii zapasowej i jej hasła nikt ich nie przywróci: ani twój serwer pośredniczący, ani autorzy Clos.%n%nClos może teraz utworzyć kopię zapasową, a potem dokończyć odinstalowywanie.
pl.BackupOpen=Otwórz Clos i utwórz kopię
pl.BackupSkip=Kontynuuj bez kopii
pl.ProfileTitle=Zachować twój profil na tym komputerze?
pl.ProfileText=Jeśli zostanie, zainstaluj Clos ponownie, a wszystko będzie tak, jak było.%n%nJeśli go usuniesz, twoja tożsamość, kontakty, grupy i wiadomości znikną z tego komputera, na wszystkich twoich serwerach pośredniczących.
pl.ProfileKeep=Zachowaj mój profil
pl.ProfileErase=Usuń mój profil
pl.SureTitle=Usunąć twój profil na zawsze?
pl.SureText=Nikt go nie przywróci bez kopii zapasowej i jej hasła albo innego z twoich urządzeń.
pl.SureKeep=Zachowaj mój profil
pl.SureErase=Usuń na zawsze
ru.BackupTitle=У вас есть резервная копия профиля?
ru.BackupText=Ваша личность, контакты и сообщения хранятся только на ваших устройствах. Без резервной копии и её парольной фразы никто не сможет их вернуть: ни ваш ретранслятор, ни авторы Clos.%n%nClos может сделать резервную копию сейчас, а затем завершить удаление.
ru.BackupOpen=Открыть Clos и сделать копию
ru.BackupSkip=Продолжить без копии
ru.ProfileTitle=Оставить профиль на этом компьютере?
ru.ProfileText=Если он останется, установите Clos снова, и всё будет так, как вы оставили.%n%nЕсли вы его удалите, ваша личность, контакты, группы и сообщения исчезнут с этого компьютера на всех ваших ретрансляторах.
ru.ProfileKeep=Оставить мой профиль
ru.ProfileErase=Удалить мой профиль
ru.SureTitle=Удалить профиль навсегда?
ru.SureText=Никто не сможет его вернуть без резервной копии и её парольной фразы или другого вашего устройства.
ru.SureKeep=Оставить мой профиль
ru.SureErase=Удалить навсегда
ja.BackupTitle=プロフィールのバックアップはありますか？
ja.BackupText=あなたの ID、連絡先、メッセージは、あなたのデバイスにしかありません。バックアップとそのパスフレーズがなければ、リレーにも Clos の作者にも、誰にも元に戻せません。%n%nClos で今すぐバックアップを作成し、その後アンインストールを完了できます。
ja.BackupOpen=Clos を開いてバックアップ
ja.BackupSkip=バックアップなしで続ける
ja.ProfileTitle=このコンピューターにプロフィールを残しますか？
ja.ProfileText=残しておけば、Clos をもう一度インストールしたときに元のまま使えます。%n%n削除すると、すべてのリレーの ID、連絡先、グループ、メッセージがこのコンピューターから消えます。
ja.ProfileKeep=プロフィールを残す
ja.ProfileErase=プロフィールを削除
ja.SureTitle=プロフィールを完全に削除しますか？
ja.SureText=バックアップとそのパスフレーズ、または別の自分のデバイスがなければ、誰にも元に戻せません。
ja.SureKeep=プロフィールを残す
ja.SureErase=完全に削除
ko.BackupTitle=프로필 백업이 있나요?
ko.BackupText=내 신원, 연락처, 메시지는 내 기기에만 있습니다. 백업과 그 암호문이 없으면 릴레이도 Clos 개발자도, 누구도 되돌릴 수 없습니다.%n%nClos에서 지금 백업을 만든 다음 제거를 마칠 수 있습니다.
ko.BackupOpen=Clos를 열어 백업하기
ko.BackupSkip=백업 없이 계속
ko.ProfileTitle=이 컴퓨터에 프로필을 남겨 둘까요?
ko.ProfileText=남겨 두면 Clos를 다시 설치했을 때 그대로 이어서 쓸 수 있습니다.%n%n삭제하면 모든 릴레이의 신원, 연락처, 그룹, 메시지가 이 컴퓨터에서 사라집니다.
ko.ProfileKeep=내 프로필 유지
ko.ProfileErase=내 프로필 삭제
ko.SureTitle=프로필을 완전히 삭제할까요?
ko.SureText=백업과 그 암호문 또는 내 다른 기기가 없으면 누구도 되돌릴 수 없습니다.
ko.SureKeep=내 프로필 유지
ko.SureErase=완전히 삭제

[UninstallDelete]
; what an update leaves beside the app while it is on trial
Type: files; Name: "{app}\clos.previous"
Type: files; Name: "{app}\clos.update"
Type: dirifempty; Name: "{app}"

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
  { the uninstaller deletes the profile too }
  EraseProfile: Boolean;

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

{ ---- Uninstalling ---- }

{ The value of /NAME=value on the command line, or nothing. }
function Given(const Name: String): String;
var
  I: Integer;
  Start: String;
begin
  Result := '';
  Start := '/' + Name + '=';
  for I := 1 to ParamCount do
    if CompareText(Copy(ParamStr(I), 1, Length(Start)), Start) = 0 then
      Result := Copy(ParamStr(I), Length(Start) + 1, Length(ParamStr(I)));
end;

{ No line below may start with a bracket: it would be read as a section.
  The questions are asked before anything else. Once answered, the uninstaller
  starts again with the answer, and without its own "are you sure". }
function Ask(const Title, Text: String; const Typ: TMsgBoxType; const Buttons: Cardinal;
  const First, Second: String): Integer;
var
  Labels: TArrayOfString;
begin
  SetArrayLength(Labels, 2);
  Labels[0] := CustomMessage(First);
  Labels[1] := CustomMessage(Second);
  Result := TaskDialogMsgBox(CustomMessage(Title), CustomMessage(Text), Typ, Buttons, Labels, 0);
end;

function InitializeUninstall: Boolean;
var
  Profile, Answer: String;
  Code, Chosen: Integer;
begin
  Result := True;
  Profile := Given('PROFILE');
  EraseProfile := CompareText(Profile, 'erase') = 0;
  { the app asked already, or nobody is there to answer: the profile stays }
  if (Profile <> '') or UninstallSilent then
    Exit;
  Result := False;
  Chosen := Ask('BackupTitle', 'BackupText', mbConfirmation, MB_YESNOCANCEL, 'BackupOpen', 'BackupSkip');
  if Chosen = IDCANCEL then
    Exit;
  { Clos asks the rest, with the profile open; if it does not start, we do }
  if Chosen = IDYES then
    if Exec(ExpandConstant('{app}\clos.exe'), '--uninstall', '', SW_SHOWNORMAL, ewNoWait, Code) then
      Exit;
  Answer := 'keep';
  Chosen := Ask('ProfileTitle', 'ProfileText', mbConfirmation, MB_YESNOCANCEL, 'ProfileKeep', 'ProfileErase');
  if Chosen = IDCANCEL then
    Exit;
  { the first button, which Enter presses, keeps it }
  if Chosen = IDNO then
    if Ask('SureTitle', 'SureText', mbError, MB_YESNO, 'SureKeep', 'SureErase') = IDNO then
      Answer := 'erase';
  Exec(ExpandConstant('{uninstallexe}'), '/SILENT /NORESTART /PROFILE=' + Answer, '',
    SW_SHOWNORMAL, ewNoWait, Code);
end;

{ The app saves and quits, also when it has no window; one that does not is
  stopped, as its program cannot be deleted while it runs. }
procedure CloseTheApp;
var
  App: String;
  I, Code: Integer;
begin
  App := ExpandConstant('{app}\clos.exe');
  if not FileExists(App) then
    Exit;
  Exec(App, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
  for I := 1 to 40 do
  begin
    if DeleteFile(App) or not FileExists(App) then
      Exit;
    Sleep(250);
  end;
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM clos.exe', '', SW_HIDE,
    ewWaitUntilTerminated, Code);
  Sleep(500);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if CurUninstallStep = usUninstall then
    CloseTheApp;
  if CurUninstallStep = usPostUninstall then
  begin
    { what is not the profile goes in any case: updates and logs }
    Data := ExpandConstant('{localappdata}\clos');
    if EraseProfile then
      DelTree(Data, True, True, True)
    else
    begin
      DelTree(Data + '\updates', True, True, True);
      DelTree(Data + '\logs', True, True, True);
      DelTree(Data + '\unpacked', True, True, True);
      DeleteFile(Data + '\instance');
    end;
    { where Windows notes that the user turned the start with Windows off }
    RegDeleteValue(HKEY_CURRENT_USER,
      'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'Clos');
  end;
end;
