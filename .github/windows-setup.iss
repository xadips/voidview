#ifndef BundleDir
  #error BundleDir must identify the extracted release bundle
#endif
#ifndef AppVersion
  #error AppVersion must identify the release
#endif

[Setup]
AppId={{ED87D539-0539-451E-A02F-7304AD671E24}
AppName=Voidview
AppVersion={#AppVersion}
AppPublisher=Voidview
DefaultDirName={localappdata}\Programs\Voidview
DefaultGroupName=Voidview
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\voidview.ico
SetupIconFile=..\packaging\windows\voidview.ico
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Files]
; Inno skips hidden files when expanding wildcards.
Source: "{#BundleDir}\*"; DestDir: "{app}"; Excludes: ".voidview-files.json,.voidview-managed"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#BundleDir}\.voidview-files.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\.voidview-managed"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\packaging\windows\voidview.ico"; DestDir: "{app}"; Flags: ignoreversion

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Icons]
Name: "{userprograms}\Voidview"; Filename: "{app}\voidview.exe"; WorkingDir: "{app}"; IconFilename: "{app}\voidview.ico"
Name: "{userdesktop}\Voidview"; Filename: "{app}\voidview.exe"; WorkingDir: "{app}"; IconFilename: "{app}\voidview.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\voidview.exe"; Description: "Launch Voidview"; Flags: nowait postinstall skipifsilent unchecked
