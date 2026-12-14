[Setup]
AppId={{60227D14-C4A9-43C1-A4E2-3E5C813454F0}
AppName=ViaBox
AppVersion={#AppVersion}
DefaultDirName={autopf}\ViaBox
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
UsePreviousPrivileges=no
ArchitecturesAllowed={#AppArchitecture}
ArchitecturesInstallIn64BitMode={#AppArchitecture}
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\viabox.exe
SetupIconFile={#AppIcon}
Compression=lzma2
SolidCompression=yes
CloseApplications=yes
RestartApplications=yes
CloseApplicationsFilter=viabox.exe

LanguageDetectionMethod=uilanguage
ShowLanguageDialog=yes
UsePreviousLanguage=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zh_CN"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[CustomMessages]
en.CloseRunning=ViaBox is running. Setup will temporarily interrupt proxy connections and restart ViaBox after the upgrade. Continue?
zh_CN.CloseRunning=ViaBox 正在运行，继续安装将暂时中断代理连接，升级完成后会重新启动 ViaBox。是否继续？
en.CloseRequired=ViaBox is still running. Exit ViaBox from the system tray before continuing.
zh_CN.CloseRequired=ViaBox 仍在运行，请从系统托盘退出 ViaBox 后继续安装。
en.RestartFailed=ViaBox was updated but could not be restarted. Please start it from the Start menu.
zh_CN.RestartFailed=ViaBox 已更新，未能重新启动，请从开始菜单手动启动。
en.UninstallOptions=ViaBox Uninstall Options
zh_CN.UninstallOptions=ViaBox 卸载选项
en.DeleteData=Delete application data (%LOCALAPPDATA%\Viabox)
zh_CN.DeleteData=删除应用数据 (%LOCALAPPDATA%\Viabox)
en.ContinueButton=Continue
zh_CN.ContinueButton=继续
en.CancelButton=Cancel
zh_CN.CancelButton=取消
en.ResolveFailed=Could not resolve the ViaBox application data directory.
zh_CN.ResolveFailed=无法确定 ViaBox 应用数据目录。
en.UnsafePath=The ViaBox application data directory could not be safely removed: %1
zh_CN.UnsafePath=无法安全删除 ViaBox 应用数据目录 %1。
en.DeleteFailed=Could not completely delete %1.
zh_CN.DeleteFailed=未能完全删除 %1。
en.LanguageFailed=Could not save the installation language.
zh_CN.LanguageFailed=无法保存安装语言。

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#BundleDirectory}\*"; DestDir: "{app}"; Excludes: "rule-sets\*"; Flags: ignoreversion recursesubdirs
Source: "{#BundleDirectory}\rule-sets\*"; DestDir: "{app}\rule-sets"; Flags: onlyifdoesntexist

[Icons]
Name: "{autoprograms}\ViaBox"; Filename: "{app}\viabox.exe"; WorkingDir: "{app}"; BeforeInstall: RememberShortcut('{autoprograms}\ViaBox.lnk'); AfterInstall: RestoreShortcut('{autoprograms}\ViaBox.lnk')
Name: "{autodesktop}\ViaBox"; Filename: "{app}\viabox.exe"; WorkingDir: "{app}"; Tasks: desktopicon; BeforeInstall: RememberShortcut('{autodesktop}\ViaBox.lnk'); AfterInstall: RestoreShortcut('{autodesktop}\ViaBox.lnk')

[UninstallDelete]
Type: files; Name: "{app}\install-language"

[Code]
const
  WM_COMMAND = $0111;
  { Matches QUIT_COMMAND in viabox-app/src/platform/windows/tray.rs. }
  TrayQuitCommand = 2;
  SynchronizeProcess = $00100000;
  QueryLimitedInformation = $1000;

  SLDF_RUNAS_USER = $00002000;
  CLSID_ShellLink = '{00021401-0000-0000-C000-000000000046}';

type
  IPersist = interface(IUnknown)
    '{0000010C-0000-0000-C000-000000000046}'
    procedure GetClassID(var ClassID: TGUID); safecall;
  end;

  IPersistFile = interface(IPersist)
    '{0000010B-0000-0000-C000-000000000046}'
    procedure IsDirty; safecall;
    procedure Load(FileName: String; Mode: Longint); safecall;
    procedure Save(FileName: String; Remember: BOOL); safecall;
  end;

  IShellLinkDataList = interface(IUnknown)
    '{45E2B4AE-B1C3-11D0-B92F-00A0C90312E1}'
    procedure AddDataBlock; safecall;
    procedure CopyDataBlock; safecall;
    procedure RemoveDataBlock; safecall;
    procedure GetFlags(out Flags: DWORD); safecall;
    procedure SetFlags(Flags: DWORD); safecall;
  end;

var
  DeleteApplicationData, RestartElevated: Boolean;
  RestartTarget, SavedShortcut: String;
  SavedRunAs: DWORD;

procedure RememberShortcut(Name: String);
var
  Obj: IUnknown;
  Flags: DWORD;
begin
  SavedShortcut := '';
  Name := ExpandConstant(Name);
  if not FileExists(Name) then
    Exit;

  Obj := CreateComObject(StringToGuid(CLSID_ShellLink));
  IPersistFile(Obj).Load(Name, 0);
  IShellLinkDataList(Obj).GetFlags(Flags);
  SavedRunAs := Flags and SLDF_RUNAS_USER;
  SavedShortcut := Name;
end;

procedure RestoreShortcut(Name: String);
var
  Obj: IUnknown;
  Flags: DWORD;
begin
  Name := ExpandConstant(Name);
  if SavedShortcut <> Name then
    Exit;

  Obj := CreateComObject(StringToGuid(CLSID_ShellLink));
  IPersistFile(Obj).Load(Name, 2);
  IShellLinkDataList(Obj).GetFlags(Flags);

  if (Flags and SLDF_RUNAS_USER) <> SavedRunAs then
  begin
    IShellLinkDataList(Obj).SetFlags((Flags and (not SLDF_RUNAS_USER)) or SavedRunAs);
    IPersistFile(Obj).Save(Name, True);
  end;

  SavedShortcut := '';
end;

function FindWindowEx(Parent, AfterWindow: HWND; ClassName, WindowName: String): HWND;
  external 'FindWindowExW@user32.dll stdcall';
function OpenProcessToken(Process: THandle; Access: DWORD; var Token: THandle): Boolean;
  external 'OpenProcessToken@advapi32.dll stdcall';
function GetTokenInformation(Token: THandle; InfoClass: DWORD; var Value: DWORD;
  Size: DWORD; var Written: DWORD): Boolean;
  external 'GetTokenInformation@advapi32.dll stdcall';
function GetWindowThreadProcessId(Window: HWND; var ProcessId: Cardinal): Cardinal;
  external 'GetWindowThreadProcessId@user32.dll stdcall';
function OpenProcess(Access: Cardinal; Inherit: Boolean; ProcessId: Cardinal): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function QueryFullProcessImageName(Process: THandle; Flags: Cardinal;
  FileName: String; var Size: Cardinal): Boolean;
  external 'QueryFullProcessImageNameW@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; Timeout: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function ProcessPath(Process: THandle): String;
var
  Size: Cardinal;
begin
  Size := 32768;
  SetLength(Result, Size);
  if QueryFullProcessImageName(Process, 0, Result, Size) then
    SetLength(Result, Size)
  else
    Result := '';
end;

function RunningCopy(Name: String; var ProcessId: Cardinal): THandle;
var
  Locator, Service, Rows: Variant;
  Index: Integer;
  Process: THandle;
  Target: String;
begin
  Result := 0;
  Target := ExpandConstant('{app}\') + Name;
  if not FileExists(Target) then
    Exit;

  Locator := CreateOleObject('WbemScripting.SWbemLocator');
  Service := Locator.ConnectServer('.', 'root\cimv2');
  Rows := Service.ExecQuery('SELECT ProcessId FROM Win32_Process WHERE Name="' + Name + '"');

  for Index := 0 to Rows.Count - 1 do
  begin
    ProcessId := Rows.ItemIndex(Index).ProcessId;
    Process := OpenProcess(SynchronizeProcess or QueryLimitedInformation, False, ProcessId);
    if Process <> 0 then
    begin
      if CompareText(ProcessPath(Process), Target) = 0 then
      begin
        Result := Process;
        Exit;
      end;
      CloseHandle(Process);
    end;
  end;
end;

function TrayForProcess(ProcessId: Cardinal): HWND;
var
  Owner: Cardinal;
begin
  Result := 0;
  repeat
    Result := FindWindowEx(0, Result, 'STATIC', 'ViaBox Tray');
    if Result = 0 then
      Exit;

    if GetWindowThreadProcessId(Result, Owner) <> 0 then
      if Owner = ProcessId then
        Exit;
  until False;
end;

function RequestExit(Process: THandle; ProcessId: Cardinal): Boolean;
var
  Tray: HWND;
  Token: THandle;
  Elevated, Written: DWORD;
begin
  Result := False;
  if WizardSilent then
    Exit;

  Tray := TrayForProcess(ProcessId);
  if Tray = 0 then
    Exit;

  if not OpenProcessToken(Process, $0008, Token) then
    Exit;
  try
    if not GetTokenInformation(Token, 20, Elevated, 4, Written) then
      Exit;
  finally
    CloseHandle(Token);
  end;

  if MsgBox(CustomMessage('CloseRunning'), mbConfirmation,
    MB_YESNO or MB_DEFBUTTON2) <> IDYES then
    Exit;

  if WaitForSingleObject(Process, 0) = 0 then
  begin
    Result := True;
    Exit;
  end;

  if TrayForProcess(ProcessId) <> Tray then
    Exit;
  if not PostMessage(Tray, WM_COMMAND, TrayQuitCommand, 0) then
  begin
    { Windows can block messages from a per-user setup to an elevated app. }
    if MsgBox(CustomMessage('CloseRequired'), mbInformation, MB_OKCANCEL) <> IDOK then
      Exit;
  end;

  if WaitForSingleObject(Process, 30000) <> 0 then
    Exit;

  { Restart Manager cannot relaunch a process closed before its scan, or an elevated app. }
  RestartTarget := ExpandConstant('{app}\viabox.exe');
  RestartElevated := Elevated <> 0;
  Result := True;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Process, Engine: THandle;
  ProcessId, EngineId: Cardinal;
begin
  Result := CustomMessage('CloseRequired');
  Process := RunningCopy('viabox.exe', ProcessId);
  Engine := RunningCopy('sing-box.exe', EngineId);
  try
    if Process <> 0 then
      if not RequestExit(Process, ProcessId) then
        Exit;

    if Engine <> 0 then
      if WaitForSingleObject(Engine, 5000) <> 0 then
        Exit;
  finally
    if Process <> 0 then
      CloseHandle(Process);
    if Engine <> 0 then
      CloseHandle(Engine);
  end;

  Result := '';
end;

procedure RestartRunningCopy;
var
  ProcessId: Cardinal;
  Process: THandle;
  Verb: String;
  ErrorCode: Integer;
begin
  if (RestartTarget = '') or (RestartTarget <> ExpandConstant('{app}\viabox.exe')) then
    Exit;

  Process := RunningCopy('viabox.exe', ProcessId);
  if Process <> 0 then
  begin
    CloseHandle(Process);
    Exit;
  end;

  Verb := 'open';
  if RestartElevated then
    Verb := 'runas';

  if not ShellExecAsOriginalUser(Verb, RestartTarget, '', ExpandConstant('{app}'),
    SW_SHOWNORMAL, ewNoWait, ErrorCode) then
    MsgBox(CustomMessage('RestartFailed'), mbInformation, MB_OK);
end;

procedure CurStepChanged(Step: TSetupStep);
var
  Language: String;
begin
  if Step = ssDone then
    RestartRunningCopy;

  if Step = ssPostInstall then
  begin
    Language := ExpandConstant('{language}');
    StringChangeEx(Language, '_', '-', True);
    if not SaveStringToFile(ExpandConstant('{app}\install-language'),
      AnsiString(Language), False) then
      RaiseException(CustomMessage('LanguageFailed'));
  end;
end;

function InitializeUninstall: Boolean;
var
  Options: TSetupForm;
  DeleteData: TNewCheckBox;
  ConfirmButton, CancelButton: TNewButton;
begin
  DeleteApplicationData := False;
  Result := True;
  if UninstallSilent then
    Exit;

  Options := CreateCustomForm(432, 100, True, True);
  try
    Options.Caption := CustomMessage('UninstallOptions');
    Options.BorderStyle := bsDialog;
    Options.Position := poScreenCenter;

    DeleteData := TNewCheckBox.Create(Options);
    DeleteData.Parent := Options;
    DeleteData.SetBounds(ScaleX(16), ScaleY(16), Options.ClientWidth - ScaleX(32), ScaleY(24));
    DeleteData.Caption := CustomMessage('DeleteData');
    DeleteData.Checked := False;

    ConfirmButton := TNewButton.Create(Options);
    ConfirmButton.Parent := Options;
    ConfirmButton.SetBounds(Options.ClientWidth - ScaleX(188), ScaleY(60), ScaleX(82), ScaleY(24));
    ConfirmButton.Caption := CustomMessage('ContinueButton');
    ConfirmButton.ModalResult := mrOk;
    ConfirmButton.Default := True;

    CancelButton := TNewButton.Create(Options);
    CancelButton.Parent := Options;
    CancelButton.SetBounds(Options.ClientWidth - ScaleX(98), ScaleY(60), ScaleX(82), ScaleY(24));
    CancelButton.Caption := CustomMessage('CancelButton');
    CancelButton.ModalResult := mrCancel;
    CancelButton.Cancel := True;

    Result := Options.ShowModal = mrOk;
    DeleteApplicationData := Result and DeleteData.Checked;
  finally
    Options.Free;
  end;
end;

procedure RemoveStartupTask;
var
  Scheduler, Folder, Tasks, Task, Actions: Variant;
  Index: Integer;
  Name, Executable: String;
begin
  try
    Scheduler := CreateOleObject('Schedule.Service');
    Scheduler.Connect();
    Folder := Scheduler.GetFolder('\');
    Tasks := Folder.GetTasks(0);
    for Index := Tasks.Count downto 1 do
    begin
      Task := Tasks.Item(Index);
      Name := Task.Name;
      if Pos('ViaBox.Logon.', Name) = 1 then
      begin
        Actions := Task.Definition.Actions;
        if Actions.Count = 1 then
        begin
          Executable := Actions.Item(1).Path;
          if CompareText(Executable, ExpandConstant('{app}\viabox.exe')) = 0 then
            Folder.DeleteTask(Name, 0);
        end;
      end;
    end;
  except
    Log('Could not remove the ViaBox startup task: ' + GetExceptionMessage);
  end;
end;

procedure RemoveApplicationData;
var
  LocalData, DataDirectory: String;
  Directory: TFindRec;
  IsReparsePoint: Boolean;
begin
  LocalData := RemoveBackslashUnlessRoot(ExpandFileName(ExpandConstant('{localappdata}')));
  DataDirectory := ExpandFileName(PathCombine(LocalData, 'Viabox'));
  if (LocalData = '') or (CompareText(ExtractFileDir(DataDirectory), LocalData) <> 0) or
    (CompareText(ExtractFileName(DataDirectory), 'Viabox') <> 0) then
  begin
    MsgBox(CustomMessage('ResolveFailed'), mbError, MB_OK);
    Exit;
  end;

  if not FindFirst(DataDirectory, Directory) then
    Exit;
  try
    IsReparsePoint := (Directory.Attributes and $400) <> 0;
  finally
    FindClose(Directory);
  end;
  if IsReparsePoint or not DirExists(DataDirectory) then
  begin
    MsgBox(FmtMessage(CustomMessage('UnsafePath'), [DataDirectory]), mbError, MB_OK);
    Exit;
  end;

  if not DelTree(DataDirectory, True, True, True) then
    MsgBox(FmtMessage(CustomMessage('DeleteFailed'), [DataDirectory]), mbError, MB_OK);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  case Step of
    usUninstall: RemoveStartupTask;
    usPostUninstall:
      if DeleteApplicationData then
        RemoveApplicationData;
  end;
end;
