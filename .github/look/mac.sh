#!/bin/zsh
# A stand-in for the app with the real icon, packed as the release is, and pictures of the window.
set -eux
out=$PWD/build/look; mkdir -p $out; app=$PWD/build/stub/EternalMonitor.app
mkdir -p $app/Contents/MacOS $app/Contents/Resources build/i.iconset
for s in 16 32 128 256; do sips -z $s $s host/assets/icon_256.png --out build/i.iconset/icon_${s}x$s.png >/dev/null; done
sips -z 256 256 host/assets/icon_256.png --out build/i.iconset/icon_128x128@2x.png >/dev/null
iconutil -c icns build/i.iconset -o $app/Contents/Resources/AppIcon.icns
print '#!/bin/sh' > $app/Contents/MacOS/e; chmod +x $app/Contents/MacOS/e
plutil -create xml1 $app/Contents/Info.plist
for kv in CFBundleExecutable:e CFBundleIconFile:AppIcon CFBundleIdentifier:test.e CFBundleName:EternalMonitor CFBundlePackageType:APPL; do plutil -insert ${kv%%:*} -string ${kv#*:} $app/Contents/Info.plist; done
time packaging/macos/release-app.sh --pack $app $PWD/build/E.dmg
ls -la build/E.dmg
for mode in light dark; do
  [[ $mode = dark ]] && defaults write -g AppleInterfaceStyle Dark || defaults delete -g AppleInterfaceStyle || true
  osascript -e "tell application \"System Events\" to tell appearance preferences to set dark mode to $([[ $mode = dark ]] && echo true || echo false)" || true
  killall Finder || true; sleep 3
  hdiutil attach build/E.dmg; ls -la /Volumes/EternalMonitor
  open /Volumes/EternalMonitor; sleep 4
  screencapture -x $out/$mode.png
  osascript -e 'tell application "Finder" to get {bounds, name, current view} of windows' || true
  osascript -e 'tell application "Finder" to close windows' || true
  hdiutil detach /Volumes/EternalMonitor || hdiutil detach -force /Volumes/EternalMonitor; sleep 1
done
