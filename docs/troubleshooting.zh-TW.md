# 排障

<div align="center">

[简体中文](troubleshooting.md) · [English](troubleshooting.en.md) · **繁體中文** · [Русский](troubleshooting.ru.md) · [فارسی](troubleshooting.fa.md)

</div>

## 首次安裝提示（macOS / Windows）

從 [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) 下載安裝套件；若提供 `SHA256SUMS`，請先核對檔案摘要。無法確認來源或完整性時，請勿繼續。macOS 安裝受阻時，請參閱 [README 的首次安裝說明](../README.zh-TW.md)。

## 桌面視窗空白或畫面異常

**Windows 和 Linux** 可在「設定 → 顯示 → 圖形相容」關閉「硬體加速」。完全結束 Polaris 後再開啟，檢查軟體轉譯是否正常。

**視窗空白或無法操作時**，請先完全結束 Polaris，備份下表中的 `config.json`。每次只修改檔案最外層的一個項目，保留其他設定。

- macOS 與支援 Mica 的 Windows 11 可設定 `"windowEffects": false`，改用純色背景。
- Windows 和 Linux 可設定 `"hardwareAcceleration": false`，改用軟體轉譯。

儲存後重新開啟 Polaris。若要還原預設效果，請結束應用程式，將改過的值設回 `true`，再重新開啟。

| 平台 | 路徑 |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

Linux 若使用絕對路徑的 `XDG_CONFIG_HOME`，請以該路徑取代 `~/.config`。問題仍在時，可查看設定檔同一目錄下的 `logs/`。

## MASQUE 相容性

MASQUE 使用 sing-box 自有實作，不支援 Cloudflare 官方的 MASQUE 接入（包括 WARP 的 MASQUE 接入）。此限制僅針對該接入方式。
