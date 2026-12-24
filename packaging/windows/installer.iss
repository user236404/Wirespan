; Wirespan's installer for Windows. scripts/package-windows.sh runs it.
;
; It installs for the person who starts it, into their own folders, so it
; needs no administrator. Inno Setup notes what it installs, and taking
; Wirespan out again removes that and nothing else: feeds, articles and
; settings stay for a later Wirespan.

#if Arch == "aarch64"
  #define Runs "arm64"
#else
  #define Runs "x64compatible"
#endif
#define Id "io.github.user236404.Wirespan"
#define Home "https://github.com/user236404/Wirespan"

[Setup]
AppId={#Id}
AppName=Wirespan
AppVersion={#Version}
AppVerName=Wirespan
AppPublisher=user236404
AppPublisherURL={#Home}
AppSupportURL={#Home}/issues
AppUpdatesURL={#Home}/releases
VersionInfoVersion={#Version}
DefaultDirName={autopf}\Wirespan
PrivilegesRequired=lowest
ArchitecturesAllowed={#Runs}
ArchitecturesInstallIn64BitMode={#Runs}
; The first Windows that lets a program take pictures of its own article view.
MinVersion=10.0.18362
; Wirespan has this name while it runs (win32.rs). Its files can't be replaced
; then, and it may run without a window.
AppMutex={#Id}
; What GLib started for it ends 3 seconds later. Setup tries for longer.
CloseApplications=no
DisableProgramGroupPage=yes
ChangesAssociations=yes
SetupIconFile={#Icon}
UninstallDisplayName=Wirespan
UninstallDisplayIcon={app}\wirespan.exe
WizardStyle=modern dynamic
WizardSmallImageFile={#Picture}
WizardSmallImageFileDynamicDark={#Picture}
WizardImageFile={#Picture}
WizardImageFileDynamicDark={#Picture}
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Out}
OutputBaseFilename=Wirespan-{#Arch}-setup

[Messages]
SetupAppRunningError=Wirespan is running.%n%nQuit it with Ctrl+Q, or from its icon beside the clock. Then click OK.
UninstallAppRunningError=Wirespan is running.%n%nQuit it with Ctrl+Q, or from its icon beside the clock. Then click OK.
ConfirmUninstall=Remove %1 from this computer?%n%nYour feeds, articles and settings stay, for when you install it again.

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
; The name is the one the program gives itself, so that a pinned Wirespan and
; a running one are one button in the taskbar.
Name: "{autoprograms}\Wirespan"; Filename: "{app}\wirespan.exe"; AppUserModelID: "{#Id}"

[Registry]
; "Subscribe" links in the browser. Windows asks what should open them.
Root: HKA; Subkey: "Software\Classes\Wirespan.feed"; ValueType: string; ValueData: "Feed"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Wirespan.feed"; ValueType: string; ValueName: "URL Protocol"
Root: HKA; Subkey: "Software\Classes\Wirespan.feed\DefaultIcon"; ValueType: string; ValueData: "{app}\wirespan.exe,0"
Root: HKA; Subkey: "Software\Classes\Wirespan.feed\shell\open\command"; ValueType: string; ValueData: """{app}\wirespan.exe"" ""%1"""
Root: HKA; Subkey: "Software\Wirespan"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Wirespan\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Wirespan"
Root: HKA; Subkey: "Software\Wirespan\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Read the sites you follow"
Root: HKA; Subkey: "Software\Wirespan\Capabilities\URLAssociations"; ValueType: string; ValueName: "feed"; ValueData: "Wirespan.feed"
Root: HKA; Subkey: "Software\Wirespan\Capabilities\URLAssociations"; ValueType: string; ValueName: "feeds"; ValueData: "Wirespan.feed"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Wirespan"; ValueData: "Software\Wirespan\Capabilities"; Flags: uninsdeletevalue
; The program makes this one, for its notifications.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#Id}"; Flags: dontcreatekey uninsdeletekey

[Run]
Filename: "{app}\wirespan.exe"; Description: "{cm:LaunchProgram,Wirespan}"; Flags: nowait postinstall skipifsilent

[Code]
{ The place for the picture on the last page is a tall one. The icon isn't. }
procedure InitializeWizard;
begin
  WizardForm.WizardBitmapImage2.Height := WizardForm.WizardBitmapImage2.Width;
end;

{ GLib's helper keeps some of the files for 3 seconds after Wirespan ends.
  Taking them out doesn't wait for that by itself. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  I: Integer;
  Helper: String;
begin
  Helper := ExpandConstant('{app}\gdbus.exe');
  if (CurUninstallStep = usUninstall) and FileExists(Helper) then
    for I := 1 to 40 do
      try
        TFileStream.Create(Helper, fmOpenReadWrite or fmShareDenyNone).Free;
        Break;
      except
        Sleep(250);
      end;
end;
