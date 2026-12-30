<div align="center">

[English](../README.md) · [Español](README.es.md) · [العربية](README.ar.md) · **简体中文** · [हिन्दी](README.hi.md) · [Русский](README.ru.md) · [日本語](README.ja.md) · [Português (Brasil)](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [한국어](README.ko.md)

*如果本页与 [英文 README](../README.md) 有差异，请以英文版为准。*

<img src="../docs/assets/icon.png" width="88" height="88" alt="EternalMonitor logo">

# EternalMonitor

把 iPad 或 iPhone 变成 Windows 和 Mac 的副屏。<br>
永久免费，开源。

[![下载](https://img.shields.io/github/v/release/sidebandstudio/EternalMonitor?style=for-the-badge&label=%E4%B8%8B%E8%BD%BD&color=e8ff47&labelColor=e8ff47)](https://eternalmonitor.dev/zh-hans/download.html)
[![文档](https://img.shields.io/badge/%E6%96%87%E6%A1%A3-333339?style=for-the-badge)](https://eternalmonitor.dev/docs/)
[![Discord](https://img.shields.io/badge/Discord-333339?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/Xc7NykBZ6z)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="../docs/assets/readme/hero.png">
  <img src="../docs/assets/readme/hero.webp" width="860" alt="一个窗口从显示器移到旁边的 iPad 上，Apple Pencil 在里面画了一条小船。接着 iPhone 动了动，电脑上视频通话的画面也跟着动。">
</picture>

</div>

<a id="download"></a>

## 获取

| 在电脑上 | 在 iPad 或 iPhone 上 |
| --- | --- |
| **Windows 10 或 11**<br>[下载 Windows 版](https://github.com/sidebandstudio/EternalMonitor/releases/latest/download/EternalMonitor-Setup.exe) | **iPad**<br>[在 App Store 下载](https://apps.apple.com/app/id6774838098) |
| **搭载 Apple 芯片的 Mac**<br>[下载 Mac 版](https://eternalmonitor.dev/zh-hans/download.html#mac) | **iPhone 和 iPhone Duo**<br>[在 App Store 下载](https://apps.apple.com/app/id6774838098) |

Windows 安装程序带有数字签名，每个[发布页面](https://github.com/sidebandstudio/EternalMonitor/releases/latest)都列出了它的 SHA-256。

## 能做什么

<table>
  <tr>
    <td width="50%" valign="top"><img src="../docs/assets/readme/second-screen.webp" width="400" alt=""><br><b>副屏。</b>把桌面扩展到 iPad 或 iPhone 上，也可以镜像任意一台显示器，最高 120 fps。</td>
    <td width="50%" valign="top"><img src="../docs/assets/readme/drawing.webp" width="400" alt=""><br><b>数位板。</b>在你常用的绘画软件里用 Apple Pencil 画画，支持压感和倾斜，不用装数位板驱动。</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/touch-and-sound.webp" width="400" alt=""><br><b>触控、键盘和声音。</b>在 iPad 或 iPhone 上点按、滚动，用外接键盘打字，还能播放电脑的声音。</td>
    <td valign="top"><img src="../docs/assets/readme/cable.webp" width="400" alt=""><br><b>Wi-Fi 或数据线。</b>可以走本地网络，也可以插上 USB 数据线，边用边充电。</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/webcam.webp" width="400" alt=""><br><b>摄像头。</b>在 Windows 11 上，把 iPhone 或 iPad 当作 Zoom、Teams 或 Discord 的 1080p 摄像头。只有你点按允许后，摄像头才会打开。</td>
    <td valign="top"><img src="../docs/assets/readme/deck.webp" width="400" alt=""><br><b>Deck。</b>在 iPad 或 iPhone 上放些按钮，用来调音量、控制麦克风和音乐、使用快捷键、打开程序、文件夹和网页，还能控制 OBS。</td>
  </tr>
</table>

## 永久免费

EternalMonitor 永久免费，没有订阅、付费版、试用期和广告，也不需要注册账号。代码就在这里，以 MIT 许可证开源，谁也拿不走。

## 帮助

- [阅读文档](https://eternalmonitor.dev/docs/)
- [解决问题](https://eternalmonitor.dev/docs/fix-a-problem/)
- [在 Discord 上提问](https://discord.gg/Xc7NykBZ6z)
- [提交 issue](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose)

## 从源码构建

一条命令就能准备好构建环境。

```bash
scripts/setup.sh    # Mac or Linux
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1    # Windows
```

用设置独立的 [EM Dev](../CONTRIBUTING.md#test-with-em-dev) 测试改动，也可以[不写代码就参与贡献](https://github.com/sidebandstudio/EternalMonitor/labels/no%20code%20needed)。

Windows、macOS、iPad 应用、测试和环境变量的说明，请看[构建指南](https://eternalmonitor.dev/docs/build/)。想了解它的工作原理，请看 [ARCHITECTURE.md](../ARCHITECTURE.md)。

## 一起参与

不会写代码也能帮忙。可以先改改文档里的错别字、做点翻译、告诉我们它在你的设备上用得怎么样，或者挑一个[适合新手的 issue](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue)。入门方法请看 [CONTRIBUTING.md](../CONTRIBUTING.md)。

## 由这些人打造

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

## 许可证

EternalMonitor 以 [MIT 许可证](../LICENSE)发布，© 2026 Sideband Studio。
Windows 安装程序还包含一些第三方组件，它们各有自己的许可证，其中包括 [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) 和 FFmpeg。
