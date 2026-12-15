; Instalador do Atrio-camera (Inno Setup 6). Gerado por empacotar.ps1, que passa /DVersao=x.y.z.
; Instala na pasta do usuário: não pede administrador e a atualização automática consegue trocar os
; arquivos. Nenhuma configuração vai junto.

#ifndef Versao
  #error Rode pelo empacotar.ps1
#endif

[Setup]
AppId={{7C2B0E0B-5B0F-4F5C-9B57-3A1D5E6C8A42}
AppName=Atrio-camera
AppVersion={#Versao}
AppVerName=Atrio-camera
AppPublisher=Zambianco
AppPublisherURL=https://github.com/Zambianco/atrio-cameras
VersionInfoVersion={#Versao}
DefaultDirName={localappdata}\Programs\Atrio-camera
; Pasta fixa: a desinstalação apaga as DLLs dela, e não pode pegar arquivos de outra coisa.
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=icone\icone.ico
UninstallDisplayIcon={app}\cameras.exe
OutputDir=pacote
OutputBaseFilename=Instalar-Atrio-camera
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[Tasks]
Name: "desktop"; Description: "Criar atalho na área de trabalho"
Name: "iniciar"; Description: "Abrir o Atrio-camera junto com o Windows"; Flags: unchecked

[Files]
Source: "pacote\Cameras\*"; DestDir: "{app}"; Excludes: "*.toml"; Flags: ignoreversion recursesubdirs

[InstallDelete]
; Desmarcar a opção ao reinstalar também desliga o início automático.
Type: files; Name: "{userstartup}\Atrio-camera.lnk"
; Atalhos com o nome antigo (até a 0.2.1).
Type: files; Name: "{userprograms}\Átrio.lnk"
Type: files; Name: "{userdesktop}\Átrio.lnk"
Type: files; Name: "{userstartup}\Átrio.lnk"

[Icons]
Name: "{userprograms}\Atrio-camera"; Filename: "{app}\cameras.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\Atrio-camera"; Filename: "{app}\cameras.exe"; WorkingDir: "{app}"; Tasks: desktop
Name: "{userstartup}\Atrio-camera"; Filename: "{app}\cameras.exe"; WorkingDir: "{app}"; Tasks: iniciar

[Run]
Filename: "{app}\cameras.exe"; WorkingDir: "{app}"; Description: "Abrir o Atrio-camera agora"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Arquivos que vieram depois, pela atualização automática.
Type: files; Name: "{app}\*.dll"
Type: files; Name: "{app}\gstreamer-1.0\*.dll"
Type: dirifempty; Name: "{app}\gstreamer-1.0"
Type: dirifempty; Name: "{app}"
Type: files; Name: "{localappdata}\Cameras\gstreamer.bin"
Type: files; Name: "{localappdata}\Cameras\registro.txt"
Type: files; Name: "{localappdata}\Cameras\registro-anterior.txt"
Type: files; Name: "{localappdata}\Cameras\atualizacao*.txt"
Type: dirifempty; Name: "{localappdata}\Cameras"

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
begin
  if CurUninstallStep <> usPostUninstall then
    exit;
  { Na desinstalação silenciosa, mantém tudo. }
  if SuppressibleMsgBox('Apagar também as câmeras, visões, PINs e senhas salvas neste PC?' + #13#10#13#10 +
    'Escolha Não se pretende instalar o Atrio-camera de novo.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
  begin
    DelTree(ExpandConstant('{userappdata}\Cameras'), True, True, True);
    { Senha do NVR no Gerenciador de Credenciais (ver config.rs). }
    Exec(ExpandConstant('{sys}\cmdkey.exe'), '/delete:nvr.CamerasHikvision', '', SW_HIDE, ewWaitUntilTerminated, Code);
    Exec(ExpandConstant('{sys}\cmdkey.exe'), '/delete:admin2fa.CamerasHikvision', '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
end;
