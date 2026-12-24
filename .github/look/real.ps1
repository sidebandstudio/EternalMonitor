param([string]$Over)
$ErrorActionPreference = 'Continue'
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$out = "$repo\build\look"; New-Item -ItemType Directory -Force $out | Out-Null
Start-Transcript "$out\transcript.txt" | Out-Null
Add-Type -ReferencedAssemblies System.Drawing, System.Windows.Forms -TypeDefinition (Get-Content -Raw "$PSScriptRoot\Look.cs")
[Look]::Aware(); [void][Look]::Animations($true); (New-Object -ComObject Shell.Application).MinimizeAll(); [Look]::Size(1920, 1080); Start-Sleep 1
if (!(Get-Command ffmpeg -ErrorAction SilentlyContinue)) { choco install ffmpeg -y --no-progress | Out-Null; $env:PATH += ';C:\ProgramData\chocolatey\bin' }

# Says yes to Windows' question about the driver's publisher, as a person would.
function Answer { foreach ($w in [Look]::Windows()) { if ([Look]::TextOf($w) -eq 'Windows Security') { Write-Output "  Windows asks about the driver"; [Look]::Shot([IntPtr]::Zero, "$out\asks-$([Environment]::TickCount).png"); Start-Sleep -Milliseconds 1200; [void][Look]::SetForegroundWindow($w); [System.Windows.Forms.SendKeys]::SendWait('%i'); Start-Sleep -Milliseconds 400 } } }
function State($name) {
    Write-Output "== $name"
    Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*' | ? { $_.DisplayName -match 'EternalMonitor|Virtual Display' } | % { "  $($_.DisplayName) | $($_.DisplayVersion)" }
    Get-ChildItem 'C:\Program Files\EternalMonitor' -ErrorAction SilentlyContinue | % { "  $($_.Name)" } | Out-String -Width 200 | % { ($_ -replace "`r?`n", ' ') }
    "  language: $(Get-Content 'C:\Program Files\EternalMonitor\language.txt' -ErrorAction SilentlyContinue)"
    Get-PnpDevice -ErrorAction SilentlyContinue | ? { $_.FriendlyName -match 'Virtual Display|IddSample' } | % { "  device: $($_.FriendlyName) $($_.Status)" }
    Get-ScheduledTask -ErrorAction SilentlyContinue | ? TaskName -match 'EternalMonitor' | % { "  task: $($_.TaskName)" }
    "  start menu: $((Get-ChildItem 'C:\ProgramData\Microsoft\Windows\Start Menu\Programs\EternalMonitor*' -Recurse -ErrorAction SilentlyContinue | % Name) -join ', ')"
    "  desktop: $((Get-ChildItem "$env:PUBLIC\Desktop\Eternal*", "$env:USERPROFILE\Desktop\Eternal*" -ErrorAction SilentlyContinue | % Name) -join ', ')"
    "  settings: $((Get-ChildItem "$env:APPDATA\EternalMonitor" -ErrorAction SilentlyContinue | % Name) -join ', ')"
}
function Run-Silent($file, $log) { $c = [Diagnostics.Stopwatch]::StartNew(); $p = Start-Process $file -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=$out\$log.log" -PassThru; while (!$p.HasExited -and $c.Elapsed.TotalSeconds -lt 150) { Answer; Start-Sleep -Milliseconds 200 }; Write-Output "$log silent: exit $($p.ExitCode) after $($c.Elapsed.TotalSeconds) s" }

if ($Over -ne 'nothing') {
    curl.exe -sSL -o "$repo\build\old.exe" "https://github.com/sidebandstudio/EternalMonitor/releases/download/$Over/EternalMonitor-Setup.exe"
    Run-Silent "$repo\build\old.exe" 'old'
    New-Item -ItemType Directory -Force "$env:APPDATA\EternalMonitor" | Out-Null; Set-Content "$env:APPDATA\EternalMonitor\kept.txt" 'kept'
    State "with $Over"
    Start-Process 'C:\Program Files\EternalMonitor\EternalMonitor-host.exe'; Start-Sleep 3
    [Look]::Shot([IntPtr]::Zero, "$out\old-app.png")
}
$film = Start-Process ffmpeg -ArgumentList "-y -f gdigrab -framerate 30 -t 60 -i desktop -c:v libx264 -preset ultrafast -crf 16 -pix_fmt yuv420p $out\film.mkv" -PassThru -WindowStyle Hidden
Start-Sleep 2
$setup = "$repo\build\real\EternalMonitor-Setup.exe"
$clock = [Diagnostics.Stopwatch]::StartNew()
$p = Start-Process $setup -ArgumentList "/LOG=$out\new.log" -PassThru
while (($w = [Look]::Wizard()) -eq [IntPtr]::Zero -and $clock.Elapsed.TotalSeconds -lt 20) { Start-Sleep -Milliseconds 50 }
Write-Output "Setup's window after $($clock.ElapsedMilliseconds) ms"
Start-Sleep -Milliseconds 1500; [Look]::Shot($w, "$out\home.png")
$r = [Look]::Frame($w); $x = [int](($r.L + $r.Rt) / 2); $y = $r.T + [int](($r.B - $r.T) * 0.64)
foreach ($i in 0..40) { $e = 1 - [Math]::Pow(1 - $i / 40, 3); [void][Look]::SetCursorPos($x + 420 - 420 * $e, $y + 260 - 260 * $e); Start-Sleep -Milliseconds 14 }
Start-Sleep -Milliseconds 700; $clock.Restart(); [Look]::Click($x, $y)
$said = ''
while (!$p.HasExited -and $clock.Elapsed.TotalSeconds -lt 120) {
    $w = [Look]::Wizard()
    if ($w -ne [IntPtr]::Zero) {
        $now = ([Look]::Children($w) | ? { [Look]::ClassOf($_) -match 'StaticText|BitmapButton' } | % { [Look]::TextOf($_) }) -join ' | '
        if ($now -ne $said) { $said = $now; Write-Output ("{0,7} ms  {1}" -f $clock.ElapsedMilliseconds, $now); [Look]::Shot($w, "$out\step-{0:000000}.png" -f $clock.ElapsedMilliseconds) }
    }
    Answer; Start-Sleep -Milliseconds 60
}
Write-Output "Setup ended $($p.HasExited) with $($p.ExitCode) after $($clock.ElapsedMilliseconds) ms"
Start-Sleep 2; [Look]::Shot([IntPtr]::Zero, "$out\after.png")
Get-Process 'EternalMonitor*' -ErrorAction SilentlyContinue | % { "  runs: $($_.Name) '$($_.MainWindowTitle)'" }
State 'after Setup'
if (!$p.HasExited) { [Look]::Shot([IntPtr]::Zero, "$out\stuck.png"); $p | Stop-Process -Force }
$film.WaitForExit(65000) | Out-Null
Get-Process 'EternalMonitor*' -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1
Run-Silent 'C:\Program Files\EternalMonitor\unins000.exe' 'uninstall'; Start-Sleep 2
State 'after the uninstaller'
Stop-Transcript | Out-Null
