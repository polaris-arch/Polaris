# Устранение неполадок

<div align="center">

[简体中文](troubleshooting.md) · [English](troubleshooting.en.md) · [繁體中文](troubleshooting.zh-TW.md) · **Русский** · [فارسی](troubleshooting.fa.md)

</div>

## Предупреждения при первом запуске (macOS / Windows)

Скачивайте пакеты из [GitHub Releases](https://github.com/polaris-arch/Polaris/releases). Если доступен файл `SHA256SUMS`, сверьте контрольную сумму. Не продолжайте, если не удаётся проверить источник или целостность. Инструкции для macOS приведены в [README](../README.ru.md).

## Пустое окно или искажения изображения на ПК

Откройте **Настройки → Экран → Графическая совместимость**. Меняйте по одному параметру. После каждого изменения полностью закройте Polaris и снова запустите его.

- **Linux и Windows**. Отключите «Аппаратное ускорение», чтобы Skia использовала программную отрисовку.
- **macOS и Windows 11 с поддержкой Mica**. Отключите «Эффекты окна» и проверьте изображение на однотонном фоне.

**Если окно не реагирует**, закройте Polaris и сделайте копию текущего файла `config.json`. В зависимости от платформы задайте на верхнем уровне `"hardwareAcceleration": false` или `"windowEffects": false`. Сохраните остальные параметры.

| Платформа | Путь |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

В Linux абсолютный путь в `XDG_CONFIG_HOME` заменяет `~/.config`. Если проблема сохраняется, проверьте каталог `logs/` рядом с файлом конфигурации.

## Совместимость MASQUE

MASQUE использует собственную реализацию sing-box и не поддерживает подключение к официальному сервису MASQUE Cloudflare, включая WARP через MASQUE. Ограничение относится именно к этому способу подключения.
