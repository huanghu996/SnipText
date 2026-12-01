#ifndef AppVersion
  #error Pass AppVersion from scripts/build-installer.ps1
#endif

[Setup]
AppId={{7DBAA9F7-1A02-4C08-AC94-82E681EE2861}
AppName=SnipText
AppVersion={#AppVersion}
VersionInfoVersion={#NumericVersion}
DefaultDirName={localappdata}\Programs\SnipText
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DisableProgramGroupPage=yes
DisableWelcomePage=no
OutputDir={#OutputDirectory}
OutputBaseFilename=SnipText-Setup-x64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\SnipText.exe
CloseApplications=yes
RestartApplications=no
AppMutex=Local\SnipText.Instance.1
SetupLogging=yes

[Languages]
; Chinese translation sources: https://jrsoftware.org/inno-setup/translations
; Japanese and English are supplied with the Inno Setup compiler.
Name: "zhcn"; MessagesFile: "compiler:Default.isl,ChineseSimplified.isl"
Name: "zhtw"; MessagesFile: "compiler:Default.isl,ChineseTraditional.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[Files]
Source: "{#DistDirectory}\SnipText.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DistDirectory}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DistDirectory}\ocr\*"; DestDir: "{app}\ocr"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#DistDirectory}\offline\*"; DestDir: "{app}\offline"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{userprograms}\SnipText"; Filename: "{app}\SnipText.exe"; WorkingDir: "{app}"

[Run]
Filename: "{app}\SnipText.exe"; Description: "{cm:LaunchProgram,SnipText}"; Flags: nowait postinstall skipifsilent

[Code]
procedure CurUninstallStepChanged(CurrentStep: TUninstallStep);
var
  Entry, RunKey: String;
begin
  if CurrentStep = usPostUninstall then begin
    RunKey := 'Software\Microsoft\Windows\CurrentVersion\Run';
    if RegQueryStringValue(HKCU, RunKey, 'SnipText', Entry) then begin
      Entry := RemoveQuotes(Trim(Entry));
      if Copy(Entry, 1, 4) = '\\?\' then Delete(Entry, 1, 4);
      if CompareText(Entry, ExpandConstant('{app}\SnipText.exe')) = 0 then
        RegDeleteValue(HKCU, RunKey, 'SnipText');
    end;
  end;
end;
