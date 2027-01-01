# Устранение неполадок

<div align="center">

[简体中文](troubleshooting.md) · [English](troubleshooting.en.md) · [繁體中文](troubleshooting.zh-TW.md) · **Русский** · [فارسی](troubleshooting.fa.md)

</div>

## Предупреждения при первом запуске (macOS / Windows)

Скачивайте пакеты из [GitHub Releases](https://github.com/polaris-arch/Polaris/releases). Если доступен файл `SHA256SUMS`, сверьте контрольную сумму. Не продолжайте, если не удаётся проверить источник или целостность. Инструкции для macOS приведены в [README](../README.ru.md).

## Пустое окно или искажения изображения на ПК

В **Windows и Linux** отключите «Аппаратное ускорение» в разделе «Настройки → Экран → Графическая совместимость». Полностью закройте Polaris и запустите снова, чтобы проверить программную отрисовку.

**Если окно пустое или не реагирует**, закройте Polaris и сделайте резервную копию файла `config.json` из таблицы ниже. Меняйте по одному параметру на верхнем уровне файла, оставляя остальные без изменений.

- В macOS и Windows 11 с поддержкой Mica задайте `"windowEffects": false`, чтобы использовать однотонный фон.
- В Windows и Linux задайте `"hardwareAcceleration": false`, чтобы включить программную отрисовку.

Сохраните файл и запустите Polaris. Чтобы вернуть настройку по умолчанию, закройте приложение, измените значение обратно на `true` и запустите Polaris снова.

| Платформа | Путь |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

В Linux абсолютный путь в `XDG_CONFIG_HOME` заменяет `~/.config`. Если проблема сохраняется, проверьте каталог `logs/` рядом с файлом конфигурации.

## Совместимость MASQUE

MASQUE использует собственную реализацию sing-box и не поддерживает подключение к официальному сервису MASQUE Cloudflare, включая WARP через MASQUE. Ограничение относится именно к этому способу подключения.
