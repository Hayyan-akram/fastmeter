; FastMeter installer. Build with: ISCC installer\fastmeter.iss
#define AppName "FastMeter"
#define AppVersion "0.1.0"
#ifndef ExePath
  #define ExePath "..\target\release\fastmeter.exe"
#endif

[Setup]
; Fixed GUID so a newer installer upgrades the old install in place. Never change it.
AppId={{47962241-CEFC-4281-AD99-27267373E7C6}
AppName={#AppName}
AppVersion={#AppVersion}
VersionInfoVersion={#AppVersion}.0
AppPublisher=Fahad
; Per-user install: no admin prompt, and the app can write next to its exe.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
OutputDir=Output
OutputBaseFilename=FastMeter-Setup-{#AppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=yes
AppMutex=FastMeterSingleInstance,Local\FastMeterSingleInstance
UninstallDisplayIcon={app}\fastmeter.exe
ArchitecturesInstallIn64BitMode=x64compatible

[Tasks]
Name: "startup"; Description: "Start {#AppName} when I sign in to Windows"; Flags: checkedonce

[Files]
; The app is always replaced on update.
Source: "{#ExePath}"; DestDir: "{app}"; Flags: ignoreversion
; Optional update feed config (never overwrites user-customized update.ini)
Source: "..\installer\Output\update.ini"; DestDir: "{app}"; Flags: onlyifdoesntexist skipifsourcedoesntexist
; Skins and wallpapers: only copied if missing, so updates never overwrite user changes.
Source: "..\assets\skins\*"; DestDir: "{app}\skins"; Flags: onlyifdoesntexist recursesubdirs createallsubdirs uninsneveruninstall
Source: "..\assets\wallpapers\*"; DestDir: "{app}\wallpapers"; Flags: onlyifdoesntexist recursesubdirs createallsubdirs uninsneveruninstall

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\fastmeter.exe"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "FastMeter"; ValueType: string; ValueData: """{app}\fastmeter.exe"""; Flags: uninsdeletevalue; Tasks: startup

[Run]
Filename: "{app}\fastmeter.exe"; Description: "Launch {#AppName} now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "powershell.exe"; Parameters: "-NoProfile -NonInteractive -WindowStyle Hidden -Command ""$target = '{app}\fastmeter.exe'; Get-Process -Name fastmeter -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -eq $target }} | ForEach-Object {{ $_.CloseMainWindow() | Out-Null; Start-Sleep -Milliseconds 400; if (-not $_.HasExited) {{ Stop-Process -Id $_.Id -Force }} }}"""; Flags: runhidden; RunOnceId: "KillFastMeter"
