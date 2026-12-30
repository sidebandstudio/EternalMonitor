<div align="center">

[English](../README.md) · [Español](README.es.md) · [العربية](README.ar.md) · [简体中文](README.zh-Hans.md) · [हिन्दी](README.hi.md) · [Русский](README.ru.md) · **日本語** · [Português (Brasil)](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [한국어](README.ko.md)

*このページと [英語の README](../README.md) に相違がある場合は、英語版が最新版です。*

<img src="../docs/assets/icon.png" width="88" height="88" alt="EternalMonitor logo">

# EternalMonitor

iPad や iPhone を、Windows と Mac のサブモニターに。<br>
ずっと無料。オープンソース。

[![ダウンロード](https://img.shields.io/github/v/release/sidebandstudio/EternalMonitor?style=for-the-badge&label=%E3%83%80%E3%82%A6%E3%83%B3%E3%83%AD%E3%83%BC%E3%83%89&color=e8ff47&labelColor=e8ff47)](https://eternalmonitor.dev/ja/download.html)
[![ドキュメント](https://img.shields.io/badge/%E3%83%89%E3%82%AD%E3%83%A5%E3%83%A1%E3%83%B3%E3%83%88-333339?style=for-the-badge)](https://eternalmonitor.dev/docs/)
[![Discord](https://img.shields.io/badge/Discord-333339?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/Xc7NykBZ6z)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="../docs/assets/readme/hero.png">
  <img src="../docs/assets/readme/hero.webp" width="860" alt="モニターのウィンドウが隣の iPad へ移り、そこに Apple Pencil で船を描きます。続いて iPhone を動かすと、パソコンのビデオ通話に映る映像も一緒に動きます。">
</picture>

</div>

<a id="download"></a>

## 入手する

| パソコンに | iPad や iPhone に |
| --- | --- |
| **Windows 10 または 11**<br>[Windows 版をダウンロード](https://github.com/sidebandstudio/EternalMonitor/releases/latest/download/EternalMonitor-Setup.exe) | **iPad**<br>[App Store からダウンロード](https://apps.apple.com/app/id6774838098) |
| **Apple チップ搭載の Mac**<br>[Mac 版をダウンロード](https://eternalmonitor.dev/ja/download.html#mac) | **iPhone と iPhone Duo**<br>[App Store からダウンロード](https://apps.apple.com/app/id6774838098) |

Windows 版のインストーラーは署名済みです。SHA-256 は各[リリースページ](https://github.com/sidebandstudio/EternalMonitor/releases/latest)に載っています。

## できること

<table>
  <tr>
    <td width="50%" valign="top"><img src="../docs/assets/readme/second-screen.webp" width="400" alt=""><br><b>サブモニター。</b>デスクトップを iPad や iPhone に広げたり、好きなモニターを最大 120 fps でミラーリングしたりできます。</td>
    <td width="50%" valign="top"><img src="../docs/assets/readme/drawing.webp" width="400" alt=""><br><b>ペンタブレット。</b>いつものお絵かきアプリで、Apple Pencil の筆圧と傾きを使って描けます。タブレット用のドライバーはいりません。</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/touch-and-sound.webp" width="400" alt=""><br><b>タッチ、キーボード、音声。</b>iPad や iPhone でタップやスクロールができ、外付けキーボードでの入力も、パソコンの音の再生もできます。</td>
    <td valign="top"><img src="../docs/assets/readme/cable.webp" width="400" alt=""><br><b>Wi-Fi でもケーブルでも。</b>ローカルネットワークでつなぐほか、USB ケーブルなら充電しながら使えます。</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/webcam.webp" width="400" alt=""><br><b>Web カメラ。</b>Windows 11 の Zoom、Teams、Discord で、iPhone や iPad を 1080p のカメラとして使えます。カメラがオンになるのは、タップして許可したときだけです。</td>
    <td valign="top"><img src="../docs/assets/readme/deck.webp" width="400" alt=""><br><b>Deck。</b>音量、マイク、音楽、ショートカット、アプリ、フォルダ、Web ページ、OBS のボタンを、iPad や iPhone に並べられます。</td>
  </tr>
</table>

## ずっと無料

EternalMonitor はずっと無料です。サブスクも有料版も試用期限も広告もなく、アカウントもいりません。コードは MIT ライセンスのオープンソースとしてここで公開しているので、誰かに取り上げられることもありません。

## ヘルプ

- [ドキュメントを読む](https://eternalmonitor.dev/docs/)
- [問題を解決する](https://eternalmonitor.dev/docs/fix-a-problem/)
- [Discord で質問する](https://discord.gg/Xc7NykBZ6z)
- [Issue を作成](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose)

## ソースからビルド

コマンド 1 つで、ビルドの準備が整います。

```bash
scripts/setup.sh    # Mac or Linux
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1    # Windows
```

[EM Dev](../CONTRIBUTING.md#test-with-em-dev) では通常版とは別の設定で変更を試せます。[コードを書かずに協力する方法](https://github.com/sidebandstudio/EternalMonitor/labels/no%20code%20needed)もあります。

Windows、macOS、iPad アプリ、テスト、環境変数については[ビルドガイド](https://eternalmonitor.dev/docs/build/)をご覧ください。仕組みは [ARCHITECTURE.md](../ARCHITECTURE.md) で説明しています。

## 参加する

コードを書いたことがなくても大丈夫です。ドキュメントの誤字の修正、翻訳、お使いの機器での動作報告、[はじめての方向けの Issue](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue) など、できるところから始めてください。始め方は [CONTRIBUTING.md](../CONTRIBUTING.md) にあります。

## 作った人たち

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

## ライセンス

EternalMonitor は [MIT ライセンス](../LICENSE)で公開しています。© 2026 Sideband Studio.
Windows 版のインストーラーには、[Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) や FFmpeg など、第三者のコンポーネントも含まれています。これらにはそれぞれのライセンスが適用されます。
