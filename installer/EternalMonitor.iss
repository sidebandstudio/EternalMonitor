; EternalMonitor host installer (Inno Setup 6)
; Builds a single EternalMonitor-Setup.exe that installs the host app, the FFmpeg
; runtime, and (optionally) bundles + installs the Virtual Display Driver so the iPad
; can act as an extended display with no manual driver steps.
;
; Do not compile this directly — run scripts\build-installer.ps1, which stages the
; files and passes the required /D defines below:
;   StagingDir  : absolute path to the staged payload (app exe, DLLs, docs, driver\)
;   AppVersion  : version string, e.g. 0.1.1
;   IncludeDriver (optional, defined only when a driver setup .exe was staged)
;   Sign        (optional, defined with the "eternal" sign tool, /Seternal=<command>)

#ifndef StagingDir
  #error "StagingDir is not defined — run scripts\build-installer.ps1 instead of compiling the .iss directly."
#endif
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

; The camera for the programs on this PC (camera\ in the source). Windows' camera
; service holds the DLL for up to a minute after its last use, so a new version
; gets a new name, from its contents, and never has to replace one in use. On an
; ARM PC the service can't load it.
#define CameraSource StagingDir + "\camera\EternalMonitor-camera.dll"
#define CameraDll "EternalMonitor-camera-" + Copy(GetSHA256OfFile(CameraSource), 1, 12) + ".dll"
#define CameraClass "SOFTWARE\Classes\CLSID\{2F1D86A4-93C5-4B0E-8F27-C46A5E0B7D13}"

; Setup and Uninstall must also work when Windows PowerShell is missing from PATH.
#define WindowsPowerShell "{sys}\WindowsPowerShell\v1.0\powershell.exe"

[Setup]
; Native Windows Ink pen injection requires the Windows 10 1809 APIs.
MinVersion=10.0.17763
AppId={{B7E6F2C4-3A91-4E0D-9C2A-ETERNALMONITOR}}
AppName=EternalMonitor
AppVersion={#AppVersion}
AppVerName=EternalMonitor {#AppVersion}
AppPublisher=Sideband Studio
AppPublisherURL=https://github.com/sidebandstudio/EternalMonitor
AppSupportURL=https://github.com/sidebandstudio/EternalMonitor
AppUpdatesURL=https://github.com/sidebandstudio/EternalMonitor/releases
AppContact=hello@sideband.studio
DefaultDirName={autopf}\EternalMonitor
DefaultGroupName=EternalMonitor
DisableProgramGroupPage=yes
DisableDirPage=yes
; The window has one page (window.iss): nothing to choose, nothing to confirm twice.
DisableWelcomePage=no
DisableReadyPage=yes
; Driver installation requires elevation — request it once for the whole run.
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#StagingDir}\..\out
OutputBaseFilename=EternalMonitor-Setup
; PrepareToInstall closes applications and checks the files before copying.
; Older updaters pass /CLOSEAPPLICATIONS, so also exclude every file from
; Inno's own shutdown. It aborts a silent update on a single refusal.
CloseApplications=no
CloseApplicationsFilterExcludes=*
Compression=lzma2/max
SolidCompression=yes
; --- Branding (see docs/design.md) --------------------------------------------
; window.iss draws Setup's window. This is for the uninstaller and for the boxes
; both can show. Windows' high contrast switches it off.
WizardStyle=modern dark hidebevels
WizardBackColor=#0a0a0b
WizardImageFile=
WizardSmallImageFile=
SetupIconFile=..\host\assets\icon.ico
UninstallDisplayName=EternalMonitor
UninstallDisplayIcon={app}\EternalMonitor-host.exe
SetupLogging=yes
; Setup starts in Windows' language, not the one an earlier install used. Its
; window has the others in a corner.
ShowLanguageDialog=no
LanguageDetectionMethod=uilanguage
UsePreviousLanguage=no
#ifdef Sign
; Authenticode-signs Setup, the uninstaller it writes and the [Files] entries
; flagged "sign" (see docs/windows-signing.md).
SignTool=eternal
#endif

[Languages]
; The app's eleven languages (i18n/glossary.md). Official translations come
; with Inno Setup; Chinese Simplified and Hindi are the unofficial ones from
; jrsoftware/issrc, kept in languages\ (see its README.txt).
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "arabic"; MessagesFile: "compiler:Languages\Arabic.isl"
Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"
Name: "hindi"; MessagesFile: "languages\Hindi.islu"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"

[CustomMessages]
; The uninstaller's questions. AppLanguageCode is the app's code for each
; language (see i18n::Lang).
AppLanguageCode_english=en
english.RemoveSettings=Also delete your settings and paired devices? If you reinstall EternalMonitor, you'll need to pair your devices again.
english.StillOpen=Restart your PC, then uninstall again: EternalMonitor is still open, so nothing was removed.
english.SettingsStayed=EternalMonitor will be removed, but not all of your settings could be deleted.
AppLanguageCode_spanish=es
spanish.RemoveSettings=¿Eliminar también tus ajustes y los dispositivos vinculados? Si vuelves a instalar EternalMonitor, tendrás que vincular tus dispositivos otra vez.
spanish.StillOpen=Reinicia el PC y vuelve a desinstalar: EternalMonitor sigue abierto, así que no se ha eliminado nada.
spanish.SettingsStayed=EternalMonitor se eliminará, pero no se han podido borrar todos tus ajustes.
AppLanguageCode_arabic=ar
arabic.RemoveSettings=هل تريد أيضًا حذف إعداداتك والأجهزة المقترنة؟ إذا ثبّتَّ EternalMonitor مرة أخرى، فسيكون عليك إقران أجهزتك من جديد.
arabic.StillOpen=أعد تشغيل الكمبيوتر، ثم أعد إزالة التثبيت: ما زال EternalMonitor مفتوحًا، لذلك لم تتم إزالة أي شيء.
arabic.SettingsStayed=ستتم إزالة EternalMonitor، لكن تعذّر حذف جميع إعداداتك.
AppLanguageCode_chinesesimplified=zh-Hans
chinesesimplified.RemoveSettings=是否同时删除你的设置和已配对的设备？如果以后重新安装 EternalMonitor，你需要重新配对设备。
chinesesimplified.StillOpen=请重启电脑，然后再次卸载：EternalMonitor 仍然开着，所以没有删除任何内容。
chinesesimplified.SettingsStayed=EternalMonitor 将被移除，但未能删除你的全部设置。
AppLanguageCode_hindi=hi
hindi.RemoveSettings=क्या आपकी सेटिंग्स और पेयर किए गए डिवाइस भी मिटाने हैं? EternalMonitor दोबारा इंस्टॉल करने पर आपको अपने डिवाइस फिर से पेयर करने होंगे।
hindi.StillOpen=अपना PC रीस्टार्ट करें, फिर दोबारा अनइंस्टॉल करें: EternalMonitor अब भी खुला है, इसलिए कुछ भी नहीं हटाया गया।
hindi.SettingsStayed=EternalMonitor हटा दिया जाएगा, लेकिन आपकी सभी सेटिंग्स नहीं मिटाई जा सकीं।
AppLanguageCode_russian=ru
russian.RemoveSettings=Удалить также ваши настройки и сопряжённые устройства? Если вы снова установите EternalMonitor, придётся заново выполнить сопряжение устройств.
russian.StillOpen=Перезагрузите ПК и удалите программу снова: EternalMonitor всё ещё открыт, поэтому ничего не удалено.
russian.SettingsStayed=EternalMonitor будет удалён, но удалить все ваши настройки не получилось.
AppLanguageCode_japanese=ja
japanese.RemoveSettings=設定とペアリング済みのデバイスも削除しますか？EternalMonitorをもう一度インストールすると、デバイスのペアリングをやり直す必要があります。
japanese.StillOpen=PCを再起動してから、もう一度アンインストールしてください。EternalMonitorがまだ開いているため、何も削除されていません。
japanese.SettingsStayed=EternalMonitorは削除されますが、一部の設定を削除できませんでした。
AppLanguageCode_brazilianportuguese=pt-BR
brazilianportuguese.RemoveSettings=Apagar também suas configurações e os dispositivos pareados? Se você instalar o EternalMonitor de novo, terá que parear seus dispositivos outra vez.
brazilianportuguese.StillOpen=Reinicie o PC e desinstale de novo: o EternalMonitor ainda está aberto, então nada foi removido.
brazilianportuguese.SettingsStayed=O EternalMonitor será removido, mas não foi possível apagar todas as suas configurações.
AppLanguageCode_french=fr
french.RemoveSettings=Supprimer aussi vos paramètres et les appareils jumelés ? Si vous réinstallez EternalMonitor, vous devrez jumeler à nouveau vos appareils.
french.StillOpen=Redémarrez votre PC, puis désinstallez à nouveau : EternalMonitor est encore ouvert, donc rien n'a été supprimé.
french.SettingsStayed=EternalMonitor va être supprimé, mais certains de vos paramètres n'ont pas pu être effacés.
AppLanguageCode_german=de
german.RemoveSettings=Auch deine Einstellungen und gekoppelten Geräte löschen? Wenn du EternalMonitor wieder installierst, musst du deine Geräte neu koppeln.
german.StillOpen=Starte deinen PC neu und deinstalliere dann noch einmal: EternalMonitor ist noch offen, deshalb wurde nichts entfernt.
german.SettingsStayed=EternalMonitor wird entfernt, aber nicht alle deine Einstellungen konnten gelöscht werden.
AppLanguageCode_korean=ko
korean.RemoveSettings=설정과 페어링된 기기도 삭제할까요? EternalMonitor를 다시 설치하면 기기를 다시 페어링해야 합니다.
korean.StillOpen=PC를 다시 시작한 다음 다시 제거하세요. EternalMonitor가 아직 열려 있어 아무것도 제거하지 않았습니다.
korean.SettingsStayed=EternalMonitor는 제거되지만 일부 설정을 삭제하지 못했습니다.

[Tasks]
; The checkbox is on Setup's page (window.iss).
Name: "desktopicon"; Description: "{cm:Shortcut_english}"
; Autostart is handled inside the app (Settings -> "Open when Windows starts",
; which writes HKCU\Run for the signed-in user) — no installer task needed.

[Files]
; Only for Setup's window (window.iss), none of it is installed. They come
; first: Setup unpacks everything before a file to get at it.
Source: "assets\logo.png";                       Flags: dontcopy
#ifdef IncludeDriver
; An older host can leave a task running after the host itself has exited.
Source: "scripts\vdd-tasks-setup.ps1"; DestName: "vdd-stop.ps1"; Flags: dontcopy
#endif
Source: "..\host\assets\icon_256.png";           Flags: dontcopy
Source: "..\host\assets\fonts\Geist-Medium.ttf";   Flags: dontcopy
Source: "..\host\assets\fonts\Geist-SemiBold.ttf"; Flags: dontcopy
; "sign" covers our own programs and the DLL. Inno ignores it when SignTool isn't set.
; Third-party files ship exactly as their publishers built them.
Source: "{#StagingDir}\EternalMonitor-host.exe"; DestDir: "{app}"; Flags: ignoreversion sign
; In-app updates run a copy of this helper from the user's update folder.
Source: "{#StagingDir}\EternalMonitor-updater.exe"; DestDir: "{app}"; Flags: ignoreversion sign
Source: "{#StagingDir}\*.dll";                   DestDir: "{app}"; Flags: ignoreversion
Source: "{#CameraSource}"; DestDir: "{app}"; DestName: "{#CameraDll}"; Flags: onlyifdoesntexist sign; Check: IsWindows11 and not IsArm64
Source: "{#StagingDir}\ffmpeg.exe";              DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#StagingDir}\LICENSE";                 DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#StagingDir}\Geist-OFL.txt";           DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\Noto-OFL.txt";            DestDir: "{app}"; Flags: ignoreversion
; Windows reads it to install an app from the Microsoft Store for the user.
Source: "{#StagingDir}\Microsoft.Management.Deployment.winmd"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\winget-LICENSE.txt";      DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\FFmpeg-LICENSE.txt";      DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
; For the uninstaller only.
Source: "scripts\clean-up.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion
#ifdef IncludeDriver
; Third-party Virtual Display Driver setup, bundled so the tester never touches GitHub.
Source: "{#StagingDir}\driver\*"; DestDir: "{app}\driver"; Flags: ignoreversion recursesubdirs
; Fixed display actions and their PowerShell fallback.
Source: "{#StagingDir}\EternalMonitor-vdd.exe"; DestDir: "{app}"; Flags: ignoreversion sign; Check: InOwnFolder
Source: "scripts\vdd-tasks-setup.ps1";  DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "scripts\vdd-tasks-remove.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "scripts\vdd-driver-remove.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "scripts\vdd-driver-verify.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "scripts\vdd-driver-repair.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "scripts\vdd-toggle.ps1";       DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "scripts\display-guard.ps1";    DestDir: "{app}\scripts"; Flags: ignoreversion
#endif

[Registry]
; Only registers the DLL. The app makes the camera, for its user.
Root: HKLM64; Subkey: "{#StringChange(CameraClass, "{", "{{")}"; Flags: uninsdeletekey; Check: IsWindows11 and not IsArm64
Root: HKLM64; Subkey: "{#StringChange(CameraClass, "{", "{{")}\InprocServer32"; ValueType: string; ValueName: ""; ValueData: "{app}\{#CameraDll}"; Check: IsWindows11 and not IsArm64
Root: HKLM64; Subkey: "{#StringChange(CameraClass, "{", "{{")}\InprocServer32"; ValueType: string; ValueName: "ThreadingModel"; ValueData: "Both"; Check: IsWindows11 and not IsArm64

[Icons]
Name: "{group}\EternalMonitor";            Filename: "{app}\EternalMonitor-host.exe"
Name: "{group}\Uninstall EternalMonitor";  Filename: "{uninstallexe}"
Name: "{autodesktop}\EternalMonitor";      Filename: "{app}\EternalMonitor-host.exe"; Tasks: desktopicon

[Run]
; StatusMsg names the step for Setup's page (NextFrame in window.iss).
; Replace only this product's named rules so upgrades remain idempotent. The host
; listens only on UDP; the TCP rule older versions added is removed and not re-added.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""EternalMonitor Host UDP"""; Flags: runhidden waituntilterminated; BeforeInstall: FilesAreThere
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""EternalMonitor Host TCP"""; Flags: runhidden waituntilterminated
; Every other inbound rule for the host goes too. Windows adds Block rules for it when its
; "allow access" prompt is dismissed, and a Block rule beats the Allow rule below: iPads then
; get no answer. Running Setup again is the fix the PC and the iPad offer for that.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=all dir=in program=""{app}\EternalMonitor-host.exe"""; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""EternalMonitor Host UDP"" dir=in action=allow program=""{app}\EternalMonitor-host.exe"" protocol=UDP profile=domain,private,public enable=yes"; Flags: runhidden waituntilterminated
#ifdef IncludeDriver
; Save the screens before the driver steps: starting the virtual display can leave a PC with no
; screen at all. The check after them puts the saved screens back only then. Both always exit 0.
Filename: "{#WindowsPowerShell}"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\display-guard.ps1"" -Action save -Path ""{tmp}\display-layout.json"""; Flags: runhidden waituntilterminated logoutput
; The vendor setup prompts to uninstall an existing installation even with silent
; switches. Preserve an existing driver and install only when it is absent.
; Devices without a driver go first, so the vendor setup binds its package only to the one it adds.
Filename: "{app}\driver\vdd-setup-x64.exe"; Parameters: "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART"; StatusMsg: "driver"; Flags: waituntilterminated; BeforeInstall: RemoveDriverlessVddDevices; Check: NeedsVddInstall; AfterInstall: RecordVddOwnership
; Register the enable/disable scheduled tasks and leave the virtual display OFF by default —
; EternalMonitor turns it on only while streaming to it, so there's no phantom monitor.
; A preserved driver whose device was removed or broke is repaired first.
; Even after a driver failure, replace the task definitions for future runs.
Filename: "{#WindowsPowerShell}"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\vdd-tasks-setup.ps1"" -ResultMarker ""{tmp}\vdd-tasks-verified"""; StatusMsg: "display"; Flags: runhidden waituntilterminated logoutput; BeforeInstall: PrepareVddTasks; AfterInstall: FinishVddTasks
; Check the screens after the display steps, including after a failure.
Filename: "{#WindowsPowerShell}"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\display-guard.ps1"" -Action check -Path ""{tmp}\display-layout.json"""; Flags: runhidden waituntilterminated logoutput
#endif
; Setup's page opens the app at the end (OpenApp in window.iss).

[UninstallRun]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""EternalMonitor Host UDP"""; Flags: runhidden waituntilterminated; RunOnceId: "EternalMonitorFirewallUDP"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""EternalMonitor Host TCP"""; Flags: runhidden waituntilterminated; RunOnceId: "EternalMonitorFirewallTCP"
; And the rules Windows made for the app, as Setup does.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=all dir=in program=""{app}\EternalMonitor-host.exe"""; Flags: runhidden waituntilterminated; RunOnceId: "EternalMonitorFirewallApp"
#ifdef IncludeDriver
; As in Setup: a PC that loses every real screen while the display goes gets them back.
Filename: "{#WindowsPowerShell}"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\display-guard.ps1"" -Action save -Path ""{app}\scripts\display-layout.json"""; Flags: runhidden waituntilterminated; RunOnceId: "DisplayGuardSave"
; Remove the scheduled tasks and disable the device before removing an owned driver.
Filename: "{#WindowsPowerShell}"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\vdd-tasks-remove.ps1"""; Flags: runhidden; RunOnceId: "VddTasksRemove"
; Always record this entry to supersede older VddUninstall commands on upgrade.
; A Check that returns false at install time leaves the old command in place.
; The helper checks ownership when the uninstaller actually runs.
Filename: "{#WindowsPowerShell}"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\vdd-driver-remove.ps1"""; Flags: runhidden waituntilterminated; RunOnceId: "VddUninstall"
Filename: "{#WindowsPowerShell}"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\display-guard.ps1"" -Action check -Path ""{app}\scripts\display-layout.json"""; Flags: runhidden waituntilterminated; RunOnceId: "DisplayGuardCheck"
#endif

[InstallDelete]
; The program's name while it is uninstalled, from an uninstall that was ended halfway.
Type: files; Name: "{app}\EternalMonitor-uninstall.exe"
; Older versions had text files to read. The app itself shows the way now.
Type: files; Name: "{group}\Quickstart (read me).lnk"
Type: files; Name: "{app}\QUICKSTART.txt"
Type: files; Name: "{app}\README.md"

[UninstallDelete]
Type: files; Name: "{app}\EternalMonitor-uninstall.exe"
Type: files; Name: "{app}\language.txt"
; What a Setup that was ended halfway had not renamed yet. In a folder somebody
; chose, another program's Setup can have left them.
Type: files; Name: "{app}\is-*.tmp"; Check: InOwnFolder
#ifdef IncludeDriver
Type: files; Name: "{app}\driver\is-*.tmp"; Check: InOwnFolder
Type: files; Name: "{app}\scripts\is-*.tmp"; Check: InOwnFolder
Type: files; Name: "{app}\scripts\display-layout.json"
Type: files; Name: "{app}\driver\installed-by-eternalmonitor.txt"
Type: dirifempty; Name: "{app}\driver"
#endif
; Setup leaves folders alone that were there before it, say after it was ended halfway.
Type: dirifempty; Name: "{app}\scripts"
Type: dirifempty; Name: "{app}"

; Setup's words and its window.
#include "texts.iss"
#include "window.iss"

[Code]
var
  InstallBegan: Boolean;
  VddInstallFailed: Boolean;
  VddTasksFailed: Boolean;
#ifdef IncludeDriver
  VddFailedBeforeTasks: Boolean;
#endif

{ Inno Setup's own exit codes are 1 to 8 (1: Setup failed to initialize).
  The update helper reports these codes to the relaunched app. }
function GetCustomSetupExitCode: Integer;
begin
  Result := 0;
  if VddInstallFailed then
    Result := 20
  else if VddTasksFailed and WizardSilent then
    Result := 21;
end;

{ Setup asks for no folder, but its command line takes one. }
function InOwnFolder: Boolean;
begin
  Result := CompareText(ExpandConstant('{app}'), ExpandConstant('{#SetupSetting("DefaultDirName")}')) = 0;
end;

const
  FirstWindows11Build = 22000;

function IsWindows11: Boolean;
var
  Windows: TWindowsVersion;
begin
  GetWindowsVersionEx(Windows);
  Result := Windows.Build >= FirstWindows11Build;
end;

{ Removes every camera DLL but the registered one. The camera service may still
  hold one: Windows moves it, and deletes it when the PC next starts. }
procedure RemoveCameraFiles;
var
  Found: TFindRec;
  Current, Path, Aside: String;
begin
  if RegQueryStringValue(HKLM64, '{#CameraClass}\InprocServer32', '', Current) then
    Current := ExtractFileName(Current);
  if not FindFirst(ExpandConstant('{app}\EternalMonitor-camera-*.dll'), Found) then
    Exit;
  try
    repeat
      Path := ExpandConstant('{app}\') + Found.Name;
      if (CompareText(Found.Name, Current) <> 0) and not DeleteFile(Path) then begin
        Aside := GenerateUniqueName(ExpandConstant('{win}\Temp'), '.dll');
        if RenameFile(Path, Aside) then
          RestartReplace(Aside, '')
        else
          Log('Could not remove ' + Path);
      end;
    until not FindNext(Found);
  finally
    FindClose(Found);
  end;
end;

const
  { Where Windows lists every camera of the PC, also one that isn't there now. }
  CameraList = 'SYSTEM\CurrentControlSet\Control\DeviceClasses\{E5323777-F976-4F5B-9B55-B94699C46E44}';
  { How the name of a camera begins that a program made. }
  MadeByProgram = 'SWD\VCAMDEVAPI\';

{ The camera of everybody who used it on this PC. Each belongs to the person who
  made it, and the app took away only that of the person at the screen
  (host\src\clean_up.rs): the others' would stay in their programs' lists and
  show nothing. Windows notes with each camera whose class it runs. }
procedure RemoveCameraOfEverybody;
var
  Cameras, Parts: TArrayOfString;
  Camera, Runs, Device: String;
  I, J, ExitCode: Integer;
begin
  if not RegGetSubkeyNames(HKLM64, CameraList, Cameras) then
    Exit;
  for I := 0 to GetArrayLength(Cameras) - 1 do begin
    Camera := CameraList + '\' + Cameras[I];
    if not RegQueryStringValue(HKLM64, Camera, 'DeviceInstance', Device) or
        (Pos(MadeByProgram, Uppercase(Device)) <> 1) or not RegGetSubkeyNames(HKLM64, Camera, Parts) then
      Continue;
    for J := 0 to GetArrayLength(Parts) - 1 do
      if RegQueryStringValue(HKLM64, Camera + '\' + Parts[J] + '\Device Parameters',
          'CustomCaptureSourceClsid', Runs) and
          (CompareText(Runs, ExtractFileName('{#CameraClass}')) = 0) then begin
        if not Exec(ExpandConstant('{sysnative}\pnputil.exe'), '/remove-device "' + Device + '"', '',
            SW_HIDE, ewWaitUntilTerminated, ExitCode) then
          ExitCode := -1;
        Log('Removed the camera ' + Device + ' with code ' + IntToStr(ExitCode));
        Break;
      end;
  end;
end;

{ What Windows needs for the camera, and the camera itself. }
procedure RemoveCamera;
begin
  if not RegKeyExists(HKLM64, '{#CameraClass}') then
    Exit;
  RemoveCameraOfEverybody;
  RegDeleteKeyIncludingSubkeys(HKLM64, '{#CameraClass}');
  RemoveCameraFiles;
end;

const
  GpuPreferencesKey = 'Software\Microsoft\DirectX\UserGpuPreferences';

#ifdef IncludeDriver
procedure StopPreviousDisplayTasks;
var
  ExitCode: Integer;
begin
  if not FileExists(ExpandConstant('{app}\scripts\vdd-toggle.ps1')) then
    Exit;
  try
    ExtractTemporaryFile('vdd-stop.ps1');
    if not ExecAndLogOutput(ExpandConstant('{#WindowsPowerShell}'),
        '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' +
        ExpandConstant('{tmp}\vdd-stop.ps1') + '" -StopOnly', '',
        SW_HIDE, ewWaitUntilTerminated, ExitCode, nil) or (ExitCode <> 0) then
      Log('Could not confirm the previous display tasks stopped. Registration will retry.');
  except
    Log('Could not stop the previous display tasks: ' + GetExceptionMessage);
  end;
end;
#endif

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssInstall then begin
    InstallBegan := True;
    BeginFiles;
#ifdef IncludeDriver
    StopPreviousDisplayTasks;
#endif
  end;
  // The app shows the language picked here until one is picked in the app
  // (i18n::installer_language). Setup runs elevated, so it writes next to
  // the exe and never the user's settings. A silent run, such as an in-app
  // update, asked nothing and keeps the earlier choice.
  if (CurStep = ssPostInstall) and not WizardSilent then
    if not SaveStringToFile(ExpandConstant('{app}\language.txt'),
        AppLanguageCode, False) then
      Log('Could not save the language choice');
  if CurStep = ssPostInstall then
    Tell(UpdateStep, StepDone);
end;

{ Also after an install that failed and was taken back. window.iss ends its own
  part of Setup in a second one. }
<event('DeinitializeSetup')>
procedure RemoveOldCamera;
begin
  if not InstallBegan then
    Exit;
  RemoveCameraFiles;
  { Only when nothing else is in it. }
  RemoveDir(ExpandConstant('{app}'));
end;

{ Windows' Restart Manager, which also closes the app for an update. }
function RmStartSession(var Session: DWORD; Flags: DWORD; Key: String): DWORD;
  external 'RmStartSession@rstrtmgr.dll stdcall';
function RmRegisterResources(Session: DWORD; Files: UINT; var FileName: String;
  Apps: UINT; AppList: DWORD; Services: UINT; ServiceList: DWORD): DWORD;
  external 'RmRegisterResources@rstrtmgr.dll stdcall';
function RmShutdown(Session, Flags, Progress: DWORD): DWORD;
  external 'RmShutdown@rstrtmgr.dll stdcall';
function RmEndSession(Session: DWORD): DWORD;
  external 'RmEndSession@rstrtmgr.dll stdcall';

const
  StartupKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RmForceShutdown = 1;
  RmSessionKeyLength = 32;
  { How long Windows may take to let go of the app's file once it ended. }
  LetGoTries = 20;
  LetGoStep = 250;
  { After so many steps Windows is asked again to close it. }
  AskAgain = 4;
  { The program's name while it is uninstalled (host\src\clean_up.rs knows it, too). }
  RenamedApp = 'EternalMonitor-uninstall.exe';
  { The clean-up script says this when only something small stayed. PowerShell
    itself never does: it says 1 for a script that it can't run. }
  SomethingStayed = 3;

var
  { The person wants their settings and paired devices gone, too. }
  RemoveSettings: Boolean;

{ The app is asked to close, which ends the stream and turns the second screen
  off. Windows ends it by force when it doesn't answer. }
procedure CloseApp(FileName: String);
var
  Session, Error: DWORD;
begin
  Error := RmStartSession(Session, 0, StringOfChar(' ', RmSessionKeyLength + 1));
  if Error = 0 then begin
    Error := RmRegisterResources(Session, 1, FileName, 0, 0, 0, 0);
    if Error = 0 then
      Error := RmShutdown(Session, RmForceShutdown, 0);
    RmEndSession(Session);
  end;
  if Error <> 0 then
    Log('EternalMonitor could not be closed: ' + SysErrorMessage(Error));
end;

{ Check exactly the files staged for this build, never somebody else's files
  in the same folder. Camera DLLs have a separate folder in staging and a
  new name for each version. Never ask Windows to stop the camera service. }
procedure ReplacementFiles(Files: TStringList);
begin
#define Search
#define More
#define Folder ""
#define Mask StagingDir + "\*"
#sub AddFile
  Files.Add('{#StringChange(Folder + FindGetFileName(Search), "'", "''")}');
#endsub
#sub AddFolder
  #for {Search = More = FindFirst(Mask, 0); More; More = FindNext(Search)} AddFile
  #if Search
    #expr FindClose(Search)
  #endif
#endsub
#expr AddFolder
#ifdef IncludeDriver
#expr Folder = "driver\"
#expr Mask = StagingDir + "\driver\*"
#expr AddFolder
#expr Mask = SourcePath + "\scripts\*.ps1"
#else
  { A build without the driver only ships the uninstaller's clean-up script. }
#expr Mask = SourcePath + "\scripts\clean-*.ps1"
#endif
#expr Folder = "scripts\"
#expr AddFolder
end;

function OpenForReplacement(Path: String; Access, Share, Security, Creation,
  Flags, Template: DWORD): THandle;
  external 'CreateFileW@kernel32.dll stdcall setuponly';
function ReleaseFile(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall setuponly';

const
  DeleteAccess = $10000;
  WriteData = 2;
  AppendData = 4;
  ShareAll = 7;
  OpenExisting = 3;
  SharingViolation = 32;
  RmNoShutdown = 2;

function OpenError(const Path: String; Access: DWORD): Integer;
var
  Handle: THandle;
begin
  Result := 0;
  Handle := OpenForReplacement(Path, Access, ShareAll, 0, OpenExisting, 0, 0);
  if Handle = THandle(-1) then begin
    Result := DLLGetLastError;
    if (Result = 2) or (Result = 3) then
      Result := 0;
  end else
    ReleaseFile(Handle);
end;

{ Inno deletes the old file, then moves the new one into place. A running
  image allows a delete handle but prevents deletion. It blocks writing
  existing data while still allowing append access. A reader sharing just
  read and delete blocks both kinds of write and permits replacement.
  None of these opens changes the file. }
function ReplacementError(const Path: String; Image: Boolean): Integer;
begin
  Result := OpenError(Path, DeleteAccess);
  if (Result = 0) and Image and (OpenError(Path, WriteData) = SharingViolation) and
      (OpenError(Path, AppendData) = 0) then
    Result := SharingViolation;
end;

{ RM_PROCESS_INFO. The fixed buffers include the terminating wide NUL.
  Only the local Setup log gets names or process numbers. }
type
  TRmProcess = record
    Pid, StartedLow, StartedHigh: DWORD;
    Name: array[0..255] of Word;
    Service: array[0..63] of Word;
    AppType, Status, SessionId, Restartable: DWORD;
  end;
  TRmList = array[0..31] of TRmProcess;

function RmGetList(Session: DWORD; var Needed, Count: UINT; var List: TRmList;
  var RebootReasons: DWORD): DWORD;
  external 'RmGetList@rstrtmgr.dll stdcall setuponly';
function RmAddFilter(Session: DWORD; ModuleName, Application: THandle;
  Service: String; Action: DWORD): DWORD;
  external 'RmAddFilter@rstrtmgr.dll stdcall setuponly';
function OpenProcess(Access: DWORD; Inherit: Boolean; Pid: DWORD): THandle;
  external 'OpenProcess@kernel32.dll stdcall setuponly';
function ProcessPath(Handle: THandle; Flags: DWORD; Path: String; var Size: DWORD): Boolean;
  external 'QueryFullProcessImageNameW@kernel32.dll stdcall setuponly';

function HolderKind(const Item: TRmProcess): String;
var
  Handle: THandle;
  Path: String;
  Size: DWORD;
begin
  if Item.AppType = 3 then
    Result := 'service'
  else if Item.AppType = 1000 then
    Result := 'system'
  else begin
    Result := 'program';
    Handle := OpenProcess($1000, False, Item.Pid);
    if Handle = 0 then
      Exit;
    Size := 1024;
    Path := StringOfChar(' ', Size);
    if ProcessPath(Handle, 0, Path, Size) then begin
      SetLength(Path, Size);
      if (CompareText(Path, ExpandConstant('{app}\EternalMonitor-host.exe')) = 0) or
          (CompareText(Path, ExpandConstant('{app}\EternalMonitor-updater.exe')) = 0) or
          (CompareText(Path, ExpandConstant('{app}\EternalMonitor-vdd.exe')) = 0) then
        Result := 'app';
    end;
    ReleaseFile(Handle);
  end;
end;

{ Query again after shutdown. On partial success only those still running
  can be blocking the replacement. A missing list never decides the update. }
function ListHolders(Session: DWORD; const Path, When: String; var Kind: String): Boolean;
var
  List: TRmList;
  Count, Needed, Reboot, Error: DWORD;
  I, J: Integer;
  Name, Category: String;
begin
  Kind := 'unknown';
  Count := 32;
  Error := RmGetList(Session, Needed, Count, List, Reboot);
  if Error <> 0 then begin
    Log('Cannot list holders for ' + Path + ': ' + IntToStr(Error));
    Result := True;
    Exit;
  end;
  Result := False;
  for I := 0 to Integer(Count) - 1 do begin
    Name := '';
    for J := 0 to 255 do begin
      if List[I].Name[J] = 0 then
        Break;
      if List[I].Name[J] >= 32 then
        Name := Name + Chr(List[I].Name[J]);
    end;
    { Once the program has exited there is no process path left to query. }
    if (List[I].Status and 2) <> 0 then
      Category := 'closed'
    else
      Category := HolderKind(List[I]);
    Log('File holder ' + When + ' shutdown: ' + Path + ' - ' + Name +
      ' (' + Category + ', pid ' + IntToStr(List[I].Pid) +
      ', status ' + IntToStr(List[I].Status) + ')');
    if (List[I].Status and 2) = 0 then begin
      Result := True;
      if Kind <> 'service' then
        Kind := Category;
    end;
  end;
end;

function CloseForUpdate(Path: String; Image: Boolean): String;
var
  Session, Error, Flags: DWORD;
  I: Integer;
begin
  Result := 'unknown';
  Error := RmStartSession(Session, 0, StringOfChar(' ', RmSessionKeyLength + 1));
  if Error = 0 then
    try
      Error := RmRegisterResources(Session, 1, Path, 0, 0, 0, 0);
      if Error = 0 then
        if ListHolders(Session, Path, 'before', Result) and Image then begin
          { Windows first asks the app to end the stream, then can end its
            windowless helper. Never force a service that refuses Stop. }
          if (Result = 'service') or (Result = 'unknown') then
            Flags := 0
          else
            Flags := RmForceShutdown;
          for I := 1 to ParamCount do begin
            if CompareText(ParamStr(I), '/NOCLOSEAPPLICATIONS') = 0 then
              Exit;
            if CompareText(ParamStr(I), '/NOFORCECLOSEAPPLICATIONS') = 0 then
              Flags := 0;
          end;
          { Keep the camera running even if it loaded another library beside ours. }
          Error := RmAddFilter(Session, 0, 0, 'FrameServer', RmNoShutdown);
          if Error = 0 then
            Error := RmAddFilter(Session, 0, 0, 'FrameServerMonitor', RmNoShutdown);
          if Error = 0 then begin
            Error := RmShutdown(Session, Flags, 0);
            Log('RmShutdown for ' + Path + ' returned ' + IntToStr(Error));
          end;
          if not ListHolders(Session, Path, 'after', Result) then
            Log('No running holder remains for ' + Path);
        end;
    finally
      RmEndSession(Session);
    end;
  if Error <> 0 then
    Log('Restart Manager for ' + Path + ': ' + IntToStr(Error) + ' ' + SysErrorMessage(Error));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Files: TStringList;
  I, Tries, Error: Integer;
  Name, Path, Ext, Kind: String;
  Image: Boolean;
begin
  Result := '';
  Files := TStringList.Create;
  try
    ReplacementFiles(Files);
    { Ask the app first, before its libraries or anything it started. }
    I := Files.IndexOf('EternalMonitor-host.exe');
    if I > 0 then begin
      Files[I] := Files[0];
      Files[0] := 'EternalMonitor-host.exe';
    end;
    for I := 0 to Files.Count - 1 do begin
      Name := Files[I];
      Path := ExpandConstant('{app}\') + Name;
      if not FileExists(Path) then
        Continue;
      Ext := Lowercase(ExtractFileExt(Name));
      Image := (Ext = '.exe') or (Ext = '.dll');
      Kind := 'unknown';
      if Image then
        Kind := CloseForUpdate(Path, True);
      for Tries := 0 to LetGoTries do begin
        Error := ReplacementError(Path, Image);
        if Error = 0 then
          Break;
        if Tries = LetGoTries then begin
          { Earlier updaters recognize this exact sentence in the log. }
          if not Image then
            Kind := CloseForUpdate(Path, False);
          if (Error = SharingViolation) or (Error = 33) or (Error = 1224) or
              ((Error = 5) and (Kind <> 'unknown')) then
            Log('The existing file appears to be in use. EM file busy: ' +
              Name + ' ' + IntToStr(Error) + ' ' + Kind)
          else
            Log('Cannot replace ' + Name + ': ' + IntToStr(Error) + ' ' + SysErrorMessage(Error));
          Problem := 'ProblemRestart';
          Result := T(Problem);
          Exit;
        end;
        Sleep(LetGoStep);
        if Image and ((Tries + 1) mod AskAgain = 0) then
          Kind := CloseForUpdate(Path, True);
      end;
    end;
  finally
    Files.Free;
  end;
end;

{ Closes what runs from the file, and says whether something still does:
  Windows lets nobody write to a program that runs, for whoever it runs. It
  is asked to close more than once, because Windows refuses for one that
  started a moment ago. }
function StillRuns(const FileName: String): Boolean;
var
  Tries: Integer;
begin
  Result := FileExists(FileName);
  Tries := 0;
  while Result and (Tries < LetGoTries) do begin
    if Tries mod AskAgain = 0 then
      CloseApp(FileName);
    try
      TFileStream.Create(FileName, fmOpenReadWrite or fmShareExclusive).Free;
      Result := False;
    except
      Sleep(LetGoStep);
    end;
    Tries := Tries + 1;
  end;
end;

{ Another program, a virus scanner say, can hold a file for a moment. }
function Renames(const OldName, NewName: String): Boolean;
var
  Tries: Integer;
begin
  Tries := 0;
  repeat
    Result := RenameFile(OldName, NewName);
    if not Result then
      Sleep(LetGoStep);
    Tries := Tries + 1;
  until Result or (Tries >= LetGoTries);
end;

{ Closes the app and gives its program another name, so that nobody starts it
  again meanwhile: an AI agent does that with its helper, which is the same
  program. Windows lets a program that runs be renamed. False when it could
  not be closed or renamed; then it has its own name again.
  An uninstall that was ended halfway can have left the other name, alone or
  beside the program that Setup put back. }
function ClosedForGood(const App, Renamed: String): Boolean;
begin
  Result := True;
  if FileExists(App) then begin
    CloseApp(App);
    if FileExists(Renamed) then
      Result := not StillRuns(Renamed) and DeleteFile(Renamed);
    Result := Result and Renames(App, Renamed);
  end;
  if Result then
    Result := not StillRuns(Renamed);
  if not Result and not FileExists(App) and not Renames(Renamed, App) then
    Log('The program could not get its name back.');
end;

{ The app itself takes away what it made for the person at the screen, who may
  not be the one whose password this runs with (host\src\clean_up.rs). }
procedure CleanUpForPerson(const App: String);
var
  Args: String;
  ExitCode: Integer;
begin
  Args := '';
  if RemoveSettings then
    Args := ' -Settings';
  if not Exec(ExpandConstant('{#WindowsPowerShell}'),
      '-NoProfile -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\scripts\clean-up.ps1') +
      '" -App "' + App + '"' + Args, '', SW_HIDE, ewWaitUntilTerminated, ExitCode) then
    ExitCode := -1;
  Log('The app cleaned up for its user with code ' + IntToStr(ExitCode));
  if RemoveSettings and (ExitCode <> 0) and (ExitCode <> SomethingStayed) then
    MsgBox(CustomMessage('SettingsStayed'), mbInformation, MB_OK);
end;

{ Whether an uninstaller's list is ours: 64 characters say what it is, then
  comes the AppId. A Setup that was ended halfway leaves it empty: that is
  ours only in Setup's own folder. }
function IsOurs(const List: String): Boolean;
var
  Text: AnsiString;
  Id: String;
begin
  Result := LoadStringFromFile(List, Text);
  if not Result then
    exit;
  Id := ExpandConstant('{#SetupSetting("AppId")}');
  if Length(Text) = 0 then
    Result := InOwnFolder
  else
    Result := String(Copy(Text, 65, Length(Id) + 1)) = Id + #0;
end;

{ A Setup that was ended halfway leaves an uninstaller Windows doesn't know,
  and the next Setup writes its own beside it. Another program's can be there,
  too. }
procedure RemoveOtherUninstallers;
var
  Found: TFindRec;
  Own, Other: String;
begin
  Own := ChangeFileExt(ExpandConstant('{uninstallexe}'), '');
  if FindFirst(ExpandConstant('{app}\unins???.dat'), Found) then
    try
      repeat
        Other := ExpandConstant('{app}\') + ChangeFileExt(Found.Name, '');
        if (CompareText(Other, Own) <> 0) and IsOurs(Other + '.dat') then begin
          DeleteFile(Other + '.exe');
          DeleteFile(Other + '.msg');
          DeleteFile(Other + '.dat');
        end;
      until not FindNext(Found);
    finally
      FindClose(Found);
    end;
end;

{ A virus scanner, say, can have held the program when its turn came. }
procedure RemoveHeldProgram(const FileName: String);
var
  Tries: Integer;
begin
  Tries := 0;
  while FileExists(FileName) and (Tries < LetGoTries) do begin
    if not DeleteFile(FileName) then
      Sleep(LetGoStep);
    Tries := Tries + 1;
  end;
  // Only when nothing is in it.
  if Tries > 0 then
    RemoveDir(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  App, Renamed, Command: String;
begin
  App := ExpandConstant('{app}\EternalMonitor-host.exe');
  Renamed := ExpandConstant('{app}\') + RenamedApp;
  // After "Do you really want to remove it?". A silent uninstall keeps them.
  if (CurUninstallStep = usAppMutexCheck) and not UninstallSilent then
    RemoveSettings := MsgBox(CustomMessage('RemoveSettings'), mbConfirmation,
      MB_YESNO or MB_DEFBUTTON2) = IDYES;
  if CurUninstallStep = usPostUninstall then
    RemoveHeldProgram(Renamed);
  if CurUninstallStep <> usUninstall then
    exit;
  // Before [UninstallRun]: closing the app needs the display tasks, which go there.
  if not ClosedForGood(App, Renamed) then begin
    Log('EternalMonitor is still open. Nothing was removed.');
    if not UninstallSilent then
      MsgBox(CustomMessage('StillOpen'), mbError, MB_OK);
    Abort;
  end;
  CleanUpForPerson(Renamed);
  RemoveCamera;
  RemoveOtherUninstallers;
  // The same for whoever this runs as, in case the app couldn't. The start
  // entry of a copy somewhere else stays.
  if not RegQueryStringValue(HKEY_CURRENT_USER, RunKey, 'EternalMonitor', Command) or
      (Pos(Lowercase(App), Lowercase(Command)) > 0) then begin
    RegDeleteValue(HKEY_CURRENT_USER, RunKey, 'EternalMonitor');
    RegDeleteValue(HKEY_CURRENT_USER, StartupKey, 'EternalMonitor');
  end;
  // The app's own graphics card choice, which it writes only when its user
  // asks (Windows Settings > Display > Graphics writes the same value). The
  // key and every other app's value stay.
  RegDeleteValue(HKEY_CURRENT_USER, GpuPreferencesKey, App);
end;

#ifdef IncludeDriver
const
  VddRegistryKey = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1';
  { The repair step writes the instance id of the device it kept here. }
  VddKeptPath = '{tmp}\vdd-kept.txt';
  { The check, and the repair step when Windows bound the package to no device.
    Like the others below it is the name of a text for Setup's last page. }
  VddNotBoundMessage = 'ProblemNotAllowed';

function ReadVddRegistration(var Directory, Version: String): Boolean;
begin
  Result := RegQueryStringValue(HKLM64, VddRegistryKey, 'InstallLocation', Directory);
  if Result then
    Result := RegQueryStringValue(HKLM64, VddRegistryKey, 'DisplayVersion', Version)
  else begin
    Result := RegQueryStringValue(HKLM32, VddRegistryKey, 'InstallLocation', Directory);
    if Result then
      Result := RegQueryStringValue(HKLM32, VddRegistryKey, 'DisplayVersion', Version);
  end;
  Result := Result and (Directory <> '') and (Version <> '');
end;

{ Setup installs the bundled driver on Windows 10 and 11. Windows 11 adds its
  screen. On Windows 10 Windows adds it on some PCs only, and not every time:
  the app tries Second screen there and shows the mirror when it doesn't start
  (second_screen in the host). }
function NeedsVddInstall: Boolean;
var
  Directory, Version: String;
begin
  Result := not ReadVddRegistration(Directory, Version);
  if not Result then
    Log('Preserving existing Virtual Display Driver package ' + Version);
end;

{ A driver repair or check failed. On Windows 11 Setup fails with Message, which
  its last page says. On Windows 10 a driver that Windows installs but doesn't
  bind or start must not fail Setup: it is logged, and the app mirrors when
  Second screen fails. }
procedure FailVddStep(const Message: String);
begin
  if not IsWindows11 then begin
    Log('Virtual Display Driver step failed on Windows 10, Setup goes on: ' + Message);
    exit;
  end;
  VddInstallFailed := True;
  Problem := Message;
  Log('Virtual Display Driver step failed: ' + CustomMessage(Message + '_english'));
end;

procedure VerifyVddDriver;
var
  ExitCode: Integer;
begin
  { [Run] ignores a child process's exit code. Check the actual PnP binding
    explicitly, including upgrades that preserve an existing registration. }
  if not Exec(ExpandConstant('{#WindowsPowerShell}'),
      '-NoProfile -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\scripts\vdd-driver-verify.ps1') + '" -KeptPath "' + ExpandConstant(VddKeptPath) + '"',
      '', SW_HIDE, ewWaitUntilTerminated, ExitCode) or (ExitCode <> 0) then
    FailVddStep(VddNotBoundMessage);
end;

procedure RepairVddDriver;
var
  ExitCode: Integer;
  Message: String;
begin
  { Setup keeps an existing driver instead of running its setup again. When
    Setup installed it, leave one working device: put one back when none
    works, and remove the extra ones its rules allow (exit codes in the
    script). A driver another app installed is left alone. The device kept is
    named for the check after the tasks. }
  if not ExecAndLogOutput(ExpandConstant('{#WindowsPowerShell}'),
      '-NoProfile -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\scripts\vdd-driver-repair.ps1') + '" -KeptPath "' + ExpandConstant(VddKeptPath) + '"',
      '', SW_HIDE, ewWaitUntilTerminated, ExitCode, nil) then
    ExitCode := -1;
  if ExitCode = 0 then
    exit;
  { A working device is kept beside extra ones the script may not remove.
    Second screen may mirror on this PC, but Setup goes on. }
  if ExitCode = 12 then begin
    Log('Virtual Display Driver repair kept extra devices. The script logged which and why.');
    exit;
  end;
  case ExitCode of
    10: Message := 'ProblemOtherApp';
    11: Message := 'ProblemFilesMissing';
    13: Message := VddNotBoundMessage;
  else
    Message := 'ProblemRestart';
  end;
  FailVddStep(Message);
end;

procedure PrepareVddTasks;
begin
  VddFailedBeforeTasks := VddInstallFailed;
  if not VddFailedBeforeTasks then
    RepairVddDriver;
end;

procedure RunVddTaskStep(const Script, Args, Step: String);
var
  ExitCode: Integer;
begin
  try
    if ExecAndLogOutput(ExpandConstant('{#WindowsPowerShell}'),
        '-NoProfile -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\scripts\') +
        Script + '" ' + Args, '', SW_SHOWNORMAL, ewWaitUntilTerminated, ExitCode, nil) then
      Log(Step + ' exited with code ' + IntToStr(ExitCode))
    else
      Log('Could not start ' + Step + ': ' + IntToStr(ExitCode));
  except
    Log(Step + ' failed: ' + GetExceptionMessage);
  end;
end;

procedure FinishVddTasks;
var
  Marker: String;
begin
  { Inno logs the [Run] exit code but doesn't act on it. Verify the marker
    the script writes after reading back both tasks. }
  Marker := ExpandConstant('{tmp}\vdd-tasks-verified');
  if not FileExists(Marker) then begin
    Log('Virtual display task registration was not verified. Retrying.');
    RunVddTaskStep('vdd-tasks-setup.ps1', '-ResultMarker "' + Marker + '"',
      'Virtual display task registration retry');
  end;
  VddTasksFailed := not FileExists(Marker);
  if VddTasksFailed then
    Log('Virtual display task registration could not be verified after two attempts.')
  else
    Log('Both virtual display tasks were verified.');
  { Stopping an old toggle can leave the device enabled. Disable it once
    after the registration attempts, even if neither succeeded. }
  RunVddTaskStep('vdd-toggle.ps1', '-Action disable', 'Virtual display device disable');
  if not VddFailedBeforeTasks then
    VerifyVddDriver;
end;

{ Before the vendor setup: a device without a driver shows nothing for anyone,
  and the package would bind to it too. A failure is logged, never fatal. }
procedure RemoveDriverlessVddDevices;
begin
  RunVddTaskStep('vdd-driver-repair.ps1', '-RemoveDriverless', 'Driverless Virtual Display Driver device removal');
end;

{ The repair step runs next and the driver check after the tasks, on the
  device the repair step kept. They say what the person can do. }
procedure RecordVddOwnership;
var
  Directory, Version: String;
begin
  if not ReadVddRegistration(Directory, Version) then
    Log('Virtual Display Driver installation did not register successfully.')
  else if not FileExists(AddBackslash(Directory) + 'unins000.exe') then
    Log('Virtual Display Driver uninstaller is missing after installation.')
  else if not SaveStringToFile(ExpandConstant('{app}\driver\installed-by-eternalmonitor.txt'),
      AddBackslash(Directory) + 'unins000.exe' + #13#10 + Version, False) then
    Log('Could not record Virtual Display Driver installation ownership.');
end;

#endif
