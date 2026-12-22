#ifndef AppVersion
  #error AppVersion must be supplied by the packaging script
#endif

[Setup]
AppId={{9A875D48-8D60-4E4C-8D51-A137BC0C62A1}
AppName=RusmuX
AppVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\RusmuX
DefaultGroupName=RusmuX
UninstallDisplayName=RusmuX
UninstallDisplayIcon={app}\rusmux.exe
SourceDir=..
OutputDir=dist\release
OutputBaseFilename=rusmux-{#AppVersion}-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=lowest
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[Files]
Source: "target\x86_64-pc-windows-msvc\release\rusmux.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "windows\rusmux.exe.manifest"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\RusmuX"; Filename: "{app}\rusmux.exe"
Name: "{userdesktop}\RusmuX"; Filename: "{app}\rusmux.exe"; Tasks: desktopicon
