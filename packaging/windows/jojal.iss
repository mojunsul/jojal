[Setup]
AppName=Jojal
AppVersion=0
DefaultDirName={localappdata}\Programs\Jojal
PrivilegesRequired=lowest
OutputDir=..\..
OutputBaseFilename=Jojal-windows-setup
[Files]
Source: "..\..\target\installer\*"; DestDir: "{app}"
[Icons]
Name: "{userprograms}\Jojal"; Filename: "{app}\Jojal.exe"
