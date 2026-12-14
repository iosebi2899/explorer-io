; Setup program for explorer-io (Inno Setup 6).
;
; Build the release exe first, then:
;   iscc /DAppVersion=0.2.0 installer\explorer-io.iss
; The setup lands in target\installer\explorer-io-setup.exe.
;
; Installs for the current user only, so no administrator prompt. The setup
; copies explorer-io.exe and then runs `explorer-io.exe --install --silent`:
; the app itself adds the Start menu shortcut and the "Apps & features" entry,
; and its own uninstaller removes everything again. Running a newer setup
; over an older install updates it in place.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\explorer-io.exe"
#endif

[Setup]
AppId=explorer-io
AppName=explorer-io
AppVersion={#AppVersion}
AppVerName=explorer-io {#AppVersion}
AppPublisher=explorer-io
AppPublisherURL=https://github.com/iosebi2899/explorer-io
AppSupportURL=https://github.com/iosebi2899/explorer-io/issues
AppUpdatesURL=https://github.com/iosebi2899/explorer-io/releases
VersionInfoVersion={#AppVersion}
VersionInfoDescription=explorer-io setup
DefaultDirName={localappdata}\Programs\explorer-io
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; The app registers and uninstalls itself (Settings, or Apps & features).
Uninstallable=no
CreateUninstallRegKey=no
CloseApplications=yes
RestartApplications=no
OutputDir=..\target\installer
OutputBaseFilename=explorer-io-setup
SetupIconFile=..\crates\explorer-io\assets\explorer-io.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

[Messages]
WelcomeLabel2=This will install [name/ver] on your computer.%n%nexplorer-io is a fast file explorer for Windows. It installs for you only and doesn't need administrator rights.%n%nYou can remove it any time from Settings > Apps.

[Tasks]
Name: "wine"; Description: "Make Win+E open explorer-io instead of File Explorer"; Flags: unchecked
Name: "folders"; Description: "Open folders in explorer-io instead of File Explorer"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion

[Run]
Filename: "{app}\explorer-io.exe"; Description: "Open explorer-io now"; Flags: nowait postinstall skipifsilent

[Code]
function InstallArgs(): String;
begin
  Result := '--install --silent';
  if WizardIsTaskSelected('wine') then
    Result := Result + ' --win-e';
  if WizardIsTaskSelected('folders') then
    Result := Result + ' --open-folders';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep = ssPostInstall then
  begin
    WizardForm.StatusLabel.Caption := 'Setting up explorer-io...';
    if not Exec(ExpandConstant('{app}\explorer-io.exe'), InstallArgs(), '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      SuppressibleMsgBox('explorer-io was copied, but it couldn''t add its Start menu shortcut and uninstall entry. Run this setup again, or open explorer-io and check Settings.', mbError, MB_OK, IDOK);
  end;
end;
