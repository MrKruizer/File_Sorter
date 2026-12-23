#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef RepoRoot
  #define RepoRoot "..\.."
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\Sorter-portable"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#ifndef OutputBaseName
  #define OutputBaseName "Sorter-" + AppVersion + "-windows-x64-setup"
#endif
#ifndef MinWindowsVersion
  #define MinWindowsVersion "10.0"
#endif
#ifndef ArchMode
  #define ArchMode "x64compatible"
#endif

[Setup]
AppId={{B7A1E0F3-6D2C-4C58-9A4E-3C0F6D6E2A11}
AppName=Sorter
AppVersion={#AppVersion}
AppVerName=Sorter {#AppVersion}
AppPublisher=Sorter contributors
AppPublisherURL=https://github.com/MrKruizer/File_Sorter
AppSupportURL=https://github.com/MrKruizer/File_Sorter
AppUpdatesURL=https://github.com/MrKruizer/File_Sorter
AppCopyright=GPL-3.0-only
VersionInfoVersion={#AppVersion}
VersionInfoProductVersion={#AppVersion}
VersionInfoProductName=Sorter
VersionInfoDescription=Sorter setup
VersionInfoCompany=Sorter contributors
VersionInfoCopyright=GPL-3.0-only
DefaultDirName={autopf}\Sorter
DefaultGroupName=Sorter
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed={#ArchMode}
ArchitecturesInstallIn64BitMode={#ArchMode}
MinVersion={#MinWindowsVersion}
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseName}
SetupIconFile={#RepoRoot}\assets\icon.ico
UninstallDisplayIcon={app}\sorter.exe
UninstallDisplayName=Sorter {#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
LicenseFile={#RepoRoot}\LICENSE
AllowNoIcons=yes
UsePreviousAppDir=yes
ChangesAssociations=no
ChangesEnvironment=no
CloseApplications=yes
RestartApplications=no
SetupLogging=yes

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

#ifdef HaveOcr
[CustomMessages]
english.OcrComponent=OCR (Tesseract 5.4.0, rus + eng, ~30 MB)
russian.OcrComponent=OCR (Tesseract 5.4.0, rus + eng, ~30 МБ)
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

#ifdef HaveOcr
[Components]
Name: "ocr"; Description: "{cm:OcrComponent}"; Types: full; Flags: checkablealone
#endif

[Files]
Source: "{#SourceDir}\sorter.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\README.txt"; DestDir: "{app}"; Flags: ignoreversion
#ifdef HaveOcr
Source: "{#SourceDir}\ocr\*"; DestDir: "{app}\ocr"; Flags: ignoreversion recursesubdirs createallsubdirs; Components: ocr
#endif

[Icons]
Name: "{autoprograms}\Sorter"; Filename: "{app}\sorter.exe"
Name: "{autodesktop}\Sorter"; Filename: "{app}\sorter.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\sorter.exe"; Description: "{cm:LaunchProgram,Sorter}"; Flags: nowait postinstall skipifsilent
