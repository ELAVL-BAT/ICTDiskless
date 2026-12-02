; ICTDiskless Windows Server Installer (Inno Setup 6, §9.14)
; Build prerequisites:
;   cargo build --release
;   (Optional) bash tools/ipxe/build.sh  -> populates assets/ipxe/*

#define MyAppName "ICTDiskless"
#define MyAppVersion "0.1.0"
#define MyAppPublisher "ICTDiskless Project"
#define MyAppExeName "ictd-console.exe"
#define SourceRoot ".."

[Setup]
AppId={{8E7B42A1-4F91-4E57-A61C-3D9D7D12E5B1}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\ICTDiskless
DefaultGroupName=ICTDiskless
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
OutputDir={#SourceRoot}\dist
OutputBaseFilename=ICTDiskless-Setup-{#MyAppVersion}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\{#MyAppExeName}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "defenderexclusion"; Description: "Add Windows Defender exclusion for the ICTDiskless data directory"; GroupDescription: "Performance & Reliability:"
Name: "powerscheme"; Description: "Set server power plan to High Performance and disable sleep"; GroupDescription: "Performance & Reliability:"
Name: "startservice"; Description: "Start the ICTDiskless Windows Service after installation"; GroupDescription: "Service:"

[Files]
Source: "{#SourceRoot}\target\release\ictd-server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceRoot}\target\release\ictd-console.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceRoot}\target\release\ictd-agent.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceRoot}\assets\ipxe\*"; DestDir: "{app}\assets\ipxe"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
Source: "{#SourceRoot}\tools\image-prep\ictd-prep.ps1"; DestDir: "{app}\tools\image-prep"; Flags: ignoreversion
Source: "{#SourceRoot}\docs\user-guide.md"; DestDir: "{app}\docs"; Flags: ignoreversion
Source: "{#SourceRoot}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{group}\ICTDiskless Console"; Filename: "{app}\ictd-console.exe"
Name: "{group}\ICTDiskless User Guide"; Filename: "{app}\docs\user-guide.md"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\ICTDiskless Console"; Filename: "{app}\ictd-console.exe"; Tasks: desktopicon

[Run]
; Register the ICTDiskless Windows Service and add LAN firewall rules
Filename: "{app}\ictd-server.exe"; Parameters: "install-service"; Flags: runhidden waituntilterminated; StatusMsg: "Installing ICTDiskless Windows Service..."
Filename: "{app}\ictd-server.exe"; Parameters: "firewall --add"; Flags: runhidden waituntilterminated; StatusMsg: "Adding Windows Firewall rules for PXE, TFTP, HTTP Boot, and iSCSI..."

; Add Defender exclusion for the data directory (prevents antivirus scans from slowing 25-PC boots)
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -Command ""try {{ Add-MpPreference -ExclusionPath '{code:GetDataDir}' -ErrorAction Stop }} catch {{ }}"""; Tasks: defenderexclusion; Flags: runhidden waituntilterminated; StatusMsg: "Adding Windows Defender exclusion..."

; Configure server power plan to High Performance and never sleep
Filename: "powercfg.exe"; Parameters: "/setactive 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"; Tasks: powerscheme; Flags: runhidden waituntilterminated; StatusMsg: "Configuring High Performance power plan..."
Filename: "powercfg.exe"; Parameters: "/change standby-timeout-ac 0"; Tasks: powerscheme; Flags: runhidden waituntilterminated
Filename: "powercfg.exe"; Parameters: "/change hibernate-timeout-ac 0"; Tasks: powerscheme; Flags: runhidden waituntilterminated
Filename: "powercfg.exe"; Parameters: "/change disk-timeout-ac 0"; Tasks: powerscheme; Flags: runhidden waituntilterminated

; Optionally start the service and launch the admin console
Filename: "sc.exe"; Parameters: "start ICTDiskless"; Tasks: startservice; Flags: runhidden waituntilterminated; StatusMsg: "Starting ICTDiskless Service..."
Filename: "{app}\ictd-console.exe"; Description: "{cm:LaunchProgram,ICTDiskless Console}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\ictd-server.exe"; Parameters: "uninstall-service"; Flags: runhidden waituntilterminated; RunOnceId: "UninstallIctdService"
Filename: "{app}\ictd-server.exe"; Parameters: "firewall --remove"; Flags: runhidden waituntilterminated; RunOnceId: "RemoveIctdFirewall"

[Code]
var
  DataDirPage: TInputDirWizardPage;

procedure InitializeWizard;
begin
  DataDirPage := CreateInputDirPage(
    wpSelectDir,
    'Select ICTDiskless Data Directory',
    'Where should master images, writeback overlays, and the database be stored?',
    'Choose a fast NTFS drive with ample free space (NVMe/SSD recommended, e.g. D:\ICTDiskless).',
    False,
    ''
  );
  DataDirPage.Add('');
  if DirExists('D:\') then
    DataDirPage.Values[0] := 'D:\ICTDiskless'
  else
    DataDirPage.Values[0] := ExpandConstant('{sd}\ICTDiskless');
end;

function GetDataDir(Param: string): string;
begin
  Result := DataDirPage.Values[0];
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Result := '';
  Exec(ExpandConstant('{sys}\sc.exe'), 'stop ICTDiskless', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(1500);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ConfigDir, ConfigPath, DataDir, EscapedDataDir, ConfigBody: string;
begin
  if CurStep = ssPostInstall then
  begin
    DataDir := RemoveBackslashUnlessRoot(GetDataDir(''));
    ForceDirectories(DataDir);

    ConfigDir := ExpandConstant('{commonappdata}\ICTDiskless');
    ForceDirectories(ConfigDir);

    ConfigPath := ConfigDir + '\config.toml';
    if not FileExists(ConfigPath) then
    begin
      EscapedDataDir := DataDir;
      StringChangeEx(EscapedDataDir, '\', '\\', True);
      ConfigBody :=
        '[server]' + #13#10 +
        'data_dir = "' + EscapedDataDir + '"' + #13#10;
      SaveStringToFile(ConfigPath, ConfigBody, False);
    end;
  end;
end;
