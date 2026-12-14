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
RestartApplications=no

LanguageDetectionMethod=uilanguage
ShowLanguageDialog=yes
UsePreviousLanguage=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zh_CN"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[CustomMessages]
en.CloseRunning=ViaBox is running. Setup will exit ViaBox and temporarily interrupt proxy connections. Continue?
zh_CN.CloseRunning=ViaBox 正在运行，继续安装将退出 ViaBox 并暂时中断代理连接。是否继续？
en.CloseRequired=ViaBox is still running. Exit ViaBox from the system tray before continuing.
zh_CN.CloseRequired=ViaBox 仍在运行，请从系统托盘退出 ViaBox 后继续安装。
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
  { Matches QUIT_COMMAND in viabox-app/src/tray.rs. }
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
  DeleteApplicationData: Boolean;
  SavedShortcut: String;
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

function FindWindow(ClassName, WindowName: String): HWND;
  external 'FindWindowW@user32.dll stdcall';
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

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Tray: HWND;
  ProcessId, Size: Cardinal;
  Process: THandle;
  Image: String;
begin
  Result := '';
  Tray := FindWindow('STATIC', 'ViaBox Tray');
  if Tray = 0 then
    Exit;

  Result := CustomMessage('CloseRequired');
  if GetWindowThreadProcessId(Tray, ProcessId) = 0 then
    Exit;
  Process := OpenProcess(SynchronizeProcess or QueryLimitedInformation, False, ProcessId);
  if Process = 0 then
    Exit;
  try
    Size := 32768;
    SetLength(Image, Size);
    if not QueryFullProcessImageName(Process, 0, Image, Size) then
      Exit;
    SetLength(Image, Size);
    if CompareText(ExtractFileName(Image), 'viabox.exe') <> 0 then
      Exit;

    if WizardSilent then
      Exit;
    if MsgBox(CustomMessage('CloseRunning'), mbConfirmation,
      MB_YESNO or MB_DEFBUTTON2) <> IDYES then
      Exit;

    { Use the tray's Exit action so the backend restores the system proxy. }
    if WaitForSingleObject(Process, 0) <> 0 then
    begin
      if not PostMessage(Tray, WM_COMMAND, TrayQuitCommand, 0) then
        Exit;
      if WaitForSingleObject(Process, 15000) <> 0 then
        Exit;
    end;
    Result := '';
  finally
    CloseHandle(Process);
  end;
end;

procedure CurStepChanged(Step: TSetupStep);
var
  Language: String;
begin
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
