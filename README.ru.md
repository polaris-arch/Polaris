# Polaris

<div align="center">

[简体中文](README.md) · [English](README.en.md) · [繁體中文](README.zh-TW.md) · **Русский** · [فارسی](README.fa.md)

[![release](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Fpolaris-arch%2FPolaris%2Freleases%2Flatest&query=%24.tag_name&style=flat-square&color=0E98A4&label=release)](https://github.com/polaris-arch/Polaris/releases/latest)
[![sing-box](https://img.shields.io/badge/sing--box-1.15-0E98A4?style=flat-square)](https://github.com/polaris-arch/sing-box-polaris)
[![platform](https://img.shields.io/badge/platform-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20Android-0E98A4?style=flat-square)](#установка)
[![license](https://img.shields.io/badge/license-MIT-0E98A4?style=flat-square)](LICENSE)
[![stars](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Fpolaris-arch%2FPolaris&query=%24.stargazers_count&style=flat-square&color=0E98A4&label=stars)](https://github.com/polaris-arch/Polaris/stargazers)

</div>

**Polaris** — кроссплатформенный прокси-клиент на базе [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris). Управляйте узлами и подписками, задавайте правила маршрутизации и отслеживайте соединения, выходные узлы и трафик.

[Релизы и загрузки](https://github.com/polaris-arch/Polaris/releases) · [Сборка для ПК и Android](docs/build-and-package.en.md) · [Сборка и подпись для iOS / iPadOS](docs/ios-source-build.md) · [Устранение неполадок](docs/troubleshooting.ru.md)

## Как получить Polaris

Готовые пакеты доступны в [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) после публикации. Ориентируйтесь на файлы выбранного релиза. Если нужного пакета нет, воспользуйтесь инструкцией по сборке.

| Платформа | Варианты установки |
|---|---|
| macOS | DMG для Apple Silicon или Intel |
| Windows | Установщик x64 или портативная версия |
| Linux | DEB или AppImage для amd64 |
| Android | APK для ARM64, ARMv7 или универсальный APK (обе архитектуры ARM, без x86) |
| iOS / iPadOS | Сборка и подпись из исходников; публичного IPA нет |

## Интерфейс

### Компьютер

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/home.webp">
  <img src="docs/screenshots/ru/light/home.webp" alt="Главный экран на ПК">
</picture>

<details>
<summary>Другие экраны на ПК</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/nodes.webp">
  <img src="docs/screenshots/ru/light/nodes.webp" width="46%" alt="Управление узлами">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/rules.webp">
  <img src="docs/screenshots/ru/light/rules.webp" width="46%" alt="Маршрутизация">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/connections.webp">
  <img src="docs/screenshots/ru/light/connections.webp" width="46%" alt="Текущие соединения">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/settings.webp">
  <img src="docs/screenshots/ru/light/settings.webp" width="46%" alt="Настройки">
</picture>

</details>

### Мобильные устройства

**Android в портретной ориентации**

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/mobile-home.webp">
  <img src="docs/screenshots/ru/light/mobile-home.webp" width="30%" alt="Главный экран">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/mobile-nodes.webp">
  <img src="docs/screenshots/ru/light/mobile-nodes.webp" width="30%" alt="Узлы и подписки">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/mobile-rules.webp">
  <img src="docs/screenshots/ru/light/mobile-rules.webp" width="30%" alt="Правила маршрутизации">
</picture>
</p>

<details>
<summary>iPhone Duo в раскрытом виде (имитация)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/dark/mobile-iphone-duo.webp">
  <img src="docs/screenshots/ru/light/mobile-iphone-duo.webp" width="640" alt="Экран активности на раскрытом iPhone Duo с навигацией справа.">
</picture>

</details>

Снимки сделаны в интерфейсе версии Polaris для разработки с демонстрационными данными. Светлая и тёмная темы соответствуют оформлению GitHub. В превью Duo геометрия раскрытого окна имитируется, системные элементы iOS не показаны.

## Возможности

- **Перехват и маршрутизация:** TUN, системный прокси и локальные порты на ПК, режимы smart/global/direct и пользовательские правила.
- **Узлы и частные сети:** подписки, собственные узлы, подключения к частным сетям и измерение задержки.
- **Диагностика:** топология соединений, срабатывания правил, журналы в реальном времени и проверка доступности стриминговых и ИИ-сервисов.
- **DNS и настройки:** FakeIP, DoH / DoT, резервное копирование и восстановление конфигурации.

<details>
<summary>Все возможности и протоколы</summary>

| Область | Функции |
|---|---|
| Перехват трафика | TUN · Системный прокси / Локальный порт (ПК) |
| Маршрутизация | Умная / Глобальная / Прямая · Свои правила · Маршрутизация по приложениям · Маршрутизация по регионам (умный режим, включая возврат в Китай) |
| Прокси-узлы | VLESS · VMess · Trojan · Hysteria 2 / 1 · TUIC · Shadowsocks · AnyTLS · Naive · Snell · SOCKS · HTTP · SSH · Tor[1](#tor-note) |
| Подключения Mesh[2](#mesh-note) | WireGuard · Tailscale · WARP (WireGuard) · OpenConnect · OpenVPN · MASQUE[3](#masque-note) |
| DNS | FakeIP · DoH / DoT · Гонка резолверов доменов узлов |
| Управление сетью | Переключатель IPv6 · Блокировка браузерного DoH · Политика WebRTC (только TUN) |
| Диагностика | Топология соединений · Логи в реальном времени · Тесты скорости узлов с отображением прогресса · Отображение сработавших правил · Проверка доступа к стримингу и ИИ-сервисам |
| Эксплуатация | Управление подписками · Резервное копирование и восстановление конфигурации с подтверждением · Блокировка приватности · Работа в системном трее на ПК |
| Обновление приложения | Стабильный / тестовый каналы · Повторная загрузка текущей версии · Проверка дайджеста установщика и предупреждение о его отсутствии |
| Оптимизация памяти на ПК | При включённом автоматическом облегчённом режиме основной WebView освобождается после 10 минут непрерывно скрытого или свёрнутого главного окна; статистика, соединения и логи подписываются по требованию |

<a id="tor-note"></a>

1. Для Tor нужен доступный исполняемый файл Tor и необходимые условия выполнения на платформе.

<a id="mesh-note"></a>

2. OpenConnect, OpenVPN и MASQUE добавляются через Mesh. Маршрутизация во внутреннюю сеть также зависит от настроенных внутренних подсетей (meshRoutes); сама категория входа не подтверждает эту возможность.

<a id="masque-note"></a>

3. MASQUE использует собственную реализацию sing-box и не поддерживает подключение к официальному сервису MASQUE Cloudflare, включая WARP через MASQUE. Ограничение относится именно к этому способу подключения.

</details>

## Установка

Если опубликован файл `SHA256SUMS`, проверьте контрольную сумму. При отсутствии WebView2 установите [официальную среду Microsoft](https://developer.microsoft.com/microsoft-edge/webview2/).

### Первая установка на macOS

macOS может сообщить, что приложение «повреждено» или что разработчика
не удалось проверить. Сборки без подписи или нотариального заверения
могут блокироваться, но эти сообщения не доказывают безопасность файла:
возможны также повреждение или вредоносные изменения.

1. До установки убедитесь, что DMG получен из официального Release
проекта и соответствует нужной платформе и версии. Если издатель
предоставил контрольную сумму, сверьте её; совпадение не доказывает
отсутствие вредоносного ПО. Для собственной сборки сначала проверьте
источник кода и процесс сборки. Если происхождение или целостность
не подтверждены либо сумма не совпала, остановитесь. Не обходите
предупреждение.

2. После проверки перетащите Polaris в папку «Программы (Applications)»
справа и попробуйте открыть обычным способом.

3. Если блокировка связана только с проверкой разработчика и вы
доверяете проверенной сборке, используйте доступную в macOS кнопку
«Всё равно открыть» в «Системные настройки → Конфиденциальность
и безопасность». Прочитайте и подтвердите системные сообщения.
Интерфейс может отличаться в зависимости от версии macOS.

При сообщении о повреждении или вредоносном ПО либо повторном отказе
остановитесь. Загрузите и проверьте новую копию из официального
источника или обратитесь к сопровождающим проекта. Не снимайте атрибуты
карантина и не отключайте защиту системы ради запуска. После каждой
ручной замены проверяйте файл заново.

[README First.txt](packaging/macos-dmg-open-guide.txt) · [Apple Support](https://support.apple.com/en-us/102445)

### Первая установка на Windows

При появлении SmartScreen выберите «Подробнее» → «Выполнить в любом случае».

## Сборка

См. [сборку для ПК и Android](docs/build-and-package.en.md), [сборку для iOS / iPadOS](docs/ios-source-build.md) и [мобильное ядро и инструменты](scripts/mobile-core/README.md). Для подписи iOS нужны учётная запись Apple Developer Program с возможностью Network Extension и подходящие профили подписи. Бесплатной Personal Team недостаточно.

## Архитектура

```
ui/          React + Zustand + Vite + Tailwind
src-tauri/   Главный процесс Tauri 2
crates/      доменные crate (config-engine / core-supervisor / helper / updater / …)
resources/   Ядро sing-box + libcronet (загружаются при сборке, в репозитории не хранятся)
```

На настольных платформах (Windows / macOS / Linux) ядро работает как дочерний процесс-sidecar и управляется через gRPC. Привилегированные операции — запуск ядра для TUN и системный перехват — делегируются helper-процессам на Rust на всех трёх платформах; путь System Proxy, которому helper не нужен, управляется напрямую crate `system-integration` на стороне приложения, он же отвечает за откат.

На Android libbox загружается в процесс приложения и используется мобильная интеграция VPN, а не описанный выше настольный путь sidecar/helper.

## Документация

| Файл | Содержание |
|---|---|
| [docs/architecture.md](docs/architecture.md) | Текущие слои, транзакции выполнения, DNS / маршрутизация, границы привилегий и критерии разделения больших файлов (только на китайском) |
| [docs/build-and-package.en.md](docs/build-and-package.en.md) | Сборка, CI, инварианты упаковки, контракт выбора пакета обновлятором |
| [docs/troubleshooting.ru.md](docs/troubleshooting.ru.md) | Ограничения совместимости MASQUE, замечания о неподписанных сборках, белый экран / артефакты отрисовки / сбои GPU |

## Апстрим

| Проект | Назначение |
|---|---|
| [sing-box-polaris (используемый форк)](https://github.com/polaris-arch/sing-box-polaris) | Форк ядра, используемый Polaris; фиксированные исходники, версия и файлы sing-box-polaris определяются выбранным манифестом сборки |
| [sing-box (исходный upstream)](https://github.com/SagerNet/sing-box) | Исходный проект и техническая основа; благодарность разработчикам |
| [Tauri 2](https://github.com/tauri-apps/tauri) | Десктопная среда выполнения |
| [cronet-go](https://github.com/SagerNet/cronet-go) | libcronet для NaiveProxy |
| [sing-box-dashboard](https://github.com/SagerNet/sing-box-dashboard) | Встроенная панель |
| [meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) | Наборы правил и гео-данные (`.srs`) |

Авторские права на каждый компонент принадлежат его авторам. Компоненты, интегрированные как подпроцессы или бинарные файлы, перечислены в `NOTICE`; зависимости уровня исходного кода, линкуемые в артефакты (Tauri / React / несколько сотен Rust crate), перечислены по пакетам в `THIRD-PARTY-LICENSES.md`.

## Область применения и отказ от ответственности

Polaris — это универсальный клиент сетевого прокси и инструмент диагностики. Он не предоставляет, не продаёт и не обслуживает прокси-узлы, подписки и сетевые услуги. Используйте его только там, где вы соблюдаете законы и нормативные акты своей юрисдикции, применимые условия обслуживания и правила сети, в которой находитесь, и где у вас есть необходимые разрешения. Запрещается использовать его для несанкционированного доступа, нарушения прав других лиц или иного противоправного злоупотребления. Пользователь сам оценивает надёжность конфигураций, узлов и сторонних ресурсов и отвечает за свои действия и их последствия.

Программное обеспечение предоставляется «как есть», без гарантий доступности сети, анонимности, безопасности, доступа к какому-либо конкретному сервису или целостности данных. Изменения TUN, системного прокси, DNS и маршрутизации могут временно нарушить сетевое соединение; перед важными операциями сделайте резервную копию конфигурации. За исключением случаев, прямо предусмотренных применимым правом, сопровождающие и участники проекта не несут ответственности за прямые или косвенные убытки, возникшие в результате использования или невозможности использования этого ПО. Настоящее уведомление не является юридической или иной профессиональной консультацией.

## Лицензия

Собственный исходный код Polaris — MIT (см. `LICENSE`). **Условия распространения собранного артефакта различаются по платформам:**

- **Десктоп (Windows / macOS / Linux): MIT.** sing-box (GPLv3) интегрирован как дочерний процесс-sidecar; согласно позиции mere aggregation это не влияет на лицензию проекта. **Эта позиция не проверена судом** — см. `NOTICE`.
- **Android: целиком GPLv3.** Там sing-box может работать только как libbox, загружаемый в процесс приложения (дескриптор tun доступен только через внутрипроцессный интерфейс), поэтому mere aggregation неприменима; слой Kotlin к тому же портирован из sing-box-for-android под GPLv3. Получая APK, вы получаете GPLv3; беря только MIT-исходники этого репозитория, вы по-прежнему получаете MIT.

Сторонние компоненты и полное обоснование — в `NOTICE`.

## История звёзд

<a href="https://www.star-history.com/?repos=polaris-arch%2FPolaris&type=date&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=dark&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=light&legend=top-left" />
    <img alt="Polaris Star History Chart" src="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=light&legend=top-left" />
  </picture>
</a>
