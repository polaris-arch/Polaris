LangString launchFailed ${LANG_ENGLISH} "Polaris is installed. Open it from the installation folder."
LangString launchFailed ${LANG_SIMPCHINESE} "Polaris 已安装。请从安装目录打开。"
LangString launchFailed ${LANG_TRADCHINESE} "Polaris 已安裝。請從安裝目錄開啟。"
LangString launchFailed ${LANG_RUSSIAN} "Polaris установлен. Откройте его из папки установки."
LangString launchFailed ${LANG_FARSI} "Polaris نصب شد. آن را از پوشهٔ نصب باز کنید."

!macro PolarisInstallerMessages lang desktop installed maintenance reinstall remove blocked failure data close retry previous
  LangString createDesktop ${lang} "${desktop}"
  LangString alreadyInstalled ${lang} "${installed}"
  LangString chooseMaintenanceOption ${lang} "${maintenance}"
  LangString addOrReinstall ${lang} "${reinstall}"
  LangString uninstallBeforeInstalling ${lang} "${remove}"
  LangString silentDowngrades ${lang} "${blocked}"
  LangString unableToUninstall ${lang} "${failure}"
  LangString deleteAppData ${lang} "${data}"
  LangString closeRunningApp ${lang} "${close}"
  LangString closeAppFirst ${lang} "${retry}"
  LangString removePreviousFirst ${lang} "${previous}"
!macroend

!insertmacro PolarisInstallerMessages ${LANG_ENGLISH} \
  "Create a desktop shortcut" "Polaris is already installed" "Choose how to continue." \
  "Install over the existing copy" "Uninstall before installing" \
  "A newer version of Polaris is installed. To continue, run setup interactively and remove the existing version first." \
  "The previous installation could not be removed." "Delete application data" \
  "Polaris is running. Select OK to close it and continue." "Close Polaris and run setup again." \
  "Remove the existing installation before continuing."

!insertmacro PolarisInstallerMessages ${LANG_SIMPCHINESE} \
  "创建桌面快捷方式" "已安装 Polaris" "请选择如何继续。" \
  "覆盖安装" "卸载后再安装" "已安装较新版本。请打开安装界面并先卸载现有版本。" \
  "无法卸载现有版本。" "删除应用数据" \
  "Polaris 正在运行。点击「确定」关闭后继续。" "请先退出 Polaris，再重试。" \
  "请先卸载现有版本，再继续安装。"

!insertmacro PolarisInstallerMessages ${LANG_TRADCHINESE} \
  "建立桌面捷徑" "已安裝 Polaris" "請選擇如何繼續。" \
  "覆蓋安裝" "解除安裝後再安裝" "已安裝較新版本。請開啟安裝介面並先解除安裝現有版本。" \
  "無法解除安裝現有版本。" "刪除應用程式資料" \
  "Polaris 正在執行。按一下「確定」關閉後繼續。" "請先結束 Polaris，再試一次。" \
  "請先解除安裝現有版本，再繼續安裝。"

!insertmacro PolarisInstallerMessages ${LANG_RUSSIAN} \
  "Создать ярлык на рабочем столе" "Polaris уже установлен" "Выберите, как продолжить." \
  "Установить поверх текущей версии" "Удалить перед установкой" \
  "Установлена более новая версия Polaris. Запустите установщик с интерфейсом и сначала удалите текущую версию." \
  "Не удалось удалить текущую версию." "Удалить данные приложения" \
  "Polaris запущен. Нажмите «ОК», чтобы закрыть его и продолжить." "Закройте Polaris и повторите попытку." \
  "Удалите текущую версию перед продолжением установки."
