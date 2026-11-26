; Zalo-Rust — Inno Setup 6 script
;
; SAFETY LOCKS (do not weaken):
;   * DefaultDirName is under {localappdata}\Programs — never a drive root.
;   * DisableDirPage=yes — the user cannot accidentally install to D:\ etc.
;   * PrivilegesRequired=lowest — no administrator rights are required.
;   * The user's storage_root data folder is NEVER referenced, moved, or deleted
;     by this script. Uninstall removes only files that this installer placed
;     under {app}. It never touches any user-chosen data directory.
;   * No [UninstallDelete] entries that could reach outside {app}.

#define MyAppName "Zalo-Rust"
#define MyAppVersion "1.0.0"
#define MyAppPublisher "Zalo-Rust"
#define MyAppExeName "zalo-manager.exe"
#define MyAppURL "https://zalo.me"

[Setup]
AppId={{8F2A6E51-7C4D-4D1E-9B2A-3E7F5C9D1A44}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
DefaultDirName={localappdata}\Programs\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=Zalo-Rust-Setup
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
AllowNoIcons=yes
; Install into the per-user Programs folder; no other location is ever used.
CreateUninstallRegKey=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: checkedonce

[Files]
; Only the built binary is installed. Nothing else is copied or generated.
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; No uninstall commands run. In particular, nothing that could touch the user's
; storage_root data folder.

; NOTE: There is intentionally NO [UninstallDelete] section.
; Inno Setup's default uninstall removes only the files it itself installed
; under {app}. This script never references the user's storage_root data folder,
; so the user's Zalo account data is guaranteed to survive install and uninstall.
;
; There is also intentionally no [Code] section: no custom Pascal logic is
; needed, and keeping the script declaration-only eliminates any risk of
; accidental filesystem operations.
