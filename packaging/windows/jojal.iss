; Windows 설치 파일 Jojal-windows-setup.exe를 만든다 (Inno Setup 6).
;   ISCC.exe /DNumber=0.1.0 packaging\windows\jojal.iss
; target\installer에 Jojal.exe와 THIRD-PARTY-LICENSES.txt를 넣어 두고 돌리면 저장소 맨 위에 생긴다.
;
; 지금 로그인한 사람에게만 설치해서 관리자 확인 창이 뜨지 않는다.
; 신원, 친구 목록, 대화(%APPDATA%\jojal)와 대화 열쇠(자격 증명 관리자)는 만들지도 지우지도 않는다. 새 판을 설치하거나 지웠다 다시 설치해도 이어진다.

#ifndef Source
  #define Source "..\..\target\installer"
#endif
#define Exe Source + "\Jojal.exe"
#define Version GetVersionNumbersString(Exe)
; 앱 목록에 나오는 번호. 정해 주지 않으면 실행 파일의 것이다.
#ifndef Number
  #define Number Copy(Version, 1, RPos(".", Version) - 1)
#endif

[Setup]
; 앱 목록에서 Jojal을 알아보는 이름. 바꾸면 새 판이 덮어 설치되지 않고 둘이 되니 바꾸지 않는다.
AppId=io.github.mojunsul.jojal
AppName=Jojal
AppVersion={#Copy(Version, 1, RPos(".", Version) - 1)}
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
; ignoreversion: 번호가 같거나 작아도 늘 새 파일로 바꾼다.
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
function GetTickCount: DWORD; external 'GetTickCount@kernel32.dll stdcall';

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

{ 앱이 스스로 업데이트하려고 돌렸는지 (crates/update/src/windows.rs). 이때는 아무것도 묻지 않는다. }
function Updating: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|0}') = '1';
end;

{ 앱이 꺼질 때까지 알리고 기다린다. 취소하면 False. 앱을 대신 끄지 않는다. }
function WaitUntilClosed(What: String): Boolean;
var
  Started: DWORD;
begin
  Result := True;
  if Updating then
  begin
    { 앱이 이것을 돌리고 바로 닫힌다. 친구들에게 꺼진다고 알리는 몇 초를 기다린다. }
    Started := GetTickCount;
    while JojalIsRunning do
    begin
      if GetTickCount - Started > 60000 then
      begin
        Log('앱이 꺼지지 않아 업데이트하지 않음');
        Result := False;
        Exit;
      end;
      Sleep(200);
    end;
    Exit;
  end;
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

{ 업데이트는 됐든 안 됐든 Jojal을 다시 연다. 안 됐으면 쓰던 버전이 열리고, 앱이 그렇다고 알린다. }
procedure DeinitializeSetup;
var
  Exe: String;
  Code: Integer;
begin
  Exe := ExpandConstant('{autopf}\Jojal\Jojal.exe');
  if Updating and FileExists(Exe) and not JojalIsRunning then
    if not Exec(Exe, '', '', SW_SHOWNORMAL, ewNoWait, Code) then
      Log('Jojal을 다시 열지 못함: ' + SysErrorMessage(Code));
end;

function InitializeUninstall: Boolean;
begin
  Result := WaitUntilClosed('지우기를 이어 갑니다.');
end;
