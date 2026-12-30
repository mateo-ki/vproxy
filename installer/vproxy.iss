#define MyAppName "VProxy"
; 版本号唯一真源 = Cargo.toml 的 version。build.rs 每次编译生成 target\cargo-version.iss
; （里面就一行 `#define MyAppVersion "x.y.z"`），这里 include 进来 —— 安装包文件名、
; "关于"里的版本、卸载列表里的版本从此不会再各说各话。
#if !FileExists("..\\target\\cargo-version.iss")
  #error 找不到 target\cargo-version.iss —— 先跑一次 cargo build --release，再编安装包
#endif
#include "..\target\cargo-version.iss"
#define MyAppPublisher "VProxy"
#define MyAppExeName "vproxy.exe"

[Setup]
AppId={{A660CFA2-3897-4D78-9C52-47D90B9B27F7}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\VProxy
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=admin
UsedUserAreasWarning=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=vproxy-{#MyAppVersion}-windows-x64-setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\assets\app-icon.ico
CloseApplications=yes
RestartApplications=no
UninstallDisplayIcon={app}\{#MyAppExeName}
; 这两个只收纯数字 x.x.x.x（预发布版号带 -beta.N 会让 ISCC 报错），所以用 build.rs
; 另算出来的 MyAppFileVersion；上面 AppVersion 和文件名仍用完整的 MyAppVersion。
VersionInfoVersion={#MyAppFileVersion}
VersionInfoProductName={#MyAppName}
VersionInfoProductVersion={#MyAppFileVersion}

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务:"; Flags: unchecked

[InstallDelete]
Type: files; Name: "{app}\vpn-parser.exe"
Type: files; Name: "{autodesktop}\VPN Parser.lnk"
Type: files; Name: "{group}\VPN Parser.lnk"

[UninstallDelete]
Type: files; Name: "{app}\startup.log"
Type: files; Name: "{app}\*.log"
Type: files; Name: "{app}\*.tmp"
Type: files; Name: "{app}\vpn-parser.exe"
Type: dirifempty; Name: "{app}"

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "启动 {#MyAppName}"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent runascurrentuser

[Code]
var
  PrevAppDirCache: String;

function ReadPrevInstallDir(): String;
begin
  Result := '';
  if RegQueryStringValue(HKEY_LOCAL_MACHINE, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{A660CFA2-3897-4D78-9C52-47D90B9B27F7}_is1', 'InstallLocation', Result) then
    Result := Trim(Result)
  else
    Result := '';
  if Result = '' then
  begin
    if RegQueryStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{A660CFA2-3897-4D78-9C52-47D90B9B27F7}_is1', 'InstallLocation', Result) then
      Result := Trim(Result)
    else
      Result := '';
  end;
  Result := RemoveBackslashUnlessRoot(Result);
end;

procedure StopProcessesInDir(const TargetDir: String);
var
  CleanDir: String;
  EscapedDir: String;
  ResultCode: Integer;
begin
  CleanDir := RemoveBackslashUnlessRoot(Trim(TargetDir));
  if CleanDir = '' then Exit;
  // 拒绝盘符根目录（如 C:\ 或 D:\），避免误杀同盘其他程序
  if (Length(CleanDir) <= 3) and (Copy(CleanDir, 2, 2) = ':\') then Exit;
  EscapedDir := CleanDir;
  StringChangeEx(EscapedDir, '''', '''''', True);
  // 按安装目录前缀精确终止主程序与内核进程，避免按镜像名误杀其他目录下的便携版或开发调试实例；
  // 不加 /T 树杀，防止老程序唤起本安装包时向导自身被连带终止。
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -ExecutionPolicy Bypass -Command "' +
    '$target = (''' + EscapedDir + ''').TrimEnd(''\'') + ''\''; ' +
    '$procs = @(Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($target, [System.StringComparison]::OrdinalIgnoreCase) }); ' +
    'foreach ($p in $procs) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }; ' +
    'Start-Sleep -Milliseconds 250" ',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function InitializeSetup(): Boolean;
begin
  // 必须在安装写入 HKLM 新 InstallLocation 之前缓存历史安装目录；
  // 并优先只停旧版已登记安装目录下的主程序与内核进程。
  PrevAppDirCache := ReadPrevInstallDir();
  if PrevAppDirCache <> '' then
  begin
    StopProcessesInDir(PrevAppDirCache);
  end;
  Result := True;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  // 在 Inno Setup 执行 CloseApplications 文件占用检测前释放目标安装目录句柄
  StopProcessesInDir(ExpandConstant('{app}'));
  Result := '';
end;

procedure InitializeWizard();
begin
  // 将安装向导窗口显式激活并置于前台，避免被老程序退出后前置的浏览器或其他全屏窗口遮挡
  WizardForm.BringToFront();
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  OldAppDir: String;
  NewAppDir: String;
  OldDataDir: String;
  NewDataDir: String;
  ResultCode: Integer;
begin
  if CurStep = ssPostInstall then
  begin
    NewAppDir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
    NewDataDir := AddBackslash(NewAppDir) + 'data';

    // 使用安装前已缓存的历史安装目录（ssPostInstall 时 HKLM InstallLocation 已被新安装覆盖）
    OldAppDir := PrevAppDirCache;

    if (OldAppDir <> '') and DirExists(AddBackslash(OldAppDir) + 'data') then
    begin
      OldDataDir := AddBackslash(OldAppDir) + 'data';
    end
    else
    begin
      OldDataDir := ExpandConstant('{localappdata}\Programs\VPN Parser\data');
    end;

    // 若旧数据目录存在、路径与新目录不同且新应用尚未生成 data 目录，自动全量平滑迁移（/E /I /Y /C /H /R /K）
    if DirExists(OldDataDir) and (CompareText(OldDataDir, NewDataDir) <> 0) and not DirExists(NewDataDir) then
    begin
      Exec(ExpandConstant('{sys}\cmd.exe'), '/c xcopy /E /I /Y /C /H /R /K "' + OldDataDir + '" "' + NewDataDir + '"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    end;

    // 清理历史残留：旧桌面快捷方式、旧开始菜单项、同目录下的旧可执行文件
    DeleteFile(ExpandConstant('{autodesktop}\VPN Parser.lnk'));
    DeleteFile(ExpandConstant('{group}\VPN Parser.lnk'));
    DeleteFile(AddBackslash(NewAppDir) + 'vpn-parser.exe');
    if (OldAppDir <> '') and (CompareText(OldAppDir, NewAppDir) <> 0) then
    begin
      DeleteFile(AddBackslash(OldAppDir) + 'vpn-parser.exe');
      DeleteFile(AddBackslash(OldAppDir) + 'unins000.exe');
      DeleteFile(AddBackslash(OldAppDir) + 'unins000.dat');
    end;

    // 清理旧注册表开机自启项 (VPN Parser -> VProxy 由程序启动自动接管)
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'VPN Parser');
  end;
end;

procedure KillAppDirProcesses();
begin
  // 按安装目录精确结束主程序与残留子内核进程，并短暂等待操作系统释放文件句柄，
  // 防止卸载时被占用导致 vproxy.exe 或 data\kernels\*.exe 删不掉。
  StopProcessesInDir(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  AppDir: String;
  DataDir: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    KillAppDirProcesses();
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    AppDir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
    DataDir := AddBackslash(AppDir) + 'data';
    if DirExists(DataDir) then
    begin
      // 默认保留用户订阅/节点/规则数据（静默卸载亦返回 IDNO），仅在用户明确确认时删除
      if SuppressibleMsgBox(
        '是否同时删除 VProxy 的个人数据目录（包含订阅、节点库与分流规则）？'#13#10 +
        '选择「否」将保留数据，方便日后重装恢复。',
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end;
    RemoveDir(AppDir);
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'VProxy');
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'VPN Parser');
  end;
end;
