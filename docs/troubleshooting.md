# 排障

<div align="center">

**简体中文** · [English](troubleshooting.en.md) · [繁體中文](troubleshooting.zh-TW.md) · [Русский](troubleshooting.ru.md) · [فارسی](troubleshooting.fa.md)

</div>

## 首次安装提示（macOS / Windows）

只从 [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) 获取安装包；如有 `SHA256SUMS`，先核对文件摘要。若来源或完整性无法确认，请勿继续。macOS 安装受阻时，见 [README 的首次安装说明](../README.md#macos-首次安装)。

## 桌面窗口空白或显示异常

**Windows 和 Linux** 可在「设置 → 显示 → 图形兼容」关闭「硬件加速」。完全退出 Polaris 后重新打开，检查软件渲染是否正常。

**窗口空白或无法操作时**，先完全退出 Polaris，备份下表中的 `config.json`。在文件最外层一次只改一项，保留其他设置。

- macOS 和支持 Mica 的 Windows 11 可设置 `"windowEffects": false`，改用纯色背景。
- Windows 和 Linux 可设置 `"hardwareAcceleration": false`，改用软件渲染。

保存后重新打开 Polaris。若要恢复默认效果，退出应用后将改过的值设回 `true`，再重新打开。

| 平台 | 路径 |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

Linux 如使用绝对路径的 `XDG_CONFIG_HOME`，请用它代替 `~/.config`。问题仍在时，可查看配置文件同目录下的 `logs/`。

## 配套内核与助手状态

「设置 → 助手」只读显示本版本选定的内核版本、CoreID、源码身份和安装状态。未安装时使用安装/更新操作；内容核验失败时使用修复。随包内容不符需要重新安装 Polaris，不能通过上传另一份内核或手改清单解决。

安装事务发现其他用户的活跃核或无法确认旧助手空槽时会延期，不会替你停止该连接。先由核的属主正常断开；必要的管理员维护窗口由管理员安排，再重试安装。原生状态未知时继续保留文件和进程归属。较新兼容助手的构建身份与随包助手不同可以是正常状态；运行核版本首行只供诊断，不作为 CoreID 核验依据。


## MASQUE 兼容性

MASQUE 使用 sing-box 自有实现，不支持 Cloudflare 官方的 MASQUE 接入（包括 WARP 的 MASQUE 接入）。此限制仅针对该接入方式。
