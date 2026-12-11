; Milora 按用户安装的 Inno Setup 脚本。
;
; 构建前准备：
;   1. app\target\release\milora.exe（cargo build --release）
;   2. tools\xerj\xerj.exe（从 ~\.local\bin\xerj.exe 复制）
;   3. models\*.gguf 不打包，首次启动在界面里下载
;
; 编译：iscc installer\milora.iss
; 产物：dist\Milora-Setup-0.1.0.exe

#define AppName "Milora"
#define AppVersion "0.1.0"
#define AppPublisher "Milora"
#define AppExe "milora.exe"

[Setup]
AppId={{7C6B5D1E-2A44-4C7E-9F3B-1D8E6A0B4C21}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\Milora
DefaultGroupName=Milora
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=Milora-Setup-{#AppVersion}
Compression=lzma2
SolidCompression=no
WizardStyle=modern
SetupIconFile=..\app\assets\milora.ico
UninstallDisplayIcon={app}\{#AppExe}
; 应用启动时创建同名互斥量；安装/卸载会提示先退出。
AppMutex=Local\Milora.SingleInstance
CloseApplications=force
RestartApplications=no

[Files]
Source: "..\app\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\models.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "kb.toml"; DestDir: "{app}"; Flags: onlyifdoesntexist
Source: "..\app\assets\milora.ico"; DestDir: "{app}\assets"; Flags: ignoreversion

; xerj 与 llama.cpp 的运行文件必须保持同级目录结构。
Source: "..\tools\xerj\xerj.exe"; DestDir: "{app}\tools\xerj"; Flags: ignoreversion
Source: "..\tools\llama.cpp\*"; DestDir: "{app}\tools\llama.cpp"; Flags: recursesubdirs createallsubdirs ignoreversion

; OCR 模型与当前平台的 PDFium；其他平台库仍留在仓库里。
Source: "..\models\ocr\*"; DestDir: "{app}\models\ocr"; Flags: recursesubdirs createallsubdirs ignoreversion
Source: "..\models\pdfium\win-x64\*"; DestDir: "{app}\models\pdfium\win-x64"; Flags: recursesubdirs createallsubdirs ignoreversion
Source: "..\models\pdfium\LICENSE"; DestDir: "{app}\models\pdfium"; Flags: ignoreversion
Source: "..\models\pdfium\README.md"; DestDir: "{app}\models\pdfium"; Flags: ignoreversion
Source: "..\models\pdfium\SHA256SUMS"; DestDir: "{app}\models\pdfium"; Flags: ignoreversion
Source: "..\models\pdfium\licenses\*"; DestDir: "{app}\models\pdfium\licenses"; Flags: recursesubdirs createallsubdirs ignoreversion

[Dirs]
Name: "{app}\kb"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Icons]
Name: "{group}\Milora"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; IconFilename: "{app}\assets\milora.ico"
Name: "{autodesktop}\Milora"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; IconFilename: "{app}\assets\milora.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "Launch Milora"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\.tmp"
Type: filesandordirs; Name: "{app}\.kb-data"
Type: files; Name: "{app}\milora.db"
Type: files; Name: "{app}\milora.db-wal"
Type: files; Name: "{app}\milora.db-shm"

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Answer: Integer;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    // 静默卸载（/VERYSILENT）不弹窗，默认保留知识库与模型。
    if UninstallSilent then
      Exit;
    Answer := MsgBox(
      'Also delete your imported documents, index data and downloaded models?' + #13#10 +
      'Choose No to keep them for a future reinstall.',
      mbConfirmation, MB_YESNO);
    if Answer = IDYES then
    begin
      DelTree(ExpandConstant('{app}\kb'), True, True, True);
      DelTree(ExpandConstant('{app}\.kb-data'), True, True, True);
      DelTree(ExpandConstant('{app}\models'), True, True, True);
      DeleteFile(ExpandConstant('{app}\milora.db'));
      DeleteFile(ExpandConstant('{app}\milora.db-wal'));
      DeleteFile(ExpandConstant('{app}\milora.db-shm'));
    end;
  end;
end;
