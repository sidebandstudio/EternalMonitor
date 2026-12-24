# Installs the version before, lets it offer this one, clicks Update now, and films what happens.
param([string]$Before, [string]$After, [string]$News, [string]$More = "What's new")
$ErrorActionPreference = 'Continue'
$here = $PSScriptRoot; $out = "$here\out"; New-Item -ItemType Directory -Force $out | Out-Null
Start-Transcript "$out\transcript.txt" | Out-Null
Add-Type -ReferencedAssemblies System.Drawing, System.Windows.Forms -TypeDefinition (Get-Content -Raw "$here\Film.cs")
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
[Film]::Ready(); (New-Object -ComObject Shell.Application).MinimizeAll(); [Film]::Size(1280, 800); Start-Sleep 1
if (!(Get-Command ffmpeg -ErrorAction SilentlyContinue)) { choco install ffmpeg -y --no-progress | Out-Null; $env:PATH += ';C:\ProgramData\chocolatey\bin' }
# A calm, dark desktop.
Set-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced' HideIcons 1; Get-Process explorer | Stop-Process -Force; Start-Sleep 4; [Film]::Calm()

function Answer { if ([Film]::Find($null, 'Windows Security') -ne [IntPtr]::Zero) { Write-Output '  Windows asks about the driver'; [void][Film]::SetForegroundWindow([Film]::Find($null, 'Windows Security')); Start-Sleep -Milliseconds 400; [System.Windows.Forms.SendKeys]::SendWait('%i'); Start-Sleep -Milliseconds 400 } }
function Button($name) {
    $w = [Film]::Find($null, 'EternalMonitor'); if ($w -eq [IntPtr]::Zero) { return $null }
    $root = [Windows.Automation.AutomationElement]::FromHandle($w)
    $root.FindAll('Descendants', (New-Object Windows.Automation.PropertyCondition([Windows.Automation.AutomationElement]::NameProperty, $name))) | ? { !$_.Current.IsOffscreen } | Select -First 1
}
function Press($name, $within = 20) {
    $t = [Diagnostics.Stopwatch]::StartNew()
    while (!($b = Button $name) -and $t.Elapsed.TotalSeconds -lt $within) { Start-Sleep -Milliseconds 100 }
    if (!$b) { Write-Output "no '$name'"; [Film]::Shot("$out\no-$($name -replace '\W', '').png"); return }
    $r = $b.Current.BoundingRectangle; [Film]::Go($r.X + $r.Width / 2, $r.Y + $r.Height / 2); [Film]::Click(); Write-Output "pressed '$name'"
}

$p = Start-Process $Before -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=$out\before.log" -PassThru
$t = [Diagnostics.Stopwatch]::StartNew(); while (!$p.HasExited -and $t.Elapsed.TotalSeconds -lt 180) { Answer; Start-Sleep -Milliseconds 200 }
Write-Output "The version before is installed: $($p.ExitCode) after $($t.Elapsed.TotalSeconds) s"
Get-Process 'EternalMonitor*' -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1
[Film]::Big(); Start-Sleep 2; [Film]::Calm(); Start-Sleep 2; Get-Process 'SystemProperties*' -ErrorAction SilentlyContinue | Stop-Process -Force
$data = "$env:APPDATA\EternalMonitor"; New-Item -ItemType Directory -Force $data | Out-Null
Set-Content "$data\settings.json" '{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false,"feedback_ask_done":true,"star_clicked":true,"language":"en","last_ipad":{"id":7,"name":"iPad Pro"}}' -Encoding ascii
$site = Start-Process python -ArgumentList "$here\site.py", $After, $News, '0.4.0' -PassThru -WindowStyle Hidden -RedirectStandardOutput "$out\site.log" -RedirectStandardError "$out\site-errors.log"
$t.Restart(); while ($t.Elapsed.TotalSeconds -lt 30) { try { Invoke-WebRequest 'http://127.0.0.1:8765/latest.json' -UseBasicParsing | Out-Null; break } catch { Start-Sleep -Milliseconds 300 } }
$env:ETERNAL_UPDATE_BASE = 'http://127.0.0.1:8765'
Start-Process 'C:\Program Files\EternalMonitor\EternalMonitor-host.exe'
$t.Restart(); while (!(Button 'Update now') -and $t.Elapsed.TotalSeconds -lt 40) { Start-Sleep -Milliseconds 200 }
[Film]::Middle([Film]::Find($null, 'EternalMonitor')); [void][Film]::SetForegroundWindow([Film]::Find($null, 'EternalMonitor')); [Film]::SetCursorPos(1000, 700); Start-Sleep 1; [Film]::Shot("$out\offer.png")
Get-Process 'SystemProperties*' -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep -Milliseconds 500
$film = Start-Process ffmpeg -ArgumentList "-y -f gdigrab -framerate 30 -t 48 -i desktop -c:v libx264 -preset ultrafast -crf 14 -pix_fmt yuv420p $out\film.mkv" -PassThru -WindowStyle Hidden
Start-Sleep 4
Press $More; Start-Sleep 3
Press 'Update now'
$t.Restart(); $said = ''; $new = $false
while ($t.Elapsed.TotalSeconds -lt 60) {
    $now = [Film]::Shown()
    if ($now -ne $said) { $said = $now; Write-Output ('{0,7} ms  {1}' -f $t.ElapsedMilliseconds, $now); [Film]::Shot("$out\{0:000000}.png" -f $t.ElapsedMilliseconds) }
    if ($t.Elapsed.TotalSeconds -gt 6 -and (Button "What's new in EternalMonitor")) { $new = $true; break }
    Answer; Start-Sleep -Milliseconds 60
}
Write-Output "What's new after $($t.ElapsedMilliseconds) ms: $new"
Start-Sleep 5; [Film]::Shot("$out\whats-new.png"); Press 'Done'; Start-Sleep 3; [Film]::Shot("$out\home.png")
Write-Output ([Film]::Shown())
$film.WaitForExit(80000) | Out-Null
Get-Process 'EternalMonitor*' -ErrorAction SilentlyContinue | % { "  runs: $($_.Name)" }
Copy-Item "$data\logs\*", "$data\update-state.json" $out -ErrorAction SilentlyContinue
Get-ChildItem "$env:LOCALAPPDATA\EternalMonitor\updates" -Recurse -Include *.log, *.txt -ErrorAction SilentlyContinue | Copy-Item -Destination $out
$site | Stop-Process -Force
Stop-Transcript | Out-Null
if (!$new) { throw 'The update did not come to its end' }
