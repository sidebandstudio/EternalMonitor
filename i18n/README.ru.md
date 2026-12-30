<div align="center">

[English](../README.md) · [Español](README.es.md) · [العربية](README.ar.md) · [简体中文](README.zh-Hans.md) · [हिन्दी](README.hi.md) · **Русский** · [日本語](README.ja.md) · [Português (Brasil)](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [한국어](README.ko.md)

*Если эта страница отличается от [английского README](../README.md), актуальна английская версия.*

<img src="../docs/assets/icon.png" width="88" height="88" alt="EternalMonitor logo">

# EternalMonitor

Используйте iPad или iPhone как второй экран для Windows и Mac.<br>
Бесплатно навсегда. Открытый код.

[![Скачать](https://img.shields.io/github/v/release/sidebandstudio/EternalMonitor?style=for-the-badge&label=%D0%A1%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C&color=e8ff47&labelColor=e8ff47)](https://eternalmonitor.dev/ru/download.html)
[![Документация](https://img.shields.io/badge/%D0%94%D0%BE%D0%BA%D1%83%D0%BC%D0%B5%D0%BD%D1%82%D0%B0%D1%86%D0%B8%D1%8F-333339?style=for-the-badge)](https://eternalmonitor.dev/docs/)
[![Discord](https://img.shields.io/badge/Discord-333339?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/Xc7NykBZ6z)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="../docs/assets/readme/hero.png">
  <img src="../docs/assets/readme/hero.webp" width="860" alt="Окно переходит с монитора на iPad рядом. Apple Pencil рисует в нём лодку. Затем двигается iPhone, а вместе с ним и картинка в видеозвонке на ПК.">
</picture>

</div>

<a id="download"></a>

## Как установить

| На компьютер | На iPad или iPhone |
| --- | --- |
| **Windows 10 или 11**<br>[Скачать для Windows](https://github.com/sidebandstudio/EternalMonitor/releases/latest/download/EternalMonitor-Setup.exe) | **iPad**<br>[Загрузить в App Store](https://apps.apple.com/app/id6774838098) |
| **Mac с чипом Apple**<br>[Скачать для Mac](https://eternalmonitor.dev/ru/download.html#mac) | **iPhone и iPhone Duo**<br>[Загрузить в App Store](https://apps.apple.com/app/id6774838098) |

Установщик для Windows подписан, а его SHA-256 указан на [странице каждого выпуска](https://github.com/sidebandstudio/EternalMonitor/releases/latest).

## Что он умеет

<table>
  <tr>
    <td width="50%" valign="top"><img src="../docs/assets/readme/second-screen.webp" width="400" alt=""><br><b>Второй экран.</b> Расширьте рабочий стол на iPad или iPhone или повторите на нём любой монитор. До 120 fps.</td>
    <td width="50%" valign="top"><img src="../docs/assets/readme/drawing.webp" width="400" alt=""><br><b>Графический планшет.</b> Рисуйте в любимых программах: Apple Pencil передаёт нажим и наклон. Драйвер планшета не нужен.</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/touch-and-sound.webp" width="400" alt=""><br><b>Касания, клавиатура и звук.</b> Нажимайте, листайте, печатайте на физической клавиатуре и слушайте звук компьютера на iPad или iPhone.</td>
    <td valign="top"><img src="../docs/assets/readme/cable.webp" width="400" alt=""><br><b>Wi-Fi или кабель.</b> Подключайтесь по локальной сети или по кабелю USB, который заодно заряжает устройство.</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/webcam.webp" width="400" alt=""><br><b>Веб-камера.</b> Используйте iPhone или iPad как камеру 1080p в Zoom, Teams или Discord на Windows 11. Она включится, только когда вы разрешите это касанием.</td>
    <td valign="top"><img src="../docs/assets/readme/deck.webp" width="400" alt=""><br><b>Deck.</b> Добавьте на iPad или iPhone кнопки для громкости, микрофона, музыки, сочетаний клавиш, программ, папок, веб-страниц и OBS.</td>
  </tr>
</table>

## Бесплатно навсегда

EternalMonitor бесплатен навсегда. Без подписки, платной версии, пробного периода, рекламы и учётной записи. Код открыт по лицензии MIT и лежит прямо здесь, так что никто его у вас не отнимет.

## Помощь

- [Открыть документацию](https://eternalmonitor.dev/docs/)
- [Решить проблему](https://eternalmonitor.dev/docs/fix-a-problem/)
- [Спросить в Discord](https://discord.gg/Xc7NykBZ6z)
- [Создать issue](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose)

## Сборка из исходного кода

Одна команда подготовит всё для сборки.

```bash
scripts/setup.sh    # Mac or Linux
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1    # Windows
```

[Проверьте изменения в EM Dev](../CONTRIBUTING.md#test-with-em-dev) с отдельными настройками или [помогите без программирования](https://github.com/sidebandstudio/EternalMonitor/labels/no%20code%20needed).

В [руководстве по сборке](https://eternalmonitor.dev/docs/build/) есть всё о сборке для Windows, macOS и iPad, о тестах и переменных окружения. Как всё устроено, рассказывает [ARCHITECTURE.md](../ARCHITECTURE.md).

## Присоединяйтесь

Чтобы помочь, не нужно уметь программировать. Начните с опечатки в документации, перевода, отзыва о работе на вашем устройстве или [простой задачи для новичков](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue). С чего начать, написано в [CONTRIBUTING.md](../CONTRIBUTING.md).

## Кто делает EternalMonitor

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

## Лицензия

EternalMonitor распространяется по [лицензии MIT](../LICENSE), © 2026 Sideband Studio.
В установщик для Windows также входят сторонние компоненты со своими лицензиями, в том числе [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) и FFmpeg.
