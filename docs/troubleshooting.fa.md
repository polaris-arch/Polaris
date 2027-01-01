# عیب‌یابی

<div align="center">

[简体中文](troubleshooting.md) · [English](troubleshooting.en.md) · [繁體中文](troubleshooting.zh-TW.md) · [Русский](troubleshooting.ru.md) · **فارسی**

</div>

<div dir="rtl">

## پیام‌های نخستین اجرا (macOS / Windows)

بسته را از [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) دریافت کنید و در صورت وجود، مقدار `SHA256SUMS` را بررسی کنید. اگر منبع یا یکپارچگی فایل قابل تأیید نیست، ادامه ندهید. راهنمای macOS در [README](../README.fa.md) آمده است.

## پنجرهٔ خالی یا تصویر به‌هم‌ریخته در دسکتاپ

در **ویندوز و لینوکس**، در «تنظیمات ← نمایش ← سازگاری گرافیکی» گزینهٔ «شتاب سخت‌افزاری» را خاموش کنید. Polaris را کامل ببندید و دوباره باز کنید تا نتیجهٔ رندر نرم‌افزاری را ببینید.

**اگر پنجره خالی است یا پاسخ نمی‌دهد**، Polaris را ببندید و از فایل `config.json` در مسیر جدول زیر نسخهٔ پشتیبان بگیرید. هر بار فقط یک گزینه را در سطح اصلی فایل تغییر دهید و بقیه را دست‌نخورده بگذارید.

- در macOS و ویندوز ۱۱ با پشتیبانی از Mica، برای پس‌زمینهٔ یکدست از `"windowEffects": false` استفاده کنید.
- در ویندوز و لینوکس، برای رندر نرم‌افزاری از `"hardwareAcceleration": false` استفاده کنید.

فایل را ذخیره کنید و Polaris را دوباره باز کنید. برای بازگشت به حالت پیش‌فرض، برنامه را ببندید، مقدار تغییرکرده را به `true` برگردانید و برنامه را دوباره باز کنید.

| سکو | مسیر |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

در لینوکس، اگر `XDG_CONFIG_HOME` یک مسیر مطلق است، آن را جایگزین `~/.config` کنید. اگر مشکل باقی ماند، پوشهٔ `logs/` کنار فایل تنظیمات را بررسی کنید.

## سازگاری MASQUE

MASQUE از پیاده‌سازی خود sing-box استفاده می‌کند و از اتصال رسمی MASQUE کلادفلر، از جمله WARP از طریق MASQUE، پشتیبانی نمی‌کند. این محدودیت فقط مربوط به همین روش اتصال است.

</div>
