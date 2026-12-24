; The portable Wirespan for Windows: one file that runs from anywhere.
; scripts/package-windows.sh runs this.
;
; The first time, it unpacks the program into "Wirespan Data" beside itself,
; and from then on it only starts it. What Wirespan saves is in there too
; (`portable_folders` in win32.rs), so both can go to another folder, drive or
; computer together. It leaves nothing on the computer to uninstall.

#if Arch == "aarch64"
  #define Runs "arm64"
#else
  #define Runs "x64compatible"
#endif

[Setup]
AppId=io.github.user236404.Wirespan.Portable
AppName=Wirespan
AppVersion={#Version}
AppVerName=Wirespan
AppPublisher=user236404
VersionInfoVersion={#Version}
VersionInfoDescription=Wirespan
DefaultDirName={src}\Wirespan Data\program
UsePreviousAppDir=no
PrivilegesRequired=lowest
Uninstallable=no
ArchitecturesAllowed={#Runs}
ArchitecturesInstallIn64BitMode={#Runs}
; The first Windows that lets a program take pictures of its own article view.
MinVersion=10.0.18362
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableFinishedPage=yes
CloseApplications=no
SetupIconFile={#Icon}
WizardStyle=modern dynamic
WizardSmallImageFile={#Picture}
WizardSmallImageFileDynamicDark={#Picture}
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Out}
OutputBaseFilename=Wirespan-{#Arch}-portable

[Messages]
SetupAppTitle=Wirespan
SetupWindowTitle=%1
WizardInstalling=Unpacking Wirespan
InstallingLabel=It opens in a moment. The next time it opens right away.

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Code]
const
  Busy = 'io.github.user236404.Wirespan.Portable';
  Gap = #13#10#13#10;
  WM_COMMAND = $0111;

function Folder: String;
begin
  Result := ExpandConstant('{src}\Wirespan Data\program');
end;

{ Which build is unpacked. The file is also what tells Wirespan that it is a
  portable one. }
function Unpacked: String;
var
  Text: AnsiString;
begin
  if LoadStringFromFile(Folder + '\portable', Text) then
    Result := String(Text)
  else
    Result := '';
end;

{ A program that runs can't be replaced. }
function Running: Boolean;
begin
  Result := False;
  if FileExists(Folder + '\wirespan.exe') then
    try
      TFileStream.Create(Folder + '\wirespan.exe', fmOpenReadWrite or fmShareDenyNone).Free;
    except
      Result := True;
    end;
end;

{ With what this file was given, such as a feed's address, but without what
  is meant for Setup. }
procedure Open;
var
  I, Code: Integer;
  Arguments: String;
begin
  for I := 1 to ParamCount do
    if Copy(ParamStr(I), 1, 1) <> '/' then
      Arguments := Arguments + ' ' + AddQuotes(ParamStr(I));
  if not Exec(Folder + '\wirespan.exe', Arguments, '', SW_SHOWNORMAL, ewNoWait, Code) then
    MsgBox('Wirespan can''t be opened: ' + SysErrorMessage(Code), mbError, MB_OK);
end;

{ False ends this program without another word. }
function InitializeSetup: Boolean;
begin
  Result := False;
  if Unpacked = '{#Build}' then begin
    Open;
    Exit;
  end;
  { Two clicks would unpack it twice. }
  if CheckForMutexes(Busy) then
    Exit;
  CreateMutex(Busy);
  while Running do
    if MsgBox('Another version of this Wirespan is running.' + Gap +
        'Quit it with Ctrl+Q, or from its icon beside the clock, and try again.',
        mbInformation, MB_RETRYCANCEL) = IDCANCEL then
      Exit;
  { From here on until it is all unpacked, it counts as not unpacked. }
  if not ForceDirectories(Folder) or not SaveStringToFile(Folder + '\portable', '', False) then begin
    MsgBox('Wirespan keeps its files in a folder beside this one, and can''t write here.' + Gap +
      'Move this file to another folder, such as Documents, and open it there.',
      mbInformation, MB_OK);
    Exit;
  end;
  Result := True;
end;

{ There is nothing to ask before it unpacks, so press the button for it. }
procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = wpReady then
    PostMessage(WizardForm.Handle, WM_COMMAND, 0, WizardForm.NextButton.Handle);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then begin
    SaveStringToFile(Folder + '\portable', '{#Build}', False);
    Open;
  end;
end;
