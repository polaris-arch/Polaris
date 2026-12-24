# 排障

<div align="center">

[简体中文](troubleshooting.md) · [English](troubleshooting.en.md) · **繁體中文** · [Русский](troubleshooting.ru.md) · [فارسی](troubleshooting.fa.md)

</div>

## 首次安裝提示（macOS / Windows）

從 [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) 下載安裝套件；若提供 `SHA256SUMS`，請先核對檔案摘要。無法確認來源或完整性時，請勿繼續。macOS 安裝受阻時，請參閱 [README 的首次安裝說明](../README.zh-TW.md)。

## 桌面視窗空白或畫面異常

開啟 **設定 → 顯示 → 圖形相容**。每次只調整一項，完全結束 Polaris 後再開啟。

- **Linux 和 Windows** 可關閉「硬體加速」，讓 Skia 使用軟體轉譯。
- **macOS 和支援 Mica 的 Windows 11** 可關閉「視窗特效」，檢查純色背景下是否仍有異常。

**如果無法操作視窗**，先結束 Polaris，備份現有的 `config.json`。依平台在檔案最外層設定 `"hardwareAcceleration": false` 或 `"windowEffects": false`，保留其他內容。

| 平台 | 路徑 |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

Linux 若使用絕對路徑的 `XDG_CONFIG_HOME`，請以該路徑取代 `~/.config`。問題仍在時，可查看設定檔同一目錄下的 `logs/`。

## MASQUE 相容性

MASQUE 使用 sing-box 自有實作，不支援 Cloudflare 官方的 MASQUE 接入（包括 WARP 的 MASQUE 接入）。此限制僅針對該接入方式。
