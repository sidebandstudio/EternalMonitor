function Wait-Wizard { for ($i = 0; $i -lt 200; $i++) { $w = [Look]::Wizard(); if ($w -ne [IntPtr]::Zero) { return $w }; Start-Sleep -Milliseconds 100 }; [Look]::Shot([IntPtr]::Zero, "$out\no-wizard.png"); throw 'no wizard' }
function Shot($name) { [Look]::Shot([Look]::Wizard(), "$out\$name.png") }
function Names($w) { [Look]::Children($w) | ForEach-Object { "$([Look]::ClassOf($_))|$([Look]::TextOf($_))" } }
function Quit { $w = [Look]::Wizard(); [void][Look]::SetForegroundWindow($w); [Look]::Key(0x1B); for ($i = 0; $i -lt 50 -and [Look]::Wizard() -ne [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 100 }; if ([Look]::Wizard() -ne [IntPtr]::Zero) { [Look]::Shot([IntPtr]::Zero, "$out\stuck.png"); Write-Output 'STUCK'; Get-Process | ? { $_.Name -like 'setup*' -or $_.Name -like '*.tmp' } | Stop-Process -Force } }
function Follow($name, $every) { for ($i = 0; $i -lt 160; $i++) { if ([Look]::Wizard() -eq [IntPtr]::Zero) { return }; Shot ("$name-{0:00}" -f $i); Start-Sleep -Milliseconds $every }; Write-Output "$name DID NOT END" }

(New-Object -ComObject Shell.Application).MinimizeAll(); Start-Sleep -Milliseconds 500
Write-Output ([Look]::Size(1920, 1080)); Start-Sleep 1
Write-Output "animations $([Look]::Animations($Scene -ne 'again'))"
$setup = Build '0.4.0' 'setup-new' $null
switch -Wildcard ($Scene) {
    'fresh' {
        $since = Get-Date
        $p = Start-Process $setup -ArgumentList "/LOG=$out\fresh.log" -PassThru
        $w = Wait-Wizard
        Write-Output "window after $(((Get-Date) - $since).TotalMilliseconds) ms, dpi $([Look]::GetDpiForWindow($w))"
        0..9 | % { Shot ("open-{0:00}" -f $_); Start-Sleep -Milliseconds 40 }
        Shot 'home-en'; Names $w
        [Look]::Shot([IntPtr]::Zero, "$out\screen.png")
        $r = [Look]::Frame($w)
        [Look]::Click($r.Rt - 60, $r.B - 28); Start-Sleep -Milliseconds 600
        [Look]::Shot([IntPtr]::Zero, "$out\menu.png"); [Look]::Key(0x1B); Start-Sleep -Milliseconds 300
        [Look]::Click(($r.L + $r.Rt) / 2, $r.T + [int](($r.B - $r.T) * 0.64)); Follow 'run' 15
        Start-Sleep 1; [Look]::Shot([IntPtr]::Zero, "$out\after.png")
        Write-Output "exit $($p.HasExited) $($p.ExitCode) language $(Get-Content 'C:\Program Files\EternalMonitor\language.txt')"
        Get-ChildItem 'C:\Program Files\EternalMonitor' | ForEach-Object Name
        Get-ChildItem "$env:PUBLIC\Desktop\Eternal*", "$env:USERPROFILE\Desktop\Eternal*" -ErrorAction SilentlyContinue | ForEach-Object FullName
    }
    'again' {
        Start-Process $setup -ArgumentList '/VERYSILENT', "/LOG=$out\silent.log" -Wait
        $app = Start-Process 'C:\Program Files\EternalMonitor\EternalMonitor-host.exe' -PassThru; Start-Sleep 1
        Start-Process $setup -ArgumentList "/LOG=$out\repair.log"; $null = Wait-Wizard; Start-Sleep 1; Shot 'repair'
        [Look]::Key(0x0D); Follow 'repair' 150
        Get-Process 'EternalMonitor-host' -ErrorAction SilentlyContinue | Stop-Process -Force
        $newer = Build '0.4.1' 'setup-newer' $null; $older = Build '0.3.9' 'setup-older' $null
        Start-Process $older -ArgumentList "/LOG=$out\older.log"; $null = Wait-Wizard; Start-Sleep 1; Shot 'older'
        [Look]::Key(0x09); Start-Sleep -Milliseconds 300; Shot 'older-tab'; [Look]::Key(0x10); Quit
        $p = Start-Process $older -PassThru; $null = Wait-Wizard; Start-Sleep 1; [Look]::Key(0x0D); Start-Sleep 1
        Write-Output "older, Enter: ended $($p.HasExited) with $($p.ExitCode), installed $((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*' | ? DisplayName -like 'EternalMonitor*').DisplayVersion)"
        Start-Process $newer -ArgumentList "/LOG=$out\update.log"; $null = Wait-Wizard; Start-Sleep 1; Shot 'update'
        [Look]::Key(0x0D); Follow 'update' 60
        Get-Process 'EternalMonitor-host' -ErrorAction SilentlyContinue | Stop-Process -Force
    }
    'silent' {
        Start-Process $setup -ArgumentList '/VERYSILENT' -Wait
        $newer = Build '0.4.1' 'setup-newer' $null
        # As /SILENT, with no update window: Setup shows its own.
        $p = Start-Process $newer -ArgumentList '/SILENT', "/LOG=$out\alone.log" -PassThru; $null = Wait-Wizard; Follow 'alone' 100; $p.WaitForExit(); Write-Output "alone: exit $($p.ExitCode)"
        [Look]::Updater(); Start-Sleep 1
        foreach ($how in '/SILENT', '/VERYSILENT') {
            [Look]::Told.Clear(); $seen = 0; $n = 0
            $p = Start-Process $setup -ArgumentList $how, "/LOG=$out\hidden.log" -PassThru
            while (-not $p.HasExited) { if ([Look]::Wizard() -ne [IntPtr]::Zero) { $seen++; Shot "seen-$seen" }; $n++; if ($n -eq 25) { [Look]::Shot([IntPtr]::Zero, "$out\hidden.png") }; Start-Sleep -Milliseconds 30 }
            Write-Output "with the update window, ${how}: exit $($p.ExitCode), our window was seen $seen of $n times"
            [Look]::Told | ? { $_ -like '*step*' } | Write-Output; Write-Output "files: $(@([Look]::Told | ? { $_ -like '*files*' }).Count) messages, last $(@([Look]::Told | ? { $_ -like '*files*' })[-1])"
        }
    }
    'states' {
        $all = Build '0.4.0' 'setup-states' { param($t) $t.Replace("  ShowPage;`n  { The app's own", @"
  if ExpandConstant('{param:SHOW|}') <> '' then begin
    Problem := ExpandConstant('{param:PROBLEM|}');
    case StrToInt(ExpandConstant('{param:SHOW|}')) of
      1: Shows := shNoSpace;
      4: Shows := shReady;
      5: Shows := shProblem;
      6: Shows := shRestart;
      7: Shows := shBlocked;
    end;
  end;
  ShowPage;
  { The app's own
"@) }
        foreach ($l in 'english', 'german', 'arabic', 'japanese') {
            foreach ($c in '1', '4', '5 NotAllowed', '5 OtherApp', '5 FilesMissing', '5 Restart', '6', '7') {
                $a = $c.Split(' '); $extra = if ($a.Count -gt 1) { "/PROBLEM=Problem$($a[1])" } else { '/X' }
                $p = Start-Process $all -ArgumentList "/LANG=$l", "/SHOW=$($a[0])", $extra -PassThru; $null = Wait-Wizard; Start-Sleep -Milliseconds 350; Shot "$l-$($c.Replace(' ', '-'))"; Quit
            }
        }
    }
    'film' {
        # What somebody sees, recorded at normal speed.
        if (!(Get-Command ffmpeg -ErrorAction SilentlyContinue)) { choco install ffmpeg -y --no-progress | Out-Null; $env:PATH = [Environment]::GetEnvironmentVariable('PATH', 'Machine') + ';C:\ProgramData\chocolatey\bin' }
        $film = Start-Process ffmpeg -ArgumentList "-y -f gdigrab -framerate 30 -draw_mouse 1 -t 24 -i desktop -c:v libx264 -preset ultrafast -crf 16 -pix_fmt yuv420p $out\film.mp4" -PassThru -WindowStyle Hidden
        Start-Sleep 3
        Start-Process $setup; $w = Wait-Wizard; $r = [Look]::Frame($w)
        $x = [int](($r.L + $r.Rt) / 2); $y = $r.T + [int](($r.B - $r.T) * 0.64)
        foreach ($i in 0..40) { $e = 1 - [Math]::Pow(1 - $i / 40, 3); [void][Look]::SetCursorPos($x + 420 - 420 * $e, $y + 260 - 260 * $e); Start-Sleep -Milliseconds 14 }
        Start-Sleep -Milliseconds 900; [Look]::Click($x, $y)
        $film.WaitForExit()
    }
    'access' {
        # Keyboard, Narrator's names and high contrast.
        Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
        foreach ($l in 'english', 'arabic') {
            Start-Process $setup -ArgumentList "/LANG=$l"; $w = Wait-Wizard; Start-Sleep 1
            foreach ($i in 1..3) { [Look]::Key(0x09); Start-Sleep -Milliseconds 250; Shot "tab-$l-$i"; $f = [Windows.Automation.AutomationElement]::FocusedElement.Current; Write-Output "tab $i $l : $($f.ControlType.ProgrammaticName) '$($f.Name)'" }
            $root = [Windows.Automation.AutomationElement]::FromHandle($w)
            $root.FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition) | % { "$($_.Current.ControlType.ProgrammaticName) '$($_.Current.Name)' offscreen $($_.Current.IsOffscreen) focusable $($_.Current.IsKeyboardFocusable)" }
            Quit
        }
        # Another direction than Windows' language: picked in the list.
        foreach ($l in 'english', 'arabic') {
            Start-Process $setup -ArgumentList "/LANG=$l"; $w = Wait-Wizard; Start-Sleep 1; $r = [Look]::Frame($w)
            [Look]::Click($(if ($l -eq 'english') { $r.Rt - 60 } else { $r.L + 60 }), $r.B - 28); Start-Sleep -Milliseconds 400
            $rows = if ($l -eq 'english') { 9 } else { 1 }; foreach ($i in 1..$rows) { [Look]::Key(0x28) }; Shot "list-$l"; [Look]::Key(0x0D); Start-Sleep -Milliseconds 500; Shot "picked-from-$l"; Quit
        }
        Start-Process $setup -ArgumentList '/VERYSILENT' -Wait
        foreach ($c in ('arabic', 'en'), ('english', 'ar')) { Set-Content 'C:\Program Files\EternalMonitor\language.txt' $c[1]; Start-Process $setup -ArgumentList "/LANG=$($c[0])"; $null = Wait-Wizard; Start-Sleep 1; Shot "kept-$($c[1])-in-$($c[0])"; Quit }
        Start-Process 'C:\Program Files\EternalMonitor\unins000.exe' -ArgumentList '/VERYSILENT' -Wait
        Write-Output "contrast $([Look]::Contrast($true))"; Start-Sleep 4
        foreach ($l in 'english', 'arabic') {
            Start-Process $setup -ArgumentList "/LANG=$l"; $w = Wait-Wizard; Start-Sleep 1; Shot "contrast-$l"
            [Look]::Key(0x09); Start-Sleep -Milliseconds 250; Shot "contrast-$l-tab"; if ($l -eq 'arabic') { Quit }
            else { $r = [Look]::Frame($w); [Look]::Click(($r.L + $r.Rt) / 2, $r.T + [int](($r.B - $r.T) * 0.64)); Follow 'contrast-run' 150; Get-Process 'EternalMonitor-host' -ErrorAction SilentlyContinue | Stop-Process -Force }
        }
    }
    'languages-*' {
        $all = 'english','spanish','arabic','chinesesimplified','hindi','russian','japanese','brazilianportuguese','french','german','korean'
        $these = if ($Scene -eq 'languages-1') { $all[0..5] } else { $all[6..10] }
        foreach ($l in $these) { Start-Process $setup -ArgumentList "/LANG=$l"; $null = Wait-Wizard; Start-Sleep -Milliseconds 900; Shot "home-$l"; Quit }
    }
    'scale-*' {
        $s = [int]$Scene.Substring(6)
        if ($s -eq 200) {
            # The runner's screen only goes to 175 %. The page measures in its own unit, so set that.
            $setup = Build '0.4.0' 'setup-200' { param($t) $t.Replace("  Unit100 := (GetDpiForSystem * 100) div 96;", "  Unit100 := 200;") }
        }
        Write-Output "scale $s $([Look]::Scale($s))"; Start-Sleep 2
        foreach ($l in 'german','arabic') {
            Start-Process $setup -ArgumentList "/LANG=$l"; $w = Wait-Wizard; Start-Sleep 1; Shot "home-$s-$l"; Write-Output "dpi $([Look]::GetDpiForWindow($w))"; Quit
        }
        [Look]::Shot([IntPtr]::Zero, "$out\screen-$s.png")
    }
}
