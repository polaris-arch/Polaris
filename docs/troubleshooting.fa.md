# عیب‌یابی

<div align="center">

[简体中文](troubleshooting.md) · [English](troubleshooting.en.md) · [繁體中文](troubleshooting.zh-TW.md) · [Русский](troubleshooting.ru.md) · **فارسی**

</div>

<div dir="rtl">

## پیام‌های نخستین اجرا (macOS / Windows)

بسته را از [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) دریافت کنید و در صورت وجود، مقدار `SHA256SUMS` را بررسی کنید. اگر منبع یا یکپارچگی فایل قابل تأیید نیست، ادامه ندهید. راهنمای macOS در [README](../README.fa.md) آمده است.

## صفحه سفید / خرابی تصویر / کرش‌های پیاپی فرایند GPU

بیشتر در درایورهای اختصاصی NVIDIA، ماشین‌های مجازی (کارت گرافیک مجازی QEMU) و دسکتاپ راه دور (xrdp) دیده می‌شود — محیط‌هایی که شتاب‌دهی سخت‌افزاری درست ندارند. لایه ترکیب‌کننده webview فریمی تولید نمی‌کند، اما **خود هسته پروکسی تحت تأثیر نیست** و به کار و انتقال ترافیک ادامه می‌دهد.

**رابط کاربری هنوز کار می‌کند** (صفحه سفید یا خرابی تصویر گاه‌به‌گاه؛ با بازکردن دوباره پنجره می‌توان وارد شد) ← تنظیمات ← نمایش ← «سازگاری گرافیکی» ← «شتاب‌دهی سخت‌افزاری» را خاموش کنید ← Polaris را دوباره اجرا کنید. (این بخش در macOS نمایش داده نمی‌شود: WKWebView کلید پشتیبانی‌شده‌ای برای غیرفعال‌کردن GPU ندارد.)

**رابط کاربری اصلاً باز نمی‌شود** (از ابتدا کاملاً سفید و تنظیمات در دسترس نیست) ← هیچ‌کدام از دو راه زیر **به رابط کاربری نیاز ندارند**:

### ۱. ویرایش مستقیم config.json

Polaris را ببندید، در سطح بالای فایل پیکربندی مقدار `"hardwareAcceleration": false` را اضافه کنید و دوباره اجرا کنید:

| سکو | مسیر |
|---|---|
| Linux | `~/.config/com.polarisarch.polaris/polaris/config.json` |
| Windows | `%APPDATA%\com.polarisarch.polaris\polaris\config.json` |
| macOS | `~/Library/Application Support/com.polarisarch.polaris/polaris/config.json` |

</div>

```json
{
  "hardwareAcceleration": false
}
```

<div dir="rtl">

خواندن پیکربندی عمداً «تحمل خطا در اولویت» طراحی شده است: فایل خراب یا نوع نادرست فیلد همیشه به «به‌صورت پیش‌فرض روشن» بازمی‌گردد، بنابراین مقدار نادرست این کلید نمی‌تواند اجرای برنامه را خراب کند (به `src-tauri/src/graphics_compat.rs` مراجعه کنید — متن خام پیش از ساخت پنجره مستقیماً خوانده می‌شود و به موفقیت مونتاژ store وابسته نیست).

### ۲. متغیرهای محیطی سکو (آزمایش یک‌باره، بدون تغییر پیکربندی)

این متغیرها را خود WebKitGTK / WebView2 **به‌صورت بومی** می‌خوانند و نیازی به همکاری برنامه ندارند، پس برای یک آزمایش یک‌باره مناسب‌اند.

**Linux**: Polaris عمداً متغیرهای هم‌نامی را که خودتان تنظیم کرده‌اید بازنویسی نمی‌کند، پس آزمایش موقت هنگام عیب‌یابی توسط برنامه مختل نمی‌شود.

</div>

```bash
# Linux (WebKitGTK) — DMABUF اصلاح اصلی صفحه سفید در NVIDIA است، COMPOSITING کرش هنگام تغییر اندازه را پوشش می‌دهد
WEBKIT_DISABLE_DMABUF_RENDERER=1 WEBKIT_DISABLE_COMPOSITING_MODE=1 polaris
```

```powershell
# Windows (WebView2)
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--disable-gpu"; .\Polaris.exe
```

<div dir="rtl">

**Windows**: **وقتی Polaris با دسترسی مدیر سیستم (Administrator) اجرا شود، WebView2 این متغیر محیطی را نادیده می‌گیرد**
([مستندات مایکروسافت](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/security#for-an-elevated-host-app-use-appropriate-override-flags)).
برای اعمال دائمی، یا هنگام اجرا با دسترسی مدیر سیستم، به‌جای آن از گزینه پیکربندی بخش ۱ استفاده کنید — که از طریق API مربوط به WebView2 ارسال می‌شود و در هر دو حالت اجرا کار می‌کند.

در macOS کلید معادلی وجود ندارد (WKWebView رابط برنامه‌نویسی عمومی ارائه نمی‌دهد و WebKit #26651 مدت‌هاست پیاده‌سازی نشده)، بنابراین `hardwareAcceleration` در macOS بی‌اثر است — برنامه صادقانه یک هشدار در گزارش ثبت می‌کند و ادعا نمی‌کند که اعمال شده است. اگر در macOS با صفحه سفید روبه‌رو شدید، لطفاً یک issue باز کنید و گزارش‌ها را از این مسیر پیوست کنید:
`~/Library/Application Support/com.polarisarch.polaris/polaris/logs/` (در Linux مسیر `~/.config/...` و در Windows مسیر `%APPDATA%\...` با همان نام پوشه `logs/`).

> هر دو کلید در واقع یک کلید هستند: `hardwareAcceleration` (با معنای مثبت، مقدار پیش‌فرض `true` یعنی روشن). هر تغییری تنها پس از **راه‌اندازی مجدد کامل برنامه** اعمال می‌شود — متغیرهای محیطی فقط در همان لحظه ساخت webview خوانده می‌شوند.

## سازگاری MASQUE

MASQUE از پیاده‌سازی خود sing-box استفاده می‌کند و از اتصال رسمی MASQUE کلادفلر، از جمله WARP از طریق MASQUE، پشتیبانی نمی‌کند. این محدودیت فقط مربوط به همین روش اتصال است.

</div>
