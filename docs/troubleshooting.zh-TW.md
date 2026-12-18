# 排障

<div align="center">

[简体中文](troubleshooting.md) · [English](troubleshooting.en.md) · **繁體中文** · [Русский](troubleshooting.ru.md) · [فارسی](troubleshooting.fa.md)

</div>

## 首次安裝提示（macOS / Windows）

從 [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) 下載安裝套件；若提供 `SHA256SUMS`，請先核對檔案摘要。無法確認來源或完整性時，請勿繼續。macOS 安裝受阻時，請參閱 [README 的首次安裝說明](../README.zh-TW.md)。

## 排障：介面白畫面 / 花屏 / GPU 行程反覆當機

多見於 NVIDIA 專有驅動、虛擬機（QEMU 虛擬顯示卡）、遠端桌面（xrdp）等無正常硬體加速的環境 ——
webview 的合成層出不了畫面，但**代理核心本身不受影響**（照常執行與轉發）。

**介面還能操作**（偶發白畫面 / 花屏，重開視窗後能進 UI）→ 設定 → 顯示 →「圖形相容」→ 關掉「硬體加速」→
重新啟動 Polaris。（該區塊在 macOS 不顯示：WKWebView 沒有受支援的停用 GPU 開關。）

**介面完全打不開**（從頭到尾一片空白，點不到設定）→ 下面兩條路都**不需要介面配合**：

### ① 直接編輯 config.json

關掉 Polaris，在設定檔頂層加 `"hardwareAcceleration": false`，再啟動：

| 平台 | 路徑 |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

```json
{
  "hardwareAcceleration": false
}
```

設定讀取刻意做成容錯優先：檔案損毀 / 欄位型別不對一律回落「預設開」，不會因為這個鍵寫壞而啟動失敗
（判定見 `src-tauri/src/graphics_compat.rs`，建立視窗前直讀原始文字，不依賴 store 組裝成功）。

### ② 平台環境變數（一次性試跑，不改設定）

這些變數由 WebKitGTK / WebView2 **原生讀取，不需要應用程式配合**，適合一次性試跑。

**Linux**：Polaris 刻意不覆寫你已設定的同名變數，排障時的臨時實驗不會被應用程式打斷。

```bash
# Linux（WebKitGTK）—— DMABUF 用於排查 NVIDIA 白畫面，COMPOSITING 用於排查調整視窗大小時的當機
WEBKIT_DISABLE_DMABUF_RENDERER=1 WEBKIT_DISABLE_COMPOSITING_MODE=1 polaris
```

```powershell
# Windows（WebView2）
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--disable-gpu"; .\Polaris.exe
```

**Windows**：**以系統管理員身分執行 Polaris 時，WebView2 會忽略這個環境變數**
（[微軟文件](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/security#for-an-elevated-host-app-use-appropriate-override-flags)）。
需要持續生效，或需要以系統管理員身分執行時，改用 ① 的設定項——它經 WebView2 API 下發，兩種執行方式都生效。

macOS 無對應開關（WKWebView 未提供公開 API，WebKit #26651 長期未實作），故 `hardwareAcceleration`
在 mac 上是 no-op（應用程式會如實記一筆 warn 記錄，）。mac 上遇到白畫面請提 issue 並附記錄：
`~/Library/Application Support/com.polarisarch.polaris/polaris/logs/`（Linux 為 `~/.config/...`、Windows 為
`%APPDATA%\...` 下的同名 `logs/` 目錄）。

> 兩處開關是同一個鍵：`hardwareAcceleration`（正向語義，預設 `true`=開）。改動均需**整個應用程式重新啟動**才生效
> —— 環境變數只在 webview 建立那一刻被讀取。


## MASQUE 相容性

MASQUE 使用 sing-box 自有實作，不支援 Cloudflare 官方的 MASQUE 接入（包括 WARP 的 MASQUE 接入）。此限制僅針對該接入方式。
