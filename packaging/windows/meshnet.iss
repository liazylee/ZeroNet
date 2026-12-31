; MeshNet-Setup.exe, made with Inno Setup 6. build.ps1 in this folder checks the programs and
; compiles this:
;   Programs  folder with meshnet-agent.exe, meshnet.exe and meshnet-app.exe
;   Wintun    wintun.dll for x64
;   Licenses  a file with those of the libraries in the programs
;   Version   such as 0.2.0
;   Trial     only for test.ps1: a folder where everything goes instead, without the rights of
;             an administrator and without touching the real settings
;
; The service itself is the agent's business: `meshnet-agent stop`, `install`, `uninstall`.
; This copies files, and makes sure that there is a way back.
;
; The window is meshnet-app.exe and not MeshNet.exe, because Windows would take that for the
; command meshnet.exe beside it.

#ifdef Trial
  #define Rights "lowest"
  #define Folder Trial + "\MeshNet"
  #define Menu Trial + "\menu"
  #define SettingsRoot "HKCU"
  #define SettingsKey "Software\MeshNet-trial"
#else
  #define Rights "admin"
  #define Folder "{autopf}\MeshNet"
  #define Menu "{autoprograms}"
  #define SettingsRoot "HKLM"
  #define SettingsKey "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
#endif

[Setup]
#ifdef Trial
AppId=MeshNet-trial
#else
AppId={{E202A092-CBFF-4274-8BA5-E45B9FB87AC3}
#endif
AppName=MeshNet
AppVersion={#Version}
AppVerName=MeshNet {#Version}
AppPublisher=MeshNet
AppPublisherURL=https://github.com/liazylee/ZeroNet
VersionInfoVersion={#Version}
DefaultDirName={#Folder}
; The service runs with all rights, so its program must be where only administrators can write.
DisableDirPage=yes
UsePreviousAppDir=no
DisableProgramGroupPage=yes
PrivilegesRequired={#Rights}
; Not x64compatible: Windows on ARM cannot load this driver.
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0.17763
ShowLanguageDialog=auto
WizardStyle=modern
SetupIconFile=..\..\apps\desktop\icon\meshnet.ico
UninstallDisplayIcon={app}\meshnet-app.exe
UninstallDisplayName=MeshNet
ChangesEnvironment=yes
; We do that ourselves. Windows would also want to end the service.
CloseApplications=no
; What the window keeps for whoever removes MeshNet, such as the language.
UsedUserAreasWarning=no
SetupMutex=MeshNetSetup
Compression=lzma2/max
SolidCompression=yes
OutputBaseFilename=MeshNet-Setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinese"; MessagesFile: "ChineseSimplified.isl"

[Files]
; The first one is needed before the others.
Source: "{#Programs}\meshnet-agent.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Programs}\meshnet.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Programs}\meshnet-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Wintun}"; DestDir: "{app}"; DestName: "wintun.dll"; Flags: ignoreversion
Source: "wintun-license.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "license.txt"; Flags: ignoreversion
Source: "{#Licenses}"; DestDir: "{app}"; DestName: "third-party-licenses.txt"; Flags: ignoreversion

[Dirs]
; Version 0.1.0 made this folder with a script. The uninstaller would leave it there, empty.
Name: "{app}"; Flags: uninsalwaysuninstall

[Icons]
Name: "{#Menu}\MeshNet"; Filename: "{app}\meshnet-app.exe"

[Run]
Filename: "{app}\meshnet-app.exe"; Description: "{cm:OpenIt}"; Check: IsInstalled; Flags: postinstall nowait skipifsilent runasoriginaluser

[UninstallDelete]
Type: files; Name: "{app}\meshnet-app.old.exe"
#ifndef Trial
Type: filesandordirs; Name: "{localappdata}\MeshNet"
#endif

[CustomMessages]
english.OpenIt=Open MeshNet
chinese.OpenIt=打开 MeshNet
english.Starting=Starting the service...
chinese.Starting=正在启动后台服务...
english.CannotStop=What is installed cannot be stopped, or this package does not work on this computer. Nothing was changed.%n%n%1
chinese.CannotStop=无法停止已安装的版本，或者这个安装包不能在这台电脑上运行。没有做任何更改。%n%n%1
english.NotInstalled=The service could not be installed. If there was an older version, it runs again.%n%n%1
chinese.NotInstalled=后台服务安装失败。如果之前有旧版本，它会继续运行。%n%n%1
english.NotFinished=MeshNet was not installed completely. Run this again, or restart the computer first.
chinese.NotFinished=MeshNet 没有安装完成。请重新运行安装程序，或者先重启电脑。
english.Forget=Should the keys and the spaces of this computer be deleted too?%n%nIf they stay, it is the same device after a new installation. If they are deleted, it must join each space again.
chinese.Forget=是否同时删除这台电脑的密钥和空间？%n%n保留的话，重新安装后仍是同一台设备。删除的话，每个空间都要重新加入。
english.NotRemoved=The service could not be removed, so everything stays.%n%n%1
chinese.NotRemoved=后台服务移除失败，所有内容都保留。%n%n%1

[Code]
const
  WM_CLOSE = $0010;
  EXIT_NOT_INSTALLED = 10;

var
  { What was installed before waits for its new programs. }
  Stopped: Boolean;
  Installed: Boolean;

function IsInstalled: Boolean;
begin
  Result := Installed;
end;

{ ------------------------------------------------------------ the folders in PATH }

function IsFolder(const Entry, Folder: String): Boolean;
var
  Bare: String;
begin
  Bare := Trim(Entry);
  StringChangeEx(Bare, '"', '', True);
  Result := CompareText(RemoveBackslashUnlessRoot(Bare), RemoveBackslashUnlessRoot(Folder)) = 0;
end;

{ Everything else stays exactly as it is, also what looks wrong. }
function WithoutFolder(const Path, Folder: String): String;
var
  Rest, Entry: String;
  Place: Integer;
  First: Boolean;
begin
  Rest := Path;
  Result := '';
  First := True;
  repeat
    Place := Pos(';', Rest);
    if Place = 0 then
      Entry := Rest
    else
      Entry := Copy(Rest, 1, Place - 1);
    if not IsFolder(Entry, Folder) then begin
      if not First then
        Result := Result + ';';
      Result := Result + Entry;
      First := False;
    end;
    Delete(Rest, 1, Place);
  until Place = 0;
end;

function WithFolder(const Path, Folder: String): String;
begin
  if WithoutFolder(Path, Folder) <> Path then
    Result := Path
  else if (Path = '') or (Path[Length(Path)] = ';') then
    Result := Path + Folder
  else
    Result := Path + ';' + Folder;
end;

procedure ChangePath(const Add: Boolean);
var
  Before, After: String;
begin
  { If it cannot be read, it is left alone. Writing would replace all of it. }
  if not RegQueryStringValue({#SettingsRoot}, '{#SettingsKey}', 'Path', Before) then begin
    Log('PATH cannot be read and stays as it is');
    exit;
  end;
  if Add then
    After := WithFolder(Before, ExpandConstant('{app}'))
  else
    After := WithoutFolder(Before, ExpandConstant('{app}'));
  if After = Before then
    exit;
  { It has names such as %SystemRoot% in it, which only this kind of value keeps alive. }
  if not RegWriteExpandStringValue({#SettingsRoot}, '{#SettingsKey}', 'Path', After) then
    Log('PATH cannot be changed');
end;

{ ------------------------------------------------------------ the programs }

{ Runs the agent. If it is not content, `Said` is why. }
function Agent(const FileName, Order: String; var Said: String): Boolean;
var
  Code, I: Integer;
  Output: TExecOutput;
begin
  Said := '';
  Result := False;
  try
    if ExecAndCaptureOutput(FileName, Order, '', SW_HIDE, ewWaitUntilTerminated, Code, Output) then begin
      for I := 0 to GetArrayLength(Output.StdOut) - 1 do
        Log(Output.StdOut[I]);
      for I := 0 to GetArrayLength(Output.StdErr) - 1 do
        Said := Said + Output.StdErr[I] + #13#10;
      Result := Code = 0;
      if (Said = '') and not Result then
        Said := Format('meshnet-agent %s: %d', [Order, Code]);
    end else
      Said := SysErrorMessage(Code);
  except
    Said := GetExceptionMessage;
  end;
  Said := Trim(Said);
  Log(Format('meshnet-agent %s: %s', [Order, Said]));
end;

{ Closing it leaves the service alone. The window of somebody else who is logged in too cannot
  be reached from here, and MakeRoom takes care of that. }
procedure CloseWindow;
var
  Window: HWND;
  I: Integer;
begin
  for I := 1 to 50 do begin
    Window := FindWindowByClassName('MeshNetApp');
    if (Window = 0) and not CheckForMutexes('Local\MeshNetApp') then
      exit;
    if Window <> 0 then
      PostMessage(Window, WM_CLOSE, 0, 0);
    Sleep(100);
  end;
end;

procedure CopyPrograms(const Source, Target: String);
var
  Names: TArrayOfString;
  I: Integer;
begin
  Names := ['meshnet-agent.exe', 'meshnet.exe', 'meshnet-app.exe', 'wintun.dll'];
  for I := 0 to GetArrayLength(Names) - 1 do
    if FileExists(Source + '\' + Names[I]) then
      if not CopyFile(Source + '\' + Names[I], Target + '\' + Names[I], False) then
        Log('cannot copy ' + Names[I] + ' to ' + Target);
end;

{ Windows does not replace a program that runs, but gives it another name. }
procedure MakeRoom;
var
  Window, Old: String;
begin
  Window := ExpandConstant('{app}\meshnet-app.exe');
  Old := ExpandConstant('{app}\meshnet-app.old.exe');
  DeleteFile(Old);
  if FileExists(Window) and not DeleteFile(Window) then
    if RenameFile(Window, Old) and IsAdmin then
      RestartReplace(Old, '');
end;

{ The programs from before, and what ran before. }
procedure GoBack;
var
  Said: String;
begin
  Agent(ExpandConstant('{tmp}\meshnet-agent.exe'), 'stop', Said);
  MakeRoom;
  CopyPrograms(ExpandConstant('{tmp}\before'), ExpandConstant('{app}'));
  { The new one, because one from before there was a service does not know this order. }
  Agent(ExpandConstant('{tmp}\meshnet-agent.exe'), 'start', Said);
  Stopped := False;
end;

{ ------------------------------------------------------------ installing }

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Said: String;
begin
  Result := '';
  CloseWindow;
  ExtractTemporaryFile('meshnet-agent.exe');
  CreateDir(ExpandConstant('{tmp}\before'));
  CopyPrograms(ExpandConstant('{app}'), ExpandConstant('{tmp}\before'));
  Stopped := True;
  if Agent(ExpandConstant('{tmp}\meshnet-agent.exe'), 'stop', Said) then
    MakeRoom
  else begin
    GoBack;
    Result := FmtMessage(CustomMessage('CannotStop'), [Said]);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Said: String;
begin
  if CurStep <> ssPostInstall then
    exit;
  WizardForm.StatusLabel.Caption := CustomMessage('Starting');
  Installed := Agent(ExpandConstant('{app}\meshnet-agent.exe'), 'install', Said);
  if Installed then begin
    Stopped := False;
    ChangePath(True);
  end else begin
    GoBack;
    SuppressibleMsgBox(FmtMessage(CustomMessage('NotInstalled'), [Said]), mbCriticalError, MB_OK, IDOK);
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and not Installed then
    WizardForm.FinishedLabel.Caption := CustomMessage('NotFinished');
end;

function GetCustomSetupExitCode: Integer;
begin
  Result := 0;
  if not Installed then
    Result := EXIT_NOT_INSTALLED;
end;

{ Also if somebody has cancelled while the files were copied. }
procedure DeinitializeSetup;
begin
  if Stopped then
    GoBack;
end;

{ ------------------------------------------------------------ removing }

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Order, Said: String;
begin
  if CurUninstallStep <> usUninstall then
    exit;
  CloseWindow;
  Order := 'uninstall';
  { "/FORGET" is for whoever removes it without a window. }
  if (Pos('/FORGET', Uppercase(GetCmdTail)) > 0) or
     (SuppressibleMsgBox(CustomMessage('Forget'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then
    Order := Order + ' --forget';
  if not Agent(ExpandConstant('{app}\meshnet-agent.exe'), Order, Said) then begin
    SuppressibleMsgBox(FmtMessage(CustomMessage('NotRemoved'), [Said]), mbCriticalError, MB_OK, IDOK);
    Abort;
  end;
  MakeRoom;
  ChangePath(False);
end;

#ifdef Trial
{ The functions above, called by test.ps1 without installing anything. }
procedure Check(const What, Found, Expected: String);
begin
  if Found <> Expected then
    RaiseException(What + ' is "' + Found + '" in place of "' + Expected + '"');
end;

function InitializeSetup: Boolean;
var
  Long: String;
begin
  Result := True;
  if Pos('/FUNCTIONS', Uppercase(GetCmdTail)) = 0 then
    exit;
  Check('empty', WithFolder('', 'C:\M'), 'C:\M');
  Check('one', WithFolder('C:\a', 'C:\M'), 'C:\a;C:\M');
  Check('end', WithFolder('C:\a;', 'C:\M'), 'C:\a;C:\M');
  Check('names', WithFolder('%SystemRoot%\x;"C:\b c"', 'C:\M'), '%SystemRoot%\x;"C:\b c";C:\M');
  Check('there', WithFolder('C:\a;c:\m\;C:\b', 'C:\M'), 'C:\a;c:\m\;C:\b');
  Check('quoted', WithFolder('C:\a;"C:\M"', 'C:\M'), 'C:\a;"C:\M"');
  Check('longer', WithFolder('C:\Mx;C:\M\y', 'C:\M'), 'C:\Mx;C:\M\y;C:\M');
  Check('taken', WithoutFolder('C:\a;C:\M;C:\b', 'C:\M'), 'C:\a;C:\b');
  Check('first', WithoutFolder('C:\M;C:\b;', 'C:\M'), 'C:\b;');
  Check('last', WithoutFolder(';;C:\a;; C:\M\ ', 'C:\M'), ';;C:\a;');
  Check('twice', WithoutFolder('C:\M;C:\m', 'C:\M'), '');
  Check('none', WithoutFolder('C:\Mx;%M%;;"C:\M\y"', 'C:\M'), 'C:\Mx;%M%;;"C:\M\y"');
  Long := StringOfChar('x', 9000) + ';%TEMP%;';
  Check('long', WithFolder(Long, 'C:\M'), Long + 'C:\M');
  Check('long again', WithoutFolder(Long + 'C:\M', 'C:\M'), Copy(Long, 1, Length(Long) - 1));
  Log('the functions are right');
  Result := False;
end;
#endif
