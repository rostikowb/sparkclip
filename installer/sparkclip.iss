; SparkClip Windows 11 Installer (Inno Setup 6)
; Compiles cleanly on GitHub Actions windows-latest (`iscc /DAppVersion=0.1.0 installer/sparkclip.iss`).

#ifndef AppVersion
  #define AppVersion "0.2.0"
#endif

#define AppName "SparkClip"
#define AppPublisher "SparkClip Contributors"
#define AppURL "https://github.com/rostikowb/sparkclip"
#define AppExeName "sparkclip.exe"

[Setup]
AppId={{8D6B4F7A-9C1E-42B1-9F60-4C6B7E52A8D1}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}/issues
AppUpdatesURL={#AppURL}/releases
DefaultDirName={localappdata}\Programs\SparkClip
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\dist
OutputBaseFilename=SparkClip-Setup-v{#AppVersion}
SetupIconFile=..\assets\sparkclip.ico
UninstallDisplayIcon={app}\{#AppExeName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=force
RestartApplications=yes
ShowLanguageDialog=auto
UsePreviousAppDir=yes
UsePreviousTasks=yes
UsePreviousLanguage=yes

[Languages]
; English MUST be first so it is the default installer language
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "ukrainian"; MessagesFile: "compiler:Languages\Ukrainian.isl"
Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"
Name: "polish"; MessagesFile: "compiler:Languages\Polish.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "portuguese"; MessagesFile: "compiler:Languages\Portuguese.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"
Name: "czech"; MessagesFile: "compiler:Languages\Czech.isl"
Name: "danish"; MessagesFile: "compiler:Languages\Danish.isl"
Name: "dutch"; MessagesFile: "compiler:Languages\Dutch.isl"
Name: "finnish"; MessagesFile: "compiler:Languages\Finnish.isl"
Name: "norwegian"; MessagesFile: "compiler:Languages\Norwegian.isl"

[CustomMessages]
english.AutoStart=Start SparkClip automatically with Windows (recommended)
ukrainian.AutoStart=Запускати SparkClip разом із Windows (рекомендовано)
chinesesimplified.AutoStart=随 Windows 启动自动运行 SparkClip（推荐）
polish.AutoStart=Uruchamiaj SparkClip automatycznie z systemem Windows (zalecane)
german.AutoStart=SparkClip automatisch mit Windows starten (empfohlen)
spanish.AutoStart=Iniciar SparkClip automáticamente con Windows (recomendado)
french.AutoStart=Démarrer SparkClip automatiquement avec Windows (recommandé)
portuguese.AutoStart=Iniciar o SparkClip automaticamente com o Windows (recomendado)
brazilianportuguese.AutoStart=Iniciar o SparkClip automaticamente com o Windows (recomendado)
italian.AutoStart=Avvia SparkClip automaticamente con Windows (consigliato)
japanese.AutoStart=Windows 起動時に SparkClip を自動起動する（推奨）
turkish.AutoStart=SparkClip'i Windows ile otomatik başlat (önerilen)
czech.AutoStart=Spustit SparkClip automaticky s Windows (doporučeno)
danish.AutoStart=Start SparkClip automatisk med Windows (anbefales)
dutch.AutoStart=SparkClip automatisch starten met Windows (aanbevolen)
finnish.AutoStart=Käynnistä SparkClip automaattisesti Windowsin kanssa (suositus)
norwegian.AutoStart=Start SparkClip automatisk med Windows (anbefalt)

english.ElevatedMode=Work in Administrator windows (intercept Win+V over Task Manager / Admin apps — asks UAC once)
ukrainian.ElevatedMode=Працювати у вікнах Адміністратора (Win+V поверх Argus / Task Manager — разовий запит UAC)
chinesesimplified.ElevatedMode=在管理员窗口中生效（可在任务管理器/管理员应用中拦截 Win+V — 仅需一次 UAC 授权）
polish.ElevatedMode=Działaj w oknach administratora (przechwytuj Win+V nad Menedżerem zadań — jednorazowy monit UAC)
german.ElevatedMode=In Administratorfenstern aktiv (Win+V über Task-Manager/Admin-Apps abfangen — einmalige UAC-Abfrage)
spanish.ElevatedMode=Funcionar en ventanas de administrador (interceptar Win+V sobre Administrador de tareas — pide UAC una vez)
french.ElevatedMode=Fonctionner dans les fenêtres administrateur (intercepter Win+V sur le Gestionnaire des tâches — une invite UAC)
portuguese.ElevatedMode=Funcionar em janelas de administrador (intercetar Win+V sobre Gestor de Tarefas — pede UAC uma vez)
brazilianportuguese.ElevatedMode=Funcionar em janelas de administrador (interceptar Win+V sobre Gerenciador de Tarefas — pede UAC uma vez)
italian.ElevatedMode=Funziona nelle finestre amministratore (intercetta Win+V su Gestione attività — richiede UAC una volta)
japanese.ElevatedMode=管理者ウィンドウで動作する（タスクマネージャー等で Win+V を有効化 — UAC を一度だけ要求）
turkish.ElevatedMode=Yönetici pencerelerinde çalış (Görev Yöneticisi üzerinde Win+V yakala — tek seferlik UAC ister)
czech.ElevatedMode=Fungovat v oknech správce (zachytit Win+V nad Správcem úloh — jedna výzva UAC)
danish.ElevatedMode=Fungér i administratorvinduer (opfang Win+V over Jobliste — spørger UAC én gang)
dutch.ElevatedMode=Werk in beheerdersvensters (onderschep Win+V boven Taakbeheer — vraagt eenmaal UAC)
finnish.ElevatedMode=Toimi järjestelmänvalvojan ikkunoissa (kaappaa Win+V Tehtävienhallinnan päällä — kysyy UAC kerran)
norwegian.ElevatedMode=Fungerer i administratorvinduer (fang Win+V over Oppgavebehandling — ber om UAC én gang)

english.DisableWinClip=Disable built-in Windows Win+V history (saves up to hundreds of MB of RAM)
ukrainian.DisableWinClip=Вимкнути вбудовану історію Windows Win+V (економить до сотень МБ RAM)
chinesesimplified.DisableWinClip=禁用 Windows 内置 Win+V 剪贴板历史（可节省高达数百 MB 内存）
polish.DisableWinClip=Wyłącz wbudowaną historię Windows Win+V (oszczędza nawet setki MB RAM)
german.DisableWinClip=Integrierten Windows-Verlauf Win+V deaktivieren (spart bis zu Hunderte MB RAM)
spanish.DisableWinClip=Desactivar el historial integrado Win+V de Windows (ahorra hasta cientos de MB de RAM)
french.DisableWinClip=Désactiver l'historique Win+V intégré de Windows (économise jusqu'à des centaines de Mo de RAM)
portuguese.DisableWinClip=Desativar o histórico integrado Win+V do Windows (poupa até centenas de MB de RAM)
brazilianportuguese.DisableWinClip=Desativar o histórico integrado Win+V do Windows (economiza até centenas de MB de RAM)
italian.DisableWinClip=Disattiva la cronologia integrata Win+V di Windows (risparmia fino a centinaia di MB di RAM)
japanese.DisableWinClip=Windows 標準の Win+V 履歴を無効化（最大数百 MB の RAM を節約）
turkish.DisableWinClip=Yerleşik Windows Win+V geçmişini devre dışı bırak (yüzlerce MB'a kadar RAM tasarrufu sağlar)
czech.DisableWinClip=Vypnout vestavěnou historii Windows Win+V (šetří až stovky MB RAM)
danish.DisableWinClip=Deaktivér indbygget Windows Win+V-historik (sparer op til hundredvis af MB RAM)
dutch.DisableWinClip=Ingebouwde Windows Win+V-geschiedenis uitschakelen (bespaart tot honderden MB RAM)
finnish.DisableWinClip=Poista Windowsin sisäänrakennettu Win+V-historia käytöstä (säästää jopa satoja MB RAM-muistia)
norwegian.DisableWinClip=Deaktiver innebygd Windows Win+V-historikk (sparer opptil hundrevis av MB RAM)

english.StartMenuIcon=Create a Start Menu shortcut
ukrainian.StartMenuIcon=Створити ярлик у меню «Пуск»
chinesesimplified.StartMenuIcon=创建「开始」菜单快捷方式
polish.StartMenuIcon=Utwórz skrót w menu Start
german.StartMenuIcon=Verknüpfung im Startmenü erstellen
spanish.StartMenuIcon=Crear acceso directo en el menú Inicio
french.StartMenuIcon=Créer un raccourci dans le menu Démarrer
portuguese.StartMenuIcon=Criar atalho no menu Iniciar
brazilianportuguese.StartMenuIcon=Criar atalho no menu Iniciar
italian.StartMenuIcon=Crea collegamento nel menu Start
japanese.StartMenuIcon=スタートメニューにショートカットを作成
turkish.StartMenuIcon=Başlat menüsünde kısayol oluştur
czech.StartMenuIcon=Vytvořit zástupce v nabídce Start
danish.StartMenuIcon=Opret genvej i Start-menuen
dutch.StartMenuIcon=Snelkoppeling in Startmenu maken
finnish.StartMenuIcon=Luo pikakuvake Käynnistä-valikkoon
norwegian.StartMenuIcon=Opprett snarvei i Start-menyen

english.DesktopIcon=Create a Desktop shortcut
ukrainian.DesktopIcon=Створити ярлик на робочому столі
chinesesimplified.DesktopIcon=创建桌面快捷方式
polish.DesktopIcon=Utwórz skrót na pulpicie
german.DesktopIcon=Desktop-Verknüpfung erstellen
spanish.DesktopIcon=Crear acceso directo en el escritorio
french.DesktopIcon=Créer un raccourci sur le Bureau
portuguese.DesktopIcon=Criar atalho no ambiente de trabalho
brazilianportuguese.DesktopIcon=Criar atalho na área de trabalho
italian.DesktopIcon=Crea collegamento sul desktop
japanese.DesktopIcon=デスクトップにショートカットを作成
turkish.DesktopIcon=Masaüstünde kısayol oluştur
czech.DesktopIcon=Vytvořit zástupce na ploše
danish.DesktopIcon=Opret genvej på skrivebordet
dutch.DesktopIcon=Snelkoppeling op bureaublad maken
finnish.DesktopIcon=Luo pikakuvake työpöydälle
norwegian.DesktopIcon=Opprett snarvei på skrivebordet

english.LaunchAfter=Launch SparkClip now
ukrainian.LaunchAfter=Запустити SparkClip зараз
chinesesimplified.LaunchAfter=立即启动 SparkClip
polish.LaunchAfter=Uruchom SparkClip teraz
german.LaunchAfter=SparkClip jetzt starten
spanish.LaunchAfter=Iniciar SparkClip ahora
french.LaunchAfter=Lancer SparkClip maintenant
portuguese.LaunchAfter=Iniciar o SparkClip agora
brazilianportuguese.LaunchAfter=Iniciar o SparkClip agora
italian.LaunchAfter=Avvia SparkClip ora
japanese.LaunchAfter=今すぐ SparkClip を起動
turkish.LaunchAfter=SparkClip'i şimdi başlat
czech.LaunchAfter=Spustit SparkClip nyní
danish.LaunchAfter=Start SparkClip nu
dutch.LaunchAfter=SparkClip nu starten
finnish.LaunchAfter=Käynnistä SparkClip nyt
norwegian.LaunchAfter=Start SparkClip nå

english.DeleteUserData=Do you also want to remove your saved clipboard history and settings?
ukrainian.DeleteUserData=Видалити також збережену історію буфера та налаштування?
chinesesimplified.DeleteUserData=是否同时删除已保存的剪贴板历史记录和设置？
polish.DeleteUserData=Czy chcesz również usunąć zapisaną historię schowka i ustawienia?
german.DeleteUserData=Möchten Sie auch den gespeicherten Zwischenablageverlauf und die Einstellungen löschen?
spanish.DeleteUserData=¿También deseas eliminar el historial del portapapeles y la configuración guardados?
french.DeleteUserData=Voulez-vous également supprimer votre historique du presse-papiers et vos paramètres enregistrés ?
portuguese.DeleteUserData=Pretende também remover o histórico da área de transferência e as definições guardadas?
brazilianportuguese.DeleteUserData=Deseja também remover o histórico da área de transferência e as configurações salvas?
italian.DeleteUserData=Vuoi eliminare anche la cronologia degli appunti e le impostazioni salvate?
japanese.DeleteUserData=保存されたクリップボード履歴と設定も削除しますか？
turkish.DeleteUserData=Kaydedilen pano geçmişini ve ayarları da silmek istiyor musunuz?
czech.DeleteUserData=Chcete také odstranit uloženou historii schránky a nastavení?
danish.DeleteUserData=Vil du også fjerne din gemte udklipsholderhistorik og indstillinger?
dutch.DeleteUserData=Wilt u ook uw opgeslagen klembordgeschiedenis en instellingen verwijderen?
finnish.DeleteUserData=Haluatko poistaa myös tallennetun leikepöytähistorian ja asetukset?
norwegian.DeleteUserData=Vil du også fjerne lagret utklippstavlehistorikk og innstillinger?

[Tasks]
Name: "autostart"; Description: "{cm:AutoStart}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "disablewinclip"; Description: "{cm:DisableWinClip}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "elevatedmode"; Description: "{cm:ElevatedMode}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startmenu"; Description: "{cm:StartMenuIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\dist\sparkclip.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: startmenu
Name: "{userdesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "SparkClip"; ValueData: """{app}\{#AppExeName}"" --minimized"; Flags: uninsdeletevalue; Tasks: autostart and not elevatedmode
Root: HKCU; Subkey: "Software\Microsoft\Clipboard"; ValueType: dword; ValueName: "EnableClipboardHistory"; ValueData: "0"; Tasks: disablewinclip

[Run]
Filename: "{app}\{#AppExeName}"; Parameters: "--install-elevated-task"; Verb: "runas"; Flags: shellexec waituntilterminated skipifsilent; Tasks: elevatedmode
Filename: "schtasks.exe"; Parameters: "/Run /TN ""SparkClipElevated"""; Description: "{cm:LaunchAfter}"; Flags: runhidden nowait postinstall skipifsilent; Tasks: elevatedmode; Check: IsElevatedTaskInstalled
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchAfter}"; Flags: nowait postinstall skipifsilent; Check: not IsElevatedTaskInstalled
Filename: "schtasks.exe"; Parameters: "/Run /TN ""SparkClipElevated"""; Flags: runhidden nowait skipifnotsilent; Check: IsElevatedTaskInstalled
Filename: "{app}\{#AppExeName}"; Parameters: "--minimized"; Flags: nowait skipifnotsilent; Check: not IsElevatedTaskInstalled

[Code]
function IsElevatedTaskInstalled: Boolean;
var
  ResultCode: Integer;
begin
  Result := Exec('schtasks.exe', '/Query /TN "SparkClipElevated"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) and (ResultCode = 0);
end;

{ English is also Setup's fallback. Unless /LANG was supplied, defer to the app
  on Windows UI languages not covered by [Languages]. The low 10 bits of a
  LANGID identify the primary language. }
function IsEnglishFallback: Boolean;
var
  UiLang, PrimaryLanguage: Integer;
begin
  UiLang := GetUILanguage;
  PrimaryLanguage := UiLang and $3FF;
  Result := (ExpandConstant('{param:LANG|}') = '') and
    (PrimaryLanguage <> $09) and (PrimaryLanguage <> $22) and
    (UiLang <> $0804) and (UiLang <> $1004) and
    (PrimaryLanguage <> $15) and (PrimaryLanguage <> $07) and (PrimaryLanguage <> $0A) and
    (PrimaryLanguage <> $0C) and (PrimaryLanguage <> $16) and (PrimaryLanguage <> $10) and
    (PrimaryLanguage <> $11) and (PrimaryLanguage <> $1F) and (PrimaryLanguage <> $05) and
    (PrimaryLanguage <> $06) and (PrimaryLanguage <> $13) and (PrimaryLanguage <> $0B) and
    (PrimaryLanguage <> $14);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  CfgDir, CfgFile, LangCode, StartupVal, TomlText: string;
  PrevClipVal: Cardinal;
begin
  if (CurStep = ssInstall) and WizardIsTaskSelected('disablewinclip') then
  begin
    { 3-state tracking: 0 = was disabled, 1 = was enabled, 2 = registry value did not exist }
    if not RegValueExists(HKEY_CURRENT_USER, 'Software\SparkClip\Install', 'PrevWinClipHistory') then
    begin
      if RegQueryDWordValue(HKEY_CURRENT_USER, 'Software\Microsoft\Clipboard', 'EnableClipboardHistory', PrevClipVal) then
        RegWriteDWordValue(HKEY_CURRENT_USER, 'Software\SparkClip\Install', 'PrevWinClipHistory', PrevClipVal)
      else
        RegWriteDWordValue(HKEY_CURRENT_USER, 'Software\SparkClip\Install', 'PrevWinClipHistory', 2);
    end;
    RegWriteDWordValue(HKEY_CURRENT_USER, 'Software\SparkClip\Install', 'DisabledWinClip', 1);
  end;

  if CurStep = ssPostInstall then
  begin
    CfgDir := ExpandConstant('{userappdata}\SparkClip');
    CfgFile := CfgDir + '\config.toml';
    { Only create initial config.toml on true fresh install (never overwrite missing config when history.db exists) }
    if (not FileExists(CfgFile)) and (not FileExists(ExpandConstant('{localappdata}\SparkClip\history.db'))) then
    begin
      ForceDirectories(CfgDir);
      if ActiveLanguage = 'ukrainian' then
        LangCode := 'uk'
      else if ActiveLanguage = 'chinesesimplified' then
        LangCode := 'zh'
      else if ActiveLanguage = 'polish' then
        LangCode := 'pl'
      else if ActiveLanguage = 'german' then
        LangCode := 'de'
      else if ActiveLanguage = 'spanish' then
        LangCode := 'es'
      else if ActiveLanguage = 'french' then
        LangCode := 'fr'
      else if (ActiveLanguage = 'portuguese') or (ActiveLanguage = 'brazilianportuguese') then
        LangCode := 'pt'
      else if ActiveLanguage = 'italian' then
        LangCode := 'it'
      else if ActiveLanguage = 'japanese' then
        LangCode := 'ja'
      else if ActiveLanguage = 'turkish' then
        LangCode := 'tr'
      else if ActiveLanguage = 'czech' then
        LangCode := 'cs'
      else if ActiveLanguage = 'danish' then
        LangCode := 'da'
      else if ActiveLanguage = 'dutch' then
        LangCode := 'nl'
      else if ActiveLanguage = 'finnish' then
        LangCode := 'fi'
      else if ActiveLanguage = 'norwegian' then
        LangCode := 'nb'
      else if IsEnglishFallback then
        LangCode := ''
      else
        LangCode := 'en';
      if WizardIsTaskSelected('autostart') then
        StartupVal := 'true'
      else
        StartupVal := 'false';
      TomlText := 'startup = ' + StartupVal + #13#10;
      if LangCode <> '' then
        TomlText := 'lang = "' + LangCode + '"' + #13#10 + TomlText;
      SaveStringToFile(CfgFile, TomlText, False);
    end;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Msg: string;
  ResultCode: Integer;
  DisabledByUs, PrevClipVal, CurClipVal: Cardinal;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    { Remove optional elevated Task Scheduler task if the user enabled it }
    Exec('schtasks.exe', '/Delete /TN "SparkClipElevated" /F', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    { Restore prior Windows clipboard history state ONLY if SparkClip disabled it and it is still 0 }
    if RegQueryDWordValue(HKEY_CURRENT_USER, 'Software\SparkClip\Install', 'DisabledWinClip', DisabledByUs) and (DisabledByUs = 1) then
    begin
      if RegQueryDWordValue(HKEY_CURRENT_USER, 'Software\Microsoft\Clipboard', 'EnableClipboardHistory', CurClipVal) and (CurClipVal = 0) then
      begin
        if RegQueryDWordValue(HKEY_CURRENT_USER, 'Software\SparkClip\Install', 'PrevWinClipHistory', PrevClipVal) then
        begin
          if PrevClipVal = 1 then
            RegWriteDWordValue(HKEY_CURRENT_USER, 'Software\Microsoft\Clipboard', 'EnableClipboardHistory', 1)
          else if PrevClipVal = 2 then
            RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Clipboard', 'EnableClipboardHistory');
        end;
      end;
    end;
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\SparkClip\Install', 'DisabledWinClip');
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\SparkClip\Install', 'PrevWinClipHistory');
    if not UninstallSilent then
    begin
      Msg := CustomMessage('DeleteUserData');
      if MsgBox(Msg, mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      begin
        DelTree(ExpandConstant('{localappdata}\SparkClip'), True, True, True);
        DelTree(ExpandConstant('{userappdata}\SparkClip'), True, True, True);
      end;
    end;
  end;
end;
