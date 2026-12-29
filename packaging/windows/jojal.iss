; Windows 설치 파일 Jojal-windows-setup.exe를 만든다 (Inno Setup 6).
;   ISCC.exe /DBuild="2026-12-29 abc1234" packaging\windows\jojal.iss
; target\installer에 Jojal.exe와 THIRD-PARTY-LICENSES.txt를 넣어 두고 돌리면 저장소 맨 위에 생긴다.
;
; 지금 로그인한 사람에게만 설치해서 관리자 확인 창이 뜨지 않는다.
; 신원, 친구 목록, 대화(%APPDATA%\jojal)와 대화 열쇠(자격 증명 관리자)는 만들지도 지우지도 않는다. 새 판을 설치하거나 지웠다 다시 설치해도 이어진다.

#define Source "..\..\target\installer"
#define Exe Source + "\Jojal.exe"
#define Version GetVersionNumbersString(Exe)
#ifndef Build
  #define Build "직접 만듦"
#endif

[Setup]
; 앱 목록에서 Jojal을 알아보는 이름. 바꾸면 새 판이 덮어 설치되지 않고 둘이 되니 바꾸지 않는다.
AppId=io.github.mojunsul.jojal
AppName=Jojal
AppVersion={#Copy(Version, 1, RPos(".", Version) - 1)} ({#Build})
AppVerName=Jojal
AppPublisher=mojunsul
AppPublisherURL=https://github.com/mojunsul/jojal
VersionInfoVersion={#Version}
SourceDir={#Source}
OutputDir={#SourcePath}..\..
OutputBaseFilename=Jojal-windows-setup
SetupIconFile={#SourcePath}..\..\crates\app\assets\jojal.ico
UninstallDisplayIcon={app}\Jojal.exe

PrivilegesRequired=lowest
DefaultDirName={autopf}\Jojal
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; 켜져 있는 앱은 아래 [Code]가 알린다. Inno Setup이 앱을 끄게 두면 통화가 끊긴다.
CloseApplications=no

WizardStyle=modern dynamic
; 그림은 packaging/icon/make_icon.py가 만든다.
WizardImageFile={#SourcePath}wizard.png
WizardSmallImageFile={#SourcePath}..\..\crates\app\assets\icon.png
Compression=lzma2/max
SolidCompression=yes

[Languages]
Name: "ko"; MessagesFile: "compiler:Languages\Korean.isl"

[Messages]
; 기본 글은 "Jojal을(를)"처럼 나와서, 눈에 띄는 것만 바꿔 쓴다.
ReadyLabel1=Jojal을 이 컴퓨터에 설치할게요.
ReadyLabel2b=쓰던 Jojal이 있으면 새 판으로 바뀌고, 친구 목록과 대화는 그대로 남습니다. 설치를 눌러 주세요.
FinishedHeadingLabel=설치가 끝났어요
FinishedLabel=Jojal을 설치했어요. 다음부터는 시작 메뉴에서 열 수 있습니다.
ClickFinish=마침을 누르면 창이 닫힙니다.
FinishedLabelNoIcons=Jojal을 설치했어요.
UninstalledAll=Jojal을 지웠어요. 친구 목록과 대화는 남아 있습니다.
ConfirmUninstall=Jojal을 지울까요?%n%n친구 목록과 대화는 이 컴퓨터에 남아서, 다시 설치하면 그대로 이어집니다.

[Files]
; ignoreversion: 판 번호(0.1.0)가 같아도 늘 새 파일로 바꾼다.
Source: "Jojal.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Jojal"; Filename: "{app}\Jojal.exe"

[Run]
Filename: "{app}\Jojal.exe"; Description: "Jojal 열기"; Flags: nowait postinstall skipifsilent

; 앱이 켜질 때 알림에 쓰려고 적어 두는 것 (crates/app/src/notify/windows.rs). 설치할 때는 만들지 않고 지울 때만 지운다.
[Registry]
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\io.github.mojunsul.jojal"; Flags: dontcreatekey uninsdeletekey

[UninstallDelete]
Type: files; Name: "{localappdata}\jojal\icon.png"
Type: dirifempty; Name: "{localappdata}\jojal"

[Code]
{ 켜져 있는 Jojal이 있는지. 설치한 것뿐 아니라 예전에 받은 .zip에서 꺼내 켠 것도 찾는다.
  다른 사람 계정에서 켠 것은 경로가 보이지 않아 세지 않는다. 그 사람의 Jojal은 따로 설치된 것이다. }
function JojalIsRunning: Boolean;
var
  Locator, Service, Found: Variant;
begin
  Result := False;
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Service := Locator.ConnectServer('.', 'root\CIMV2');
    Found := Service.ExecQuery('SELECT ProcessId FROM Win32_Process WHERE Name = "Jojal.exe" AND ExecutablePath IS NOT NULL');
    Result := Found.Count > 0;
  except
    { 물어보지 못하면 그냥 이어 간다. 앱이 켜져 있으면 파일을 바꿀 때 Inno Setup이 다시 알린다. }
    Log('켜져 있는 앱을 확인하지 못함: ' + GetExceptionMessage);
  end;
end;

{ 앱이 꺼질 때까지 알리고 기다린다. 취소하면 False. 앱을 대신 끄지 않는다. }
function WaitUntilClosed(What: String): Boolean;
begin
  Result := True;
  while Result and JojalIsRunning do
    Result := SuppressibleMsgBox('Jojal이 켜져 있어요.' + #13#10#13#10 +
      '통화 중이면 통화를 마치고 Jojal 창을 모두 닫은 뒤 다시 시도를 누르면 ' + What,
      mbInformation, MB_RETRYCANCEL, IDCANCEL) = IDRETRY;
end;

function InitializeSetup: Boolean;
begin
  Result := WaitUntilClosed('설치를 이어 갑니다.');
end;

{ 설치 창을 띄워 둔 사이에 앱을 켰을 수도 있다. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not WaitUntilClosed('설치를 이어 갑니다.') then
    Result := 'Jojal이 켜져 있어서 설치하지 않았어요. 바뀐 것은 없습니다.';
end;

function InitializeUninstall: Boolean;
begin
  Result := WaitUntilClosed('지우기를 이어 갑니다.');
end;
