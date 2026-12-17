# Polaris

<div dir="rtl">

<div align="center">

[简体中文](README.md) · [English](README.en.md) · [繁體中文](README.zh-TW.md) · [Русский](README.ru.md) · **فارسی**

[![release](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Fpolaris-arch%2FPolaris%2Freleases%2Flatest&query=%24.tag_name&style=flat-square&color=0E98A4&label=release)](https://github.com/polaris-arch/Polaris/releases/latest)
[![sing-box](https://img.shields.io/badge/sing--box-1.15-0E98A4?style=flat-square)](https://github.com/polaris-arch/sing-box-polaris)
[![platform](https://img.shields.io/badge/platform-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20Android-0E98A4?style=flat-square)](#نصب)
[![license](https://img.shields.io/badge/license-MIT-0E98A4?style=flat-square)](LICENSE)
[![stars](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Fpolaris-arch%2FPolaris&query=%24.stargazers_count&style=flat-square&color=0E98A4&label=stars)](https://github.com/polaris-arch/Polaris/stargazers)

</div>

**Polaris** یک کارخواه پراکسی چندسکویی بر پایهٔ [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris) است. گره‌ها و اشتراک‌ها را مدیریت کنید، ترافیک را طبق قواعد مسیریابی کنید و اتصال‌ها، خروجی و ترافیک زنده را ببینید.

[انتشارها و دریافت](https://github.com/polaris-arch/Polaris/releases) · [ساخت برای رایانه و Android](docs/build-and-package.en.md) · [ساخت و امضا برای iOS / iPadOS](docs/ios-source-build.md) · [رفع اشکال](docs/troubleshooting.fa.md)

## دریافت Polaris

پس از انتشار بسته، آن را از [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) دریافت کنید. ملاک، پیوست‌های همان نسخه است. اگر بستهٔ موردنظر موجود نیست، از راهنمای ساخت استفاده کنید.

| سکو | روش دریافت |
|---|---|
| macOS | DMG برای Apple Silicon یا Intel |
| Windows | نصب‌کنندهٔ x64 یا نسخهٔ قابل‌حمل |
| Linux | DEB یا AppImage برای amd64 |
| Android | APK برای ARM64، ARMv7 یا هر دو (بدون x86) |
| iOS / iPadOS | ساخت و امضا از کد منبع؛ فایل IPA عمومی ارائه نمی‌شود |

## پیش‌نمایش رابط

### رایانه

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/home.webp">
  <img src="docs/screenshots/fa/light/home.webp" alt="صفحهٔ اصلی رایانه">
</picture>

<details>
<summary>صفحه‌های بیشتر رایانه</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/nodes.webp">
  <img src="docs/screenshots/fa/light/nodes.webp" width="46%" alt="مدیریت گره‌ها">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/rules.webp">
  <img src="docs/screenshots/fa/light/rules.webp" width="46%" alt="مسیریابی">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/connections.webp">
  <img src="docs/screenshots/fa/light/connections.webp" width="46%" alt="اتصال‌های زنده">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/settings.webp">
  <img src="docs/screenshots/fa/light/settings.webp" width="46%" alt="تنظیمات">
</picture>

</details>

### موبایل

**اندروید در حالت عمودی**

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/mobile-home.webp">
  <img src="docs/screenshots/fa/light/mobile-home.webp" width="30%" alt="صفحهٔ اصلی موبایل">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/mobile-nodes.webp">
  <img src="docs/screenshots/fa/light/mobile-nodes.webp" width="30%" alt="گره‌ها و اشتراک‌ها">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/mobile-rules.webp">
  <img src="docs/screenshots/fa/light/mobile-rules.webp" width="30%" alt="قواعد مسیریابی">
</picture>
</p>

<details>
<summary>چیدمان بازشدهٔ iPhone Duo (شبیه‌سازی)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/fa/dark/mobile-iphone-duo.webp">
  <img src="docs/screenshots/fa/light/mobile-iphone-duo.webp" width="640" alt="صفحهٔ فعالیت در حالت بازشدهٔ iPhone Duo، با نوار پیمایش در سمت راست.">
</picture>

</details>

تصاویر با رابط نسخهٔ توسعهٔ Polaris و داده‌های نمونه تهیه شده‌اند و تم روشن یا تیرهٔ GitHub را دنبال می‌کنند. در پیش‌نمایش Duo ابعاد پنجرهٔ بازشده شبیه‌سازی شده‌اند و کنترل‌های سیستمی iOS نمایش داده نمی‌شوند.

## قابلیت‌ها

- **دریافت ترافیک و مسیریابی:** TUN، پراکسی سیستمی و درگاه محلی در رایانه، حالت‌های هوشمند، سراسری و مستقیم، و قواعد سفارشی.
- **گره‌ها و شبکه‌های خصوصی:** مدیریت اشتراک‌ها، گره‌های شخصی و اتصال به شبکه‌های خصوصی؛ سنجش تأخیر گره‌ها.
- **عیب‌یابی اتصال:** مشاهدهٔ توپولوژی اتصال‌ها، تطبیق قواعد، گزارش‌های زنده و بررسی دسترسی به سرویس‌های پخش و هوش مصنوعی.
- **DNS و پیکربندی:** FakeIP، DoH / DoT و پشتیبان‌گیری و بازیابی پیکربندی.

<details>
<summary>همهٔ قابلیت‌ها و پروتکل‌ها</summary>

| حوزه | قابلیت‌ها |
|---|---|
| شیوه گرفتن ترافیک | TUN · پروکسی سیستمی / پورت محلی (دسکتاپ) |
| مسیریابی | هوشمند / سراسری / مستقیم · قوانین سفارشی · مسیریابی بر پایه برنامه · مسیریابی منطقه‌ای (حالت هوشمند، شامل بازگشت به چین) |
| گره‌های پروکسی | VLESS · VMess · Trojan · Hysteria 2 / 1 · TUIC · Shadowsocks · AnyTLS · Naive · Snell · SOCKS · HTTP · SSH · Tor[1](#tor-note) |
| اتصال‌های شبکه[2](#mesh-note) | WireGuard · Tailscale · WARP (WireGuard) · OpenConnect · OpenVPN · MASQUE[3](#masque-note) |
| DNS | FakeIP · DoH / DoT · رقابت حل‌کننده‌های دامنهٔ گره‌ها |
| کنترل شبکه | کلید IPv6 · مسدودسازی DoH مرورگر · سیاست WebRTC (فقط TUN) |
| عیب‌یابی | توپولوژی اتصال‌ها · گزارش زنده · سنجش سرعت گره‌ها همراه با پیشرفت · نمایش قوانین تطبیق‌یافته · تشخیص باز بودن سرویس‌های پخش و هوش مصنوعی |
| بهره‌برداری | مدیریت اشتراک · پشتیبان‌گیری و بازیابی پیکربندی با تأیید · قفل حریم خصوصی · ماندگاری در سینی سیستمِ دسکتاپ |
| به‌روزرسانی برنامه | کانال پایدار / آزمایشی · دانلود دوبارهٔ نسخهٔ فعلی · بررسی چکیدهٔ نصب‌کننده و هشدار نبود آن |
| بهینه‌سازی حافظهٔ دسکتاپ | با فعال بودن حالت سبک خودکار، WebView اصلی پس از ۱۰ دقیقه پنهان یا کمینه ماندن پیوستهٔ پنجرهٔ اصلی آزاد می‌شود؛ آمار، اتصال‌ها و گزارش‌ها تنها هنگام نیاز مشترک می‌شوند |

<a id="tor-note"></a>

1. Tor به فایل اجرایی در دسترس Tor و شرایط لازم برای اجرا روی سکو نیاز دارد.

<a id="mesh-note"></a>

2. OpenConnect، ‏OpenVPN و MASQUE از بخش شبکه خصوصی افزوده می‌شوند. مسیریابی شبکهٔ داخلی به زیرشبکه‌های داخلی پیکربندی‌شده (meshRoutes) نیز وابسته است؛ صرف دسته‌بندی ورودی این قابلیت را اثبات نمی‌کند.

<a id="masque-note"></a>

3. MASQUE از پیاده‌سازی خود sing-box استفاده می‌کند و از اتصال رسمی MASQUE کلادفلر، از جمله WARP از طریق MASQUE، پشتیبانی نمی‌کند. این محدودیت فقط مربوط به همین روش اتصال است.

</details>

## نصب

در صورت انتشار `SHA256SUMS`، جمع کنترلی بسته را بررسی کنید. اگر WebView2 نصب نیست، [محیط اجرای رسمی مایکروسافت](https://developer.microsoft.com/microsoft-edge/webview2/) را نصب کنید.

### نخستین نصب روی macOS

macOS ممکن است بگوید برنامه «آسیب دیده» یا توسعه‌دهنده قابل تأیید نیست.
نسخه‌های بدون امضا یا تأیید notarization ممکن است مسدود شوند، اما این
پیام‌ها ایمن بودن فایل را ثابت نمی‌کنند؛ خرابی یا تغییرات مخرب نیز ممکن است.

۱. پیش از نصب، مطمئن شوید DMG از Release رسمی پروژه دریافت شده و با
پلتفرم و نسخه موردنظر مطابقت دارد. اگر ناشر مقدار checksum ارائه کرده،
آن را تطبیق دهید؛ تطابق به معنای نبود بدافزار نیست. برای ساخت شخصی،
ابتدا منبع کد و فرایند ساخت را بررسی کنید. اگر منشأ یا یکپارچگی فایل
مشخص نیست یا checksum مطابقت ندارد، متوقف شوید و هشدار را دور نزنید.

۲. پس از بررسی، Polaris را به پوشه «Applications» در سمت راست بکشید
و باز کردن عادی آن را امتحان کنید.

۳. اگر تنها مانع، تأیید توسعه‌دهنده است و به نسخه بررسی‌شده اعتماد دارید،
در صورت وجود از گزینه «Open Anyway» در بخش «Privacy & Security»
در «System Settings» سیستم macOS استفاده کنید. پیام‌های سیستم را
بخوانید و تأیید کنید. رابط ممکن است در نسخه‌های مختلف macOS متفاوت باشد.

اگر macOS از خرابی یا بدافزار خبر داد یا برنامه همچنان باز نشد، متوقف
شوید. نسخه تازه‌ای از منبع رسمی دریافت و بررسی کنید یا از نگه‌دارندگان
پروژه کمک بگیرید. برای اجرای اجباری، ویژگی‌های قرنطینه را پاک نکنید و
حفاظت امنیتی سیستم را غیرفعال نکنید. پس از هر جایگزینی دستی، فایل را
دوباره بررسی کنید.

[README First.txt](packaging/macos-dmg-open-guide.txt) · [Apple Support](https://support.apple.com/en-us/102445)

### نخستین نصب روی Windows

هنگام نمایش SmartScreen گزینه «More info» ← «Run anyway» را انتخاب کنید.

## ساخت

برای مراحل و پیش‌نیازها، [ساخت رایانه و Android](docs/build-and-package.en.md)، [ساخت iOS / iPadOS](docs/ios-source-build.md) و [هسته و ابزارهای موبایل](scripts/mobile-core/README.md) را ببینید. امضای شخصی iOS به حساب Apple Developer Program با قابلیت Network Extension و پروفایل‌های امضای سازگار نیاز دارد؛ Personal Team رایگان کافی نیست.

## معماری


```
ui/          React + Zustand + Vite + Tailwind
src-tauri/   فرایند اصلی Tauri 2
crates/      crateهای دامنه‌ای (config-engine / core-supervisor / helper / updater / …)
resources/   هسته sing-box + libcronet (در زمان ساخت دریافت می‌شوند، در مخزن نیستند)
```


در دسکتاپ (Windows / macOS / Linux)، هسته به‌صورت یک فرایند فرزند sidecar اجرا می‌شود و از طریق صفحه مدیریت gRPC کنترل می‌گردد. کارهای نیازمند دسترسی ویژه — راه‌اندازی هسته برای TUN و تصاحب سیستم — در هر سه سکو (macOS / Windows / Linux) به helperهای نوشته‌شده با Rust سپرده می‌شود؛ مسیر پروکسی سیستمی که به helper نیاز ندارد، مستقیماً توسط crate ‏`system-integration` در سمت برنامه مدیریت می‌شود و بازگردانی تنظیمات نیز بر عهده همان است.

در Android، ‏libbox در فرایند برنامه بارگذاری می‌شود و از یکپارچه‌سازی VPN موبایل استفاده می‌کند، نه مسیر دسکتاپ sidecar/helper که در بالا توضیح داده شد.

## مستندات

| فایل | محتوا |
|---|---|
| [docs/architecture.md](docs/architecture.md) | لایه‌بندی فعلی، تراکنش‌های اجرا، DNS / مسیریابی، مرزهای دسترسی ویژه و معیار تفکیک فایل‌های بزرگ (فقط به زبان چینی) |
| [docs/build-and-package.en.md](docs/build-and-package.en.md) | ساخت، CI، ثابت‌های بسته‌بندی، قرارداد انتخاب بسته توسط به‌روزرسان |
| [docs/troubleshooting.fa.md](docs/troubleshooting.fa.md) | محدودیت سازگاری MASQUE، نسخه‌های بدون امضا، صفحه سفید / خرابی تصویر / کرش GPU |

## وابستگی‌های بالادست

| پروژه | نقش |
|---|---|
| [sing-box-polaris (فورک مورد استفاده)](https://github.com/polaris-arch/sing-box-polaris) | فورک هسته مورد استفاده Polaris؛ کد و نسخه ثابت و فایل‌های sing-box-polaris بر اساس مانیفست ساخت انتخاب‌شده تعیین می‌شوند |
| [sing-box (بالادست اصلی)](https://github.com/SagerNet/sing-box) | پروژه اصلی بالادست و پایه فنی؛ با قدردانی از توسعه‌دهندگان |
| [Tauri 2](https://github.com/tauri-apps/tauri) | بستر اجرای دسکتاپ |
| [cronet-go](https://github.com/SagerNet/cronet-go) | libcronet برای NaiveProxy |
| [sing-box-dashboard](https://github.com/SagerNet/sing-box-dashboard) | پنل داخلی |
| [meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) | مجموعه قوانین و داده‌های جغرافیایی (`.srs`) |

حق نشر هر مؤلفه نزد پدیدآورندگان آن باقی است. مؤلفه‌هایی که به شکل زیرفرایند یا فایل باینری یکپارچه شده‌اند در `NOTICE` فهرست شده‌اند؛ وابستگی‌های سطح کد که به خروجی لینک می‌شوند (Tauri / React / چند صد crate زبان Rust) بسته‌به‌بسته در `THIRD-PARTY-LICENSES.md` ثبت شده‌اند.

## دامنه کاربرد و سلب مسئولیت

Polaris یک کلاینت پروکسی شبکه و ابزار عیب‌یابی همه‌منظوره است. این نرم‌افزار گره پروکسی، اشتراک یا سرویس شبکه ارائه، فروش یا نگهداری نمی‌کند. تنها در شرایطی از آن استفاده کنید که قوانین و مقررات محل خود، شرایط خدمات مربوط و مقررات شبکه‌ای را که در آن هستید رعایت می‌کنید و مجوزهای لازم را دارید؛ استفاده از آن برای دسترسی غیرمجاز، نقض حقوق دیگران یا هر سوءاستفاده غیرقانونی دیگر ممنوع است. ارزیابی قابل اعتماد بودن پیکربندی‌ها، گره‌ها و منابع شخص ثالث بر عهده کاربر است و کاربر مسئول رفتار خود و پیامدهای آن است.

این نرم‌افزار «همان‌گونه که هست» ارائه می‌شود و هیچ تضمینی درباره در دسترس بودن شبکه، ناشناس ماندن، امنیت، دسترسی به سرویسی خاص یا یکپارچگی داده‌ها نمی‌دهد. تغییرات TUN، پروکسی سیستمی، DNS و مسیریابی ممکن است اتصال شبکه را موقتاً مختل کند؛ پیش از عملیات مهم از پیکربندی خود پشتیبان بگیرید. جز در مواردی که قانون حاکم به‌صراحت مقرر کرده باشد، نگهدارندگان و مشارکت‌کنندگان مسئول هیچ زیان مستقیم یا غیرمستقیمی که از استفاده یا ناتوانی در استفاده از این نرم‌افزار ناشی شود نیستند. این متن مشاوره حقوقی یا حرفه‌ای نیست.

## پروانه

کد منبع خودِ Polaris با پروانه MIT است (به `LICENSE` مراجعه کنید). **اما شرایط انتشار محصول ساخته‌شده بسته به پلتفرم متفاوت است:**

- **دسکتاپ (Windows / macOS / Linux): MIT.** sing-box (با پروانه GPLv3) به‌صورت فرایند فرزند sidecar یکپارچه شده و بر پایه‌ی موضع mere aggregation بر پروانه این پروژه اثری ندارد. **این موضع در دادگاه آزموده نشده است** — به `NOTICE` مراجعه کنید.
- **اندروید: در کل GPLv3.** در این پلتفرم sing-box تنها می‌تواند به شکل libbox درون فرایند برنامه بارگذاری شود (توصیفگر tun فقط از راه یک واسط درون‌فرایندی در دسترس است)، بنابراین mere aggregation کاربرد ندارد؛ لایه‌ی Kotlin نیز از sing-box-for-android با پروانه GPLv3 پورت شده است. هر کس APK را بگیرد GPLv3 دریافت می‌کند؛ هر کس تنها فایل‌های منبع MIT این مخزن را بردارد همچنان MIT دریافت می‌کند.

مؤلفه‌های شخص ثالث و استدلال کامل در `NOTICE` آمده است.

## روند ستاره‌ها

</div>

<a href="https://www.star-history.com/?repos=polaris-arch%2FPolaris&type=date&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=dark&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=light&legend=top-left" />
    <img alt="Polaris Star History Chart" src="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=light&legend=top-left" />
  </picture>
</a>
