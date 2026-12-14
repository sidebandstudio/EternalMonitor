# Directories and listings

Copy for the sites that list free and open source apps. Each listing is a
page that ranks for searches like "spacedesk alternative" and sends visitors
to the site and the repo. Submit them from your own accounts. Nothing here is
submitted automatically.

Every claim below comes from the website (docs/index.html,
docs/alternatives.html, docs/ipad-drawing-tablet-windows.html). Keep edits to
what those pages say.

## Shared copy

**Name.** EternalMonitor

**Website.** https://eternalmonitor.dev

**Source.** https://github.com/sidebandstudio/EternalMonitor (MIT)

**One line (under 80 characters).** Use your iPad as a second monitor or a drawing tablet for your Windows PC

**Short description (about 160 characters).** Free, open source app that turns an iPad into a second screen, a mirror or an Apple Pencil pen display for a Windows PC, over Wi-Fi or USB.

**Description.**

EternalMonitor turns an iPad into a monitor for your Windows PC. Use it as a
second screen beside your main one, or mirror any screen you have. It works
over your home Wi-Fi or a USB cable, and a cable plugged in during a Wi-Fi
session takes over.

Your graphics card does the encoding: NVIDIA NVENC, AMD AMF or Intel Quick
Sync, in H.264 or HEVC, at up to 120 fps on iPads with ProMotion. Apple Pencil
reaches Windows as a Windows Ink pen with pressure and tilt, and Drawing mode
ignores your palm on the canvas, so the iPad works as a pen display in Clip
Studio Paint, Krita and Photoshop. Touch and keyboards control the PC, and PC
audio plays on the iPad.

It's free and open source under MIT, with no account. Both apps come in 11
languages. The iPad app installs through a public TestFlight beta.

**Platforms.** Windows 10 (1809 or later) and 11, 64-bit. iPadOS 17 or later.
USB needs Apple's Apple Devices app, on Windows 10 22H2 or Windows 11. Second
screen is built for Windows 11 and only works on some Windows 10 PCs; mirroring
works on both.

**Tags.** second monitor, extended display, screen mirroring, tablet as display,
drawing tablet, pressure sensitivity, Apple Pencil, Windows Ink, wireless,
USB, open source, free, no registration.

**Alternative to.** spacedesk, Duet Display, Splashtop Wired XDisplay,
Twomon SE, Luna Display, Any Display, Deskreen, Apple Sidecar.

**Images.** From docs/assets/: demos/second-screen.webp (1480 × 1040),
demos/pencil.webp (1104 × 1040), demos/pair.webp (728 × 1040),
demos/performance.webp (1480 × 1040), ipad-app.webp (1032 × 1498), icon.png
(256 × 256). Films are next to them as MP4. The press kit page,
https://eternalmonitor.dev/press.html, links all of them.

## Where to list it

| Site | Submit at | Notes |
| --- | --- | --- |
| AlternativeTo | Sign in, then **Add application** from the site menu | spacedesk is filed under System & Hardware and Remote Work & Education, with the tags secondary-monitor, tablet-as-display and virtual-display. Use the same, then add EternalMonitor as an alternative on the spacedesk, Duet Display, Splashtop Wired XDisplay, Twomon SE, Luna Display, Deskreen and Sidecar pages. Reviews take days or longer. Ask happy users to like it there. |
| OpenAlternative | https://openalternative.co/submit | Open source alternatives to paid apps. List it against Duet Display and Luna Display. |
| opensourcealternative.to | https://opensourcealternative.to (Submit project) | Same idea as OpenAlternative. |
| Product Hunt | https://www.producthunt.com/posts/new | A one-day launch. Tagline: the one line above. First comment: post 1's body from posts.md. Launch on a weekday at 00:01 Pacific and stay in the comments that day. |
| winget | Pull request to https://github.com/microsoft/winget-pkgs | Manifests for 0.3.6 are in [winget/0.3.6](winget/0.3.6), and `winget validate` passes on them. See below. |
| awesome-windows | Pull request to https://github.com/0PandaDEV/awesome-windows | An active list of Windows 10/11 apps. One line under the section for displays or productivity, in the list's own format. |
| Console.dev | Email hello@console.dev | A developer tools newsletter. Pitch the Rust and Swift build (posts.md, post 3) and the iPad as an extra screen for coding. |

### winget

The manifests in `winget/0.3.6` describe the 0.3.6 installer by its release
URL and SHA-256. With them merged, `winget install eternalmonitor` installs the
app, and sites that index winget (winget.run, winstall.app) list it.

To submit, copy the three files to
`manifests/s/SidebandStudio/EternalMonitor/0.3.6/` in a fork of
microsoft/winget-pkgs and open a pull request, or run
`wingetcreate submit winget/0.3.6` with a GitHub token. The repository asks
the author to sign Microsoft's contributor license agreement on the first pull
request.

Hold the pull request until Setup can install unattended. The validation
pipeline installs the package with no one at the screen, and Setup's virtual
display driver stops on Windows' publisher approval prompt on any PC that
doesn't trust the driver's publisher yet. A headless Setup run already stalls
there, so a submission today would come back with an installation error.

For each new release, copy the folder, change `PackageVersion`, `InstallerUrl`,
`InstallerSha256`, `ReleaseDate` and `ReleaseNotesUrl`, and run
`winget validate --manifest <folder>` on Windows.

## Writers

These pages already explain how to use an iPad as a screen for Windows and
name the apps in the comparison. A short note with the press kit can get
EternalMonitor added when they next update the article.

| Site | Article | How to reach them |
| --- | --- | --- |
| iDownloadBlog | [How to use an iPad as a second display for your Windows PC](https://www.idownloadblog.com/2025/05/05/how-to-use-ipad-as-windows-pc-display/), May 2025 | https://www.idownloadblog.com/contact/ |
| MakeUseOf | [How to Use Your iPad as a Second Monitor on Windows](https://www.makeuseof.com/ipad-second-monitor-windows/), March 2024 | The contact page on the site |
| iTechGuides | [How to Use an iPad as a Second Monitor in Windows 11](https://www.itechguides.com/how-to-use-an-ipad-as-a-second-monitor-in-windows-11/), updated November 2026 | hello@itechguides.com |
| XDA Developers | [Deskreen turns any device into a secondary screen for your PC](https://www.xda-developers.com/deskreen-app-secondary-screen-pc/), January 2021 | https://www.xda-developers.com/contact/ |

A note that works for each:

> Hi, I make EternalMonitor, a free, open source (MIT) app that turns an iPad
> into a second monitor or an Apple Pencil pen display for a Windows PC, over
> Wi-Fi or USB. If you update your article on using an iPad with Windows, it
> might suit readers who want a free option with Apple Pencil pressure and
> tilt and hardware encoding on NVIDIA, AMD or Intel graphics. Facts, images and clips: https://eternalmonitor.dev/press.html.
> Happy to help if you try it.
