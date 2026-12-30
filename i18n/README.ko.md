<div align="center">

[English](../README.md) · [Español](README.es.md) · [العربية](README.ar.md) · [简体中文](README.zh-Hans.md) · [हिन्दी](README.hi.md) · [Русский](README.ru.md) · [日本語](README.ja.md) · [Português (Brasil)](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · **한국어**

*이 문서와 [영어 README](../README.md)가 다르면 영어 문서가 최신입니다.*

<img src="../docs/assets/icon.png" width="88" height="88" alt="EternalMonitor logo">

# EternalMonitor

iPad나 iPhone을 Windows와 Mac의 보조 모니터로 쓰세요.<br>
영원히 무료. 오픈 소스.

[![다운로드](https://img.shields.io/github/v/release/sidebandstudio/EternalMonitor?style=for-the-badge&label=%EB%8B%A4%EC%9A%B4%EB%A1%9C%EB%93%9C&color=e8ff47&labelColor=e8ff47)](https://eternalmonitor.dev/ko/download.html)
[![문서](https://img.shields.io/badge/%EB%AC%B8%EC%84%9C-333339?style=for-the-badge)](https://eternalmonitor.dev/docs/)
[![Discord](https://img.shields.io/badge/Discord-333339?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/Xc7NykBZ6z)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="../docs/assets/readme/hero.png">
  <img src="../docs/assets/readme/hero.webp" width="860" alt="모니터에 있던 창이 옆의 iPad로 넘어가고, Apple Pencil로 그 안에 작은 배를 그립니다. 이어서 iPhone을 움직이자 PC 영상 통화 속 화면도 함께 움직입니다.">
</picture>

</div>

<a id="download"></a>

## 받기

| 컴퓨터에서 | iPad나 iPhone에서 |
| --- | --- |
| **Windows 10 또는 11**<br>[Windows용 다운로드](https://github.com/sidebandstudio/EternalMonitor/releases/latest/download/EternalMonitor-Setup.exe) | **iPad**<br>[App Store에서 다운로드](https://apps.apple.com/app/id6774838098) |
| **Apple 칩이 탑재된 Mac**<br>[Mac용 다운로드](https://eternalmonitor.dev/ko/download.html#mac) | **iPhone 및 iPhone Duo**<br>[App Store에서 다운로드](https://apps.apple.com/app/id6774838098) |

Windows 설치 프로그램은 서명되어 있으며, SHA-256은 각 [릴리스 페이지](https://github.com/sidebandstudio/EternalMonitor/releases/latest)에서 확인할 수 있습니다.

## 할 수 있는 일

<table>
  <tr>
    <td width="50%" valign="top"><img src="../docs/assets/readme/second-screen.webp" width="400" alt=""><br><b>보조 모니터.</b> 데스크톱 화면을 iPad나 iPhone으로 확장하거나, 원하는 모니터를 최대 120 fps로 미러링하세요.</td>
    <td width="50%" valign="top"><img src="../docs/assets/readme/drawing.webp" width="400" alt=""><br><b>그래픽 태블릿.</b> 쓰던 그림 앱에서 Apple Pencil로 그리세요. 필압과 기울기가 그대로 반영됩니다. 별도의 태블릿 드라이버가 필요 없습니다.</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/touch-and-sound.webp" width="400" alt=""><br><b>터치, 키보드, 소리.</b> iPad나 iPhone에서 탭하고 스크롤하며, 외장 키보드로 입력하고 컴퓨터 소리도 들을 수 있습니다.</td>
    <td valign="top"><img src="../docs/assets/readme/cable.webp" width="400" alt=""><br><b>Wi-Fi 또는 케이블.</b> 로컬 네트워크로 연결하거나 USB 케이블을 꽂으세요. 케이블을 쓰면 충전도 됩니다.</td>
  </tr>
  <tr>
    <td valign="top"><img src="../docs/assets/readme/webcam.webp" width="400" alt=""><br><b>웹캠.</b> Windows 11의 Zoom, Teams, Discord에서 iPhone이나 iPad를 1080p 카메라로 쓰세요. 카메라는 직접 탭해서 허용해야만 켜집니다.</td>
    <td valign="top"><img src="../docs/assets/readme/deck.webp" width="400" alt=""><br><b>Deck.</b> 음량, 마이크, 음악, 단축키, 프로그램, 폴더, 웹페이지, OBS용 버튼을 iPad나 iPhone에 배치해 쓰세요.</td>
  </tr>
</table>

## 영원히 무료

EternalMonitor는 영원히 무료입니다. 구독, 유료 버전, 체험 기간, 광고, 계정이 모두 없습니다. 코드는 바로 이곳에 MIT 라이선스 오픈 소스로 공개되어 있어 누구도 이를 빼앗거나 없앨 수 없습니다.

## 도움말

- [문서 읽기](https://eternalmonitor.dev/docs/)
- [문제 해결하기](https://eternalmonitor.dev/docs/fix-a-problem/)
- [Discord에서 물어보기](https://discord.gg/Xc7NykBZ6z)
- [이슈 등록하기](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose)

## 소스 코드에서 빌드하기

명령어 하나면 빌드 준비가 끝납니다.

```bash
scripts/setup.sh    # Mac or Linux
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1    # Windows
```

[EM Dev](../CONTRIBUTING.md#test-with-em-dev)에서 기존 설정을 유지한 채 변경 사항을 테스트하거나 [코드 없이 기여해 보세요](https://github.com/sidebandstudio/EternalMonitor/labels/no%20code%20needed).

Windows, macOS, iPad 앱, 테스트, 환경 변수는 [빌드 가이드](https://eternalmonitor.dev/docs/build/)를 참고하세요. 작동 방식은 [ARCHITECTURE.md](../ARCHITECTURE.md)에 설명되어 있습니다.

## 함께하기

코딩을 몰라도 도울 수 있습니다. 문서의 오타 수정, 번역, 내 기기에서 써 본 결과 공유, [처음 하기 좋은 이슈](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue) 중 무엇이든 좋습니다. 시작하는 방법은 [CONTRIBUTING.md](../CONTRIBUTING.md)에 있습니다.

## 만든 사람들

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

## 라이선스

EternalMonitor는 [MIT 라이선스](../LICENSE)로 배포됩니다. © 2026 Sideband Studio.
Windows 설치 프로그램에는 [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver)와 FFmpeg를 비롯한 타사 구성 요소도 들어 있으며, 각각의 라이선스를 따릅니다.
