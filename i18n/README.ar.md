<div dir="rtl">

<div align="center">

[English](../README.md) · [Español](README.es.md) · **العربية** · [简体中文](README.zh-Hans.md) · [हिन्दी](README.hi.md) · [Русский](README.ru.md) · [日本語](README.ja.md) · [Português (Brasil)](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [한국어](README.ko.md)

*إذا اختلفت هذه الصفحة عن [ملف README الإنجليزي](../README.md)، فالنسخة الإنجليزية هي الأحدث.*

<img src="../docs/assets/icon.png" width="88" height="88" alt="EternalMonitor logo">

# EternalMonitor

استخدم iPad أو iPhone كشاشة ثانية لـ Windows وMac.<br>
مجاني للأبد. مفتوح المصدر.

[![تنزيل](https://img.shields.io/github/v/release/sidebandstudio/EternalMonitor?style=for-the-badge&label=Download&color=e8ff47&labelColor=e8ff47)](https://eternalmonitor.dev/ar/download.html)
[![المستندات](https://img.shields.io/badge/Docs-333339?style=for-the-badge)](https://eternalmonitor.dev/docs/)
[![Discord](https://img.shields.io/badge/Discord-333339?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/Xc7NykBZ6z)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="../docs/assets/readme/hero.png">
  <img src="../docs/assets/readme/hero.webp" width="860" alt="تنتقل نافذة من شاشة الكمبيوتر إلى iPad بجانبها، ويرسم فيها Apple Pencil قاربًا. ثم يتحرك iPhone، فتتحرك معه الصورة في مكالمة فيديو على الكمبيوتر.">
</picture>

</div>

<a id="download"></a>

## احصل عليه

| على الكمبيوتر | على iPad أو iPhone |
| --- | --- |
| **نظام Windows 10 أو 11**<br>[تنزيل لـ Windows](https://github.com/sidebandstudio/EternalMonitor/releases/latest/download/EternalMonitor-Setup.exe) | **iPad**<br>[تنزيل من App Store](https://apps.apple.com/app/id6774838098) |
| **جهاز Mac بشريحة Apple**<br>[تنزيل لـ Mac](https://eternalmonitor.dev/ar/download.html#mac) | **هاتف iPhone أو iPhone Duo**<br>[تنزيل من App Store](https://apps.apple.com/app/id6774838098) |

مثبّت Windows موقّع رقميًا، وتجد قيمة SHA-256 الخاصة به في كل [صفحة إصدار](https://github.com/sidebandstudio/EternalMonitor/releases/latest).

## ماذا يفعل

<table>
  <tr>
    <td width="50%" valign="top"><img src="../docs/assets/readme/second-screen.webp" width="400" alt=""><br><b>شاشة ثانية.</b> وسّع سطح المكتب إلى iPad أو iPhone، أو اعكس عليه أي شاشة بسرعة تصل إلى 120 fps.</td>
    <td width="50%" valign="top"><img src="../docs/assets/readme/drawing.webp" width="400" alt=""><br><b>لوح رسم.</b> ارسم في تطبيقات الرسم التي تستخدمها بقلم Apple Pencil، مع استجابة للضغط والإمالة. لا حاجة إلى برنامج تعريف للوح.</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/touch-and-sound.webp" width="400" alt=""><br><b>اللمس ولوحة المفاتيح والصوت.</b> اضغط ومرّر واكتب بلوحة مفاتيح خارجية، واستمع إلى صوت الكمبيوتر من iPad أو iPhone.</td>
    <td valign="top"><img src="../docs/assets/readme/cable.webp" width="400" alt=""><br><b>عبر Wi-Fi أو كابل.</b> اتصل عبر شبكتك المحلية، أو وصّل كابل USB يشحن جهازك أيضًا.</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/webcam.webp" width="400" alt=""><br><b>كاميرا ويب.</b> استخدم iPhone أو iPad ككاميرا بدقة 1080p في Zoom أو Teams أو Discord على Windows 11. لا تعمل الكاميرا إلا بعد أن تضغط للسماح بها.</td>
    <td valign="top"><img src="../docs/assets/readme/deck.webp" width="400" alt=""><br><b>أزرار Deck.</b> ضع على iPad أو iPhone أزرارًا لمستوى الصوت والميكروفون والموسيقى والاختصارات والبرامج والمجلدات وصفحات الويب وOBS.</td>
  </tr>
</table>

## مجاني للأبد

تطبيق EternalMonitor مجاني للأبد. بلا اشتراك ولا نسخة مدفوعة ولا فترة تجريبية ولا إعلانات ولا حساب. الشيفرة هنا أمامك، مفتوحة المصدر بترخيص MIT، فلا يمكن لأحد أن يأخذها منك.

## المساعدة

- [اقرأ المستندات](https://eternalmonitor.dev/docs/)
- [حل مشكلة](https://eternalmonitor.dev/docs/fix-a-problem/)
- [اسأل على Discord](https://discord.gg/Xc7NykBZ6z)
- [افتح issue](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose)

## البناء من المصدر

أمر واحد يجهّز لك كل ما يلزم للبناء.

```bash
scripts/setup.sh    # Mac or Linux
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1    # Windows
```

[جرّب EM Dev](../CONTRIBUTING.md#test-with-em-dev) لاختبار التغييرات بإعدادات منفصلة، أو [ساهم من دون كتابة كود](https://github.com/sidebandstudio/EternalMonitor/labels/no%20code%20needed).

راجع [دليل البناء](https://eternalmonitor.dev/docs/build/) لمعرفة ما يخص Windows وmacOS وتطبيق iPad والاختبارات ومتغيرات البيئة. ويشرح [ARCHITECTURE.md](../ARCHITECTURE.md) كيف يعمل التطبيق.

## شارك معنا

يمكنك المساعدة حتى دون خبرة في البرمجة. ابدأ بتصحيح خطأ إملائي في المستندات، أو بترجمة، أو أخبرنا كيف يعمل التطبيق على جهازك، أو اختر [مهمة مناسبة للبداية](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue). اقرأ [CONTRIBUTING.md](../CONTRIBUTING.md) لتعرف كيف تبدأ.

## صنعه هؤلاء

<!-- contributors:start -->
<a href="https://github.com/whoisaldo"><img src="../.github/contributors/whoisaldo.webp" width="64" height="64" alt="Ali Younes" title="Ali Younes"></a>
<a href="https://github.com/Alitleis123"><img src="../.github/contributors/alitleis123.webp" width="64" height="64" alt="Ali Tleis" title="Ali Tleis"></a>
<a href="https://github.com/itsmankirat"><img src="../.github/contributors/itsmankirat.webp" width="64" height="64" alt="Mankirat Singh" title="Mankirat Singh"></a>
<a href="https://github.com/Duresa7"><img src="../.github/contributors/duresa7.webp" width="64" height="64" alt="Duresa Kadi" title="Duresa Kadi"></a>
<a href="https://github.com/Mehmet-2222"><img src="../.github/contributors/mehmet-2222.webp" width="64" height="64" alt="Mehmet" title="Mehmet"></a>
<a href="https://github.com/Karan4248"><img src="../.github/contributors/karan4248.webp" width="64" height="64" alt="Karan anand" title="Karan anand"></a>
<a href="https://github.com/closedtab"><img src="../.github/contributors/closedtab.webp" width="64" height="64" alt="Jasiu" title="Jasiu"></a>
<a href="https://github.com/Kivan12"><img src="../.github/contributors/kivan12.webp" width="64" height="64" alt="Kivan12" title="Kivan12"></a>
<a href="https://github.com/Ceylan-T"><img src="../.github/contributors/ceylan-t.webp" width="64" height="64" alt="Ceylan_Tao" title="Ceylan_Tao"></a>
<a href="https://github.com/piyushkumarr16"><img src="../.github/contributors/piyushkumarr16.webp" width="64" height="64" alt="Piyush Kumar" title="Piyush Kumar"></a>
<a href="https://github.com/StrillexC"><img src="../.github/contributors/strillexc.webp" width="64" height="64" alt="StrillexC" title="StrillexC"></a>
<a href="https://github.com/Feycry"><img src="../.github/contributors/feycry.webp" width="64" height="64" alt="Feycry" title="Feycry"></a>
<a href="https://github.com/naman0r"><img src="../.github/contributors/naman0r.webp" width="64" height="64" alt="Naman Rusia" title="Naman Rusia"></a>
<a href="https://github.com/zhll6502-glitch"><img src="../.github/contributors/zhll6502-glitch.webp" width="64" height="64" alt="zhll6502-glitch" title="zhll6502-glitch"></a>
<a href="https://github.com/Song-d-s"><img src="../.github/contributors/song-d-s.webp" width="64" height="64" alt="Dansaem Song" title="Dansaem Song"></a>
<a href="https://github.com/shijianover"><img src="../.github/contributors/shijianover.webp" width="64" height="64" alt="shijianover" title="shijianover"></a>
<a href="../CONTRIBUTING.md"><img src="../.github/contributors/you.svg" width="64" height="64" alt="You?" title="Join them"></a>
<!-- contributors:end -->

## الترخيص

يصدر EternalMonitor بموجب [ترخيص MIT](../LICENSE)، © 2026 Sideband Studio.
يتضمن مثبّت Windows أيضًا مكونات من جهات أخرى، لكل منها ترخيصه، ومنها [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) وFFmpeg.

</div>
