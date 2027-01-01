# Troubleshooting

<div align="center">

[简体中文](troubleshooting.md) · **English** · [繁體中文](troubleshooting.zh-TW.md) · [Русский](troubleshooting.ru.md) · [فارسی](troubleshooting.fa.md)

</div>

## First-install prompts (macOS / Windows)

Download packages from [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) and check `SHA256SUMS` if available. Stop if the source or integrity cannot be verified. For macOS installation prompts, see the [README](../README.en.md).

## Blank or distorted desktop window

On **Windows and Linux**, turn off **Hardware Acceleration** in **Settings → Display → Graphics Compatibility**. Quit Polaris completely and reopen it to check whether software rendering helps.

**If the window is blank or unresponsive**, quit Polaris and back up the `config.json` file listed below. Change one top-level setting at a time. Leave all other settings intact.

- On macOS and Windows 11 with Mica support, set `"windowEffects": false` to use a solid background.
- On Windows and Linux, set `"hardwareAcceleration": false` to use software rendering.

Save the file and reopen Polaris. To restore the default, quit the app, set the value you changed to `true` and reopen it.

| Platform | Path |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

On Linux, an absolute `XDG_CONFIG_HOME` replaces `~/.config`. If the problem continues, check `logs/` next to your configuration file.

## Selected core and helper status

Settings › Helper displays the selected core version, CoreID, source identity, and installed content state. Install or update when the selected content is absent; use Repair when verification fails. A bundled-content mismatch requires reinstalling Polaris. Uploading a different core or editing the manifest does not repair its compiled identity.

Installation defers helper replacement when another user's core is active or old helper custody cannot be established as empty. Ask the owner to disconnect normally, or arrange an administrator maintenance window, then retry. Unknown native state preserves files and custody. A newer compatible helper may report a different BuildID; runtime version text is diagnostic and does not establish CoreID verification.


## MASQUE compatibility

MASQUE uses sing-box’s own implementation and does not support Cloudflare’s official MASQUE access, including WARP over MASQUE. This limitation applies specifically to that access method.
