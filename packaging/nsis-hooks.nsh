; The installer producer binds POLARIS_NATIVE_CLEANER_PAYLOAD to its staged resources.
!ifndef POLARIS_NATIVE_CLEANER_PAYLOAD
  !error "The staged Polaris cleaner is required"
!endif

!define POLARIS_AUTOSTART_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
Var PolarisAutoStartPreviousDir

; Polaris NSIS 安装/卸载钩子 —— 安装/卸载动文件前结束映像位于本安装目录内的内核进程；
; 安装前清旧资源；安装成功后归一化运行形态；卸载时清外置到 ProgramData 的提权 helper 服务。
;
; 原生 NSIS 安装模板由 product.json 中的 installerHooks 引入本文件。
; 移植自 上游 `build/installer.nsh` 的 `customUnInstall`（同一失败面、同一提权手法）。
;
; Polaris 在运行时把 LocalSystem 服务 PolarisHelper 和辅助文件安装到 C:\ProgramData\Polaris。
; 升级或覆盖时保留它们。安装器需移除旧版时传 /UPDATE，跳过外置 Helper 与用户数据清理。
; 普通卸载移除应用，只有勾选「删除应用数据」时才由 Section Uninstall 删除本用户数据。
; POSTUNINSTALL 从卸载器自身提取固定用途的 cleaner，保持程序和祖先句柄后经 UAC 执行。
; cleaner 在受保护目录中核对对象归属并按句柄删除。拒绝或部分失败会记录在卸载详情中。
;
; 提权边界：安装与卸载请求 currentUser；此文件只负责本安装的资源和已确认的外置 Helper。
; 如果将来引入 perMachine，存量用户的卸载项、快捷方式、自启和文件仍交该用户处理。
; 提权进程不得读用户可写的 UninstallString 后执行，也不得对用户可写目录执行 RMDir /r。
; NSIS 的 $LOCALAPPDATA 在 all 上下文映射到 ProgramData，不能作为用户安装目录的依据。
; 卸载旧 per-user 副本可能移除正在使用的 Helper，下一次 TUN 启动需重新获得安装授权。
;
; 本文件在 NSIS 加载各 MUI_LANGUAGE 前引入。钩子详情按运行时 LCID 选择五语，
; Farsi 的 LCID 为 1065，标准 RTL 布局来自 NSIS，定制消息在 nsis-languages/Farsi.nsh。
!macro PolarisSelectLang OUT EN ZHCN ZHTW RU FA
  StrCpy ${OUT} "${EN}"
  ${If} $LANGUAGE == 2052
    StrCpy ${OUT} "${ZHCN}"
  ${ElseIf} $LANGUAGE == 1028
    StrCpy ${OUT} "${ZHTW}"
  ${ElseIf} $LANGUAGE == 1049
    StrCpy ${OUT} "${RU}"
  ${ElseIf} $LANGUAGE == 1065
    StrCpy ${OUT} "${FA}"
  ${EndIf}
!macroend

; ── 安装/卸载动文件前：结束映像位于本安装目录内的内核进程 ─────────────────────────
;
; 内核 `sing-box.exe` 直接从安装目录运行（`$INSTDIR\_up_\resources\win\`；被安装器覆盖的便携目录
; 则是 `$INSTDIR\resources\win\`）。Windows 不允许改写或删除一个正在运行的映像文件，于是只要
; 还有一份内核活着：
;   · 安装/升级：模板逐文件 `File /a` 覆盖到 `sing-box.exe` 时打不开目标 —— 交互安装弹
;     「无法写入文件」的中止/重试/忽略框；选忽略则装出「新应用 + 旧内核」。
;   · 卸载：模板逐文件 `Delete` 对它静默失败，随后的 `RMDir` 因目录非空逐级失败 ⇒ 卸载项已从
;     「应用和功能」消失，盘上却留着内核文件与半棵目录树。
;
; 什么时候会有活着的内核：
;   · 应用内更新 / 应用内「完全卸载」先确认所有内核收口才交给安装器，这两条路径上正常没有。
;   · **用户直接运行安装包，或从「设置 / 控制面板」卸载，而应用正开着代理** —— 模板会结束主程序
;     （见下）。应用侧已用作业对象保证主程序退出时内核结束；本钩子兜底处理旧版本遗留、作业对象
;     创建失败或被强制脱离的情形。
;   · 旧版本（没有作业对象）在上一会话异常退出后留下的孤儿内核。
;   经提权 helper 以 SYSTEM 起的那一份不在其列：它的映像在 `C:\ProgramData\Polaris\core\`，
;   不占安装目录里的任何文件，本宏也不碰它。
;
; 两条 PRE 钩子先由 Restart Manager 关闭当前安装的主程序，再扫残留内核，最后动文件。
; 若先结束内核，仍存活的主程序可能重新启动内核。
;
; ── 判据：完整映像路径，不是进程名 ──
; 用户完全可能自己另跑着一份 sing-box。只结束同时满足下面三条的进程：
;   1. 映像文件名是 `sing-box.exe`（进程枚举只按名称筛选候选，完整路径才决定归属）；
;   2. 映像完整路径规范化后，**不分大小写地**以 `<规范化后的 $INSTDIR>\` 为前缀（尾部分隔符先去掉
;      再补一个，所以 `…\Polaris` 不会匹配 `…\Polaris Beta\`）；
;   3. 前缀之后余下的部分恰为 `_up_\resources\win\sing-box.exe` 或 `resources\win\sing-box.exe`
;      —— 内核在安装目录下只会从这两个位置运行（后者是旧版裸 resources 布局与被安装器覆盖的便携
;      目录）。只用前缀不够：用户把应用直接装进一个公共父目录时，同目录下别的软件自带的 sing-box
;      也会满足前缀。
; 规范化 = 去掉 `\\?\` / `\\?\UNC\` 前缀后过 `GetFullPath`（斜杠方向、重复分隔符、`.`/`..` 段）。
; `$INSTDIR` 是卷根（盘符根，或 UNC 共享根）时整条跳过。
;
; Native predicate and original-process custody live in windows-cleaner/src/windows/sweep.rs.
; Shared 55-case path data and seven-operator inverse guards live in scripts/lib/nsis-core-sweep.mjs.
; The held process HANDLE's exact image and FILETIME birth are revalidated before TerminateProcess,
; followed by a 5-second same-handle exit wait. No process-name/PID-only termination is allowed.
; Each PRE extracts its own embedded GUI PE before invoking it with literal UTF16 environment data.
; A 30-second nsExec timeout or any nonzero/error result warns and continues; this is not a cleanup receipt.
; No PowerShell policy, UAC, SCM, ProgramData core or user configuration is changed by this role.
!macro PolarisStopInstalledCores
  Push $R4
  Push $R6
  Push $R8
  Push $R9

  !insertmacro PolarisSelectLang $R8 \
    "Stopping Polaris core processes started from this installation folder (if any)..." \
    "结束从本安装目录启动的 Polaris 内核进程（如有）..." \
    "結束從本安裝目錄啟動的 Polaris 核心處理程序（如有）..." \
    "Остановка процессов ядра Polaris, запущенных из этой папки установки (если есть)..." \
    "در حال متوقف کردن فرایندهای هسته Polaris که از این پوشه نصب اجرا شده‌اند (در صورت وجود)..."
  DetailPrint "$R8"

  ReadEnvStr $R9 "POLARIS_SWEEP_ROOT"
  Push $R9
  StrCpy $R9 "$INSTDIR"
  System::Call 'kernel32::SetEnvironmentVariable(t "POLARIS_SWEEP_ROOT", t R9)'

  InitPluginsDir
  ; Same producer payload is embedded independently in setup and uninstaller.
  ; This PRE operation never elevates or invokes the ProgramData deletion role.
  StrCpy $R6 $OUTDIR
  SetOutPath "$PLUGINSDIR"
  File /oname=polaris-helper-setup.exe "${POLARIS_NATIVE_CLEANER_PAYLOAD}"
  SetOutPath $R6
  nsExec::Exec /TIMEOUT=30000 '"$PLUGINSDIR\polaris-helper-setup.exe" --sweep-installed-cores'
  Pop $R4 ; native: 0 complete; 1 observation failed; 2 unconfirmed exit; 3 volume root; timeout/error remain unconfirmed
  Pop $R9
  System::Call 'kernel32::SetEnvironmentVariable(t "POLARIS_SWEEP_ROOT", t R9)'
  ${If} $R4 != 0
    !insertmacro PolarisSelectLang $R8 \
      "Could not confirm that all Polaris core processes from this folder have stopped; continuing." \
      "未能确认本安装目录下的 Polaris 内核进程已全部结束，继续执行。" \
      "未能確認本安裝目錄下的 Polaris 核心處理程序已全部結束，繼續執行。" \
      "Не удалось подтвердить остановку всех процессов ядра Polaris из этой папки; продолжение." \
      "تأیید توقف همه فرایندهای هسته Polaris از این پوشه ممکن نشد؛ ادامه داده می‌شود."
    DetailPrint "$R8 ($R4)"
  ${EndIf}

  Pop $R9
  Pop $R8
  Pop $R6
  Pop $R4
!macroend

; ── 安装/升级前：清理旧版裸 resources 布局 ───────────────────────────────────────
;
; 当前资源的权威安装位置是 `$INSTDIR\_up_\resources\`；早期安装包曾把同一批资源铺在
; `$INSTDIR\resources\`。NSIS 升级只覆盖本次清单，不会删除那棵旧目录（`.207` 在 2026-08-23
; 从旧包升级到 `417277b` 后真机仍残留旧 core/helper/dashboard/data）。如果任它留下：
;   - 旧包约百 MiB 永久占盘；
;   - 任何仍把裸目录当首选的客户端都会静默命中旧 core/helper。
; 本宏只删**安装目录内、由旧安装包拥有**的 legacy 根；用户配置在 AppData，外置 helper 在
; ProgramData，portable 不经过 NSIS，均不在射程。随后模板才复制本包 `_up_` 资源，失败也不会回落
; 旧 payload 冒充安装成功。
;
; 只清理当前安装目录，旧用户目录仍由其原卸载记录管理。
!macro NSIS_HOOK_PREINSTALL
  !echo "[polaris] NSIS_HOOK_PREINSTALL 已插入 —— 安装前结束本目录内核、清理 legacy resources"
  ; 顺序不可换：主程序先退出 → 再结束内核 → 最后才动文件（成因见 PolarisStopInstalledCores 上方）。
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe"
  !insertmacro PolarisStopInstalledCores
  Push $R8
  !insertmacro PolarisSelectLang $R8 \
    "Removing obsolete Polaris resources from an older installation (if present)..." \
    "清理旧版安装遗留的 Polaris 资源（如有）..." \
    "清理舊版安裝遺留的 Polaris 資源（如有）..." \
    "Удаление устаревших ресурсов Polaris из предыдущей установки (если есть)..." \
    "در حال حذف منابع قدیمی Polaris از نصب قبلی (در صورت وجود)..."
  DetailPrint "$R8"
  RMDir /r "$INSTDIR\resources"

  !if "${INSTALLMODE}" == "currentUser"
    ${If} $WixUninstallKey == ""
      ${If} $UninstallExitCode == "0"
        ; A successful maintenance child removed the original uninstall entry.
        StrCpy $PolarisAutoStartPreviousDir $PreviousInstallDir
      ${Else}
        ; The product's last-used directory also survives standalone uninstall.
        ; Read the active uninstall entry's quoted path to exclude stale installs.
        ReadRegStr $R8 HKCU "${UNINSTKEY}" "InstallLocation"
        StrCpy $PolarisAutoStartPreviousDir $R8 -1 1
      ${EndIf}
    ${EndIf}
  !endif
  Pop $R8
!macroend

; ── 安装/升级成功后：移除便携版形态标记 ─────────────────────────────────────────
;
; Windows 便携包靠 exe 同级 `portable.marker` 判定 loose 形态，NSIS 安装版则必须没有它。用户若把
; 便携目录放在默认安装路径后再运行安装器，安装主体只覆盖安装清单内的文件，不会删除这个 marker；
; 结果是已经由 NSIS 安装的 app 仍被更新器误判为便携版，后续收到 portable zip 而不是 setup。
;
; 必须放 POSTINSTALL 而不是 PREINSTALL：只有新安装主体成功后才归一化形态。若复制新文件中途失败，
; 旧便携副本的 marker 仍在，不会因一次失败安装被提前改判为 installed。便携 zip 不经过 NSIS，故不受影响。
!macro NSIS_HOOK_POSTINSTALL
  !echo "[polaris] NSIS_HOOK_POSTINSTALL 已插入 —— 安装成功后清理 portable marker"
  Push $R8
  !insertmacro PolarisSelectLang $R8 \
    "Finalizing the installed Polaris layout..." \
    "完成 Polaris 安装版布局整理..." \
    "完成 Polaris 安裝版佈局整理..." \
    "Завершение настройки установленной версии Polaris..." \
    "در حال نهایی‌سازی چیدمان نسخه نصب‌شده Polaris..."
  DetailPrint "$R8"
  Delete "$INSTDIR\portable.marker"

  !if "${INSTALLMODE}" == "currentUser"
    ${If} $PolarisAutoStartPreviousDir != ""
    ${AndIf} $PolarisAutoStartPreviousDir != $INSTDIR
      Push $R9
      Push $R0
      Push $R1
      ReadRegStr $R8 HKCU "${POLARIS_AUTOSTART_KEY}" "${PRODUCTNAME}"
      StrCpy $R9 "$PolarisAutoStartPreviousDir\${MAINBINARYNAME}.exe"
      ; Match both the current quoted executable and legacy unquoted values.
      StrCpy $R1 $R8 1
      ${If} $R1 == "$\""
        StrCpy $R9 "$\"$R9$\""
      ${EndIf}
      StrLen $R0 $R9
      StrCpy $R1 $R8 $R0
      ${If} $R1 == $R9
        StrCpy $R1 $R8 1 $R0
        ${If} $R1 == ""
        ${OrIf} $R1 == " "
        ${OrIf} $R1 == "$\t"
          StrCpy $R8 $R8 "" $R0
          WriteRegStr HKCU "${POLARIS_AUTOSTART_KEY}" "${PRODUCTNAME}" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\"$R8"
        ${EndIf}
      ${EndIf}
      Pop $R1
      Pop $R0
      Pop $R9
    ${EndIf}
  !endif
  Pop $R8
!macroend

; 系统卸载不会调用 app_uninstall_all。只在模板将删除本用户数据时检查恢复记录。
!macro PolarisCheckNetworkRecovery
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ${If} ${FileExists} "$APPDATA\${BUNDLEID}\polaris\system-proxy.marker.json"
    ${OrIf} ${FileExists} "$APPDATA\${BUNDLEID}\polaris\system-dns.marker.json"
      !insertmacro PolarisSelectLang $R8 \
        "Polaris needs to restore network settings. Open Polaris, disconnect, quit it from the system tray, then try uninstalling again. Your data has been kept." \
        "Polaris 还需要还原网络设置。请打开 Polaris，断开连接并从系统托盘退出，然后重试卸载。已保留应用数据。" \
        "Polaris 仍需還原網路設定。請開啟 Polaris，中斷連線並從系統匣結束程式，然後重試解除安裝。已保留應用程式資料。" \
        "Polaris нужно восстановить настройки сети. Откройте Polaris, отключитесь, выйдите из приложения через системный трей и повторите удаление. Данные сохранены." \
        "تنظیمات شبکه باید بازیابی شوند. Polaris را باز کنید، اتصال را قطع کنید و از طریق سینی سیستم از برنامه خارج شوید. سپس دوباره برای حذف تلاش کنید. داده‌ها حفظ شده‌اند."
      ${IfThen} $PassiveMode <> 1 ${|} MessageBox MB_OK|MB_ICONEXCLAMATION "$R8" /SD IDOK ${|}
      Abort "$R8"
    ${EndIf}
  ${EndIf}
!macroend

; 带 `/UPDATE` 的卸载同样执行：那条路径一样要逐文件删除安装目录里的内核。
!macro NSIS_HOOK_PREUNINSTALL
  !echo "[polaris] NSIS_HOOK_PREUNINSTALL 已插入 —— 卸载前结束本目录内核"
  ; 有待恢复的设置时，不强关仍可执行恢复的应用。
  !insertmacro PolarisCheckNetworkRecovery
  ; 顺序不可换：主程序先退出 → 再结束内核（成因见 PolarisStopInstalledCores 上方）。
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe"
  !insertmacro PolarisStopInstalledCores
  ; 用户确认关闭前，应用仍可能刚接管系统代理。
  !insertmacro PolarisCheckNetworkRecovery
!macroend

; helper 清理用 POSTUNINSTALL 而不是 PREUNINSTALL：它与 app 安装目录里的文件互不相干（helper 在
; ProgramData，不会锁住 $INSTDIR 里的任何东西），放到最后可以保证「UAC 弹窗 / 提权失败」绝不
; 干扰正常的卸载主体流程。
!macro NSIS_HOOK_POSTUNINSTALL
  ; 本宏展开在 Section Uninstall 末尾。寄存器仍显式 Push/Pop 保存：宏被插进别人的 Section，
  ; 不该对「此处之后没人再读 $R4-$R9」这个当前恰好成立的事实下注。
  Push $R4
  Push $R5
  Push $R6
  Push $R7
  Push $R8
  Push $R9

  ${If} $UpdateMode <> 1
    ; A currentUser uninstaller cannot prove absence inside the protected tree.
    ; Always ask the fixed native cleaner to establish SCM/tree absence or clean
    ; it under UAC; denied enumeration is never treated as an absent directory.
      !insertmacro PolarisSelectLang $R8 \
        "Removing Polaris Privileged Helper and the Polaris folder in ProgramData (one admin authorization required)..." \
        "清理 Polaris 提权助手和 ProgramData 下的 Polaris 目录（需一次管理员授权）..." \
        "清理 Polaris 提權助手和 ProgramData 下的 Polaris 目錄（需一次系統管理員授權）..." \
        "Удаление привилегированного помощника Polaris и папки Polaris в ProgramData (требуется одно подтверждение администратора)..." \
        "در حال حذف دستیار دارای دسترسی ویژهٔ Polaris و پوشهٔ Polaris در ProgramData (یک تأیید مدیر لازم است)..."
      DetailPrint "$R8"

      ; Payload is embedded in the uninstaller data block, independent of the
      ; app installation directory already removed by POSTUNINSTALL. The
      ; unprivileged native launcher locks its actual image and ancestors before
      ; asking UAC to execute that same image with only the fixed --worker role.
      ; Unsigned carrier authenticity remains the existing distribution risk.
      InitPluginsDir
      StrCpy $R6 $OUTDIR
      SetOutPath "$PLUGINSDIR"
      File /oname=polaris-helper-setup.exe "${POLARIS_NATIVE_CLEANER_PAYLOAD}"
      SetOutPath $R6
      nsExec::ExecToStack '"$PLUGINSDIR\polaris-helper-setup.exe" --launch'
      Pop $R7
      Pop $R5
      ; 0 complete; 2 custody/ancestor refusal; 3 partial cleanup;
      ; 20 UAC cancelled; 23 launch/unknown completion; error = launcher failed.
      ${If} $R7 != 0
        !insertmacro PolarisSelectLang $R8 \
          "Cleanup of the Polaris Privileged Helper and the Polaris folder under ProgramData did not complete." \
          "Polaris 提权助手与 ProgramData 下 Polaris 目录的清理未完成。" \
          "Polaris 提權助手與 ProgramData 下 Polaris 目錄的清理未完成。" \
          "Очистка привилегированного помощника Polaris и папки Polaris в ProgramData не завершена." \
          "پاک‌سازی دستیار دارای دسترسی ویژهٔ Polaris و پوشه Polaris در ProgramData کامل نشد."
        ${If} $R7 == 20
          !insertmacro PolarisSelectLang $R8 \
            "Administrator authorization was not granted; the Polaris Privileged Helper and the Polaris folder under ProgramData were left in place." \
            "未获得管理员授权，Polaris 提权助手与 ProgramData 下的 Polaris 目录未清理。" \
            "未取得系統管理員授權，Polaris 提權助手與 ProgramData 下的 Polaris 目錄未清理。" \
            "Права администратора не получены; привилегированный помощник Polaris и папка Polaris в ProgramData не удалены." \
            "مجوز مدیر دریافت نشد؛ دستیار دارای دسترسی ویژهٔ Polaris و پوشه Polaris در ProgramData حذف نشدند."
        ${EndIf}
        ${If} $R7 == 2
          !insertmacro PolarisSelectLang $R8 \
            "The Polaris folder under ProgramData was not removed: it is not owned by Administrators or SYSTEM, grants write access to other accounts, or contains links. Remove it manually if it is no longer needed." \
            "ProgramData 下的 Polaris 目录未清理：其属主不是 Administrators 或 SYSTEM、对其它账户开放了写权限，或其中含有链接。如不再需要请手动删除。" \
            "ProgramData 下的 Polaris 目錄未清理：其擁有者不是 Administrators 或 SYSTEM、對其他帳戶開放了寫入權限，或其中含有連結。如不再需要請手動刪除。" \
            "Папка Polaris в ProgramData не удалена: её владелец не Administrators и не SYSTEM, другим учётным записям разрешена запись, либо она содержит ссылки. Удалите её вручную, если она больше не нужна." \
            "پوشه Polaris در ProgramData حذف نشد: مالک آن Administrators یا SYSTEM نیست، به حساب‌های دیگر اجازه نوشتن داده شده، یا شامل پیوند است. در صورت عدم نیاز آن را دستی حذف کنید."
        ${EndIf}
        ${If} $R7 == 3
          !insertmacro PolarisSelectLang $R8 \
            "The Polaris folder under ProgramData could not be removed completely (files, permissions, or service state may prevent completion)." \
            "ProgramData 下的 Polaris 目录未能完全删除（可能有占用、权限或服务状态问题）。" \
            "ProgramData 下的 Polaris 目錄未能完全刪除（可能仍有檔案使用中）。" \
            "Папку Polaris в ProgramData не удалось удалить полностью (возможно, некоторые файлы ещё используются)." \
            "پوشه Polaris در ProgramData به‌طور کامل حذف نشد (ممکن است برخی فایل‌ها هنوز در حال استفاده باشند)."
        ${EndIf}
        DetailPrint "$R8 ($R7)"
      ${EndIf}
  ${EndIf}

  Pop $R9
  Pop $R8
  Pop $R7
  Pop $R6
  Pop $R5
  Pop $R4
!macroend
