function Wait-Wizard { for ($i = 0; $i -lt 200; $i++) { $w = [Look]::Wizard(); if ($w -ne [IntPtr]::Zero) { return $w }; Start-Sleep -Milliseconds 100 }; [Look]::Shot([IntPtr]::Zero, "$out\no-wizard.png"); throw 'no wizard' }
function Shot($name) { [Look]::Shot([Look]::Wizard(), "$out\$name.png") }
function Names($w) { [Look]::Children($w) | ForEach-Object { "$([Look]::ClassOf($_))|$([Look]::TextOf($_))" } }
function Quit { $w = [Look]::Wizard(); [void][Look]::SetForegroundWindow($w); [Look]::Key(0x1B); for ($i = 0; $i -lt 50 -and [Look]::Wizard() -ne [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 100 }; if ([Look]::Wizard() -ne [IntPtr]::Zero) { [Look]::Shot([IntPtr]::Zero, "$out\stuck.png"); Write-Output 'STUCK'; Get-Process | ? { $_.Name -like 'setup*' -or $_.Name -like '*.tmp' } | Stop-Process -Force } }
function Follow($name, $every) { for ($i = 0; $i -lt 160; $i++) { if ([Look]::Wizard() -eq [IntPtr]::Zero) { return }; Shot ("$name-{0:00}" -f $i); Start-Sleep -Milliseconds $every }; Write-Output "$name DID NOT END" }

(New-Object -ComObject Shell.Application).MinimizeAll(); Start-Sleep -Milliseconds 500
Write-Output ([Look]::Size(1920, 1080)); Start-Sleep 1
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
        [Look]::Click(($r.L + $r.Rt) / 2, $r.T + [int](($r.B - $r.T) * 0.64)); Follow 'run' 40
        Start-Sleep 1; [Look]::Shot([IntPtr]::Zero, "$out\after.png")
        Write-Output "exit $($p.HasExited) $($p.ExitCode) language $(Get-Content 'C:\Program Files\EternalMonitor\language.txt')"
        Get-ChildItem 'C:\Program Files\EternalMonitor' | ForEach-Object Name
        Get-ChildItem "$env:PUBLIC\Desktop\Eternal*", "$env:USERPROFILE\Desktop\Eternal*" -ErrorAction SilentlyContinue | ForEach-Object FullName
    }
    'again' {
        Start-Process $setup -ArgumentList '/VERYSILENT', "/LOG=$out\silent.log" -Wait
        $app = Start-Process 'C:\Program Files\EternalMonitor\EternalMonitor-host.exe' -PassThru; Start-Sleep 1
        Start-Process $setup -ArgumentList "/LOG=$out\repair.log", '/LANG=german'; $null = Wait-Wizard; Start-Sleep 1; Shot 'repair-de'
        [Look]::Key(0x0D); Follow 'repair' 400
        Get-Process 'EternalMonitor-host' -ErrorAction SilentlyContinue | Stop-Process -Force
        $newer = Build '0.4.1' 'setup-newer' $null; $older = Build '0.3.9' 'setup-older' $null
        Start-Process $newer -ArgumentList '/LANG=arabic'; $null = Wait-Wizard; Start-Sleep 1; Shot 'update-ar'; Quit
        Start-Process $older -ArgumentList '/LANG=french'; $null = Wait-Wizard; Start-Sleep 1; Shot 'older-fr'; Quit
        $un = Start-Process 'C:\Program Files\EternalMonitor\unins000.exe' -PassThru
        foreach ($n in 1..6) { Start-Sleep 2; [Look]::Shot([IntPtr]::Zero, "$out\uninstall-$n.png"); [Look]::Key(0x25); [Look]::Key(0x0D) }
    }
    'languages-*' {
        $all = 'english','spanish','arabic','chinesesimplified','hindi','russian','japanese','brazilianportuguese','french','german','korean'
        $these = if ($Scene -eq 'languages-1') { $all[0..5] } else { $all[6..10] }
        foreach ($l in $these) { Start-Process $setup -ArgumentList "/LANG=$l"; $null = Wait-Wizard; Start-Sleep -Milliseconds 900; Shot "home-$l"; Quit }
    }
    'scale-*' {
        $s = [int]$Scene.Substring(6)
        Write-Output "scale $s $([Look]::Scale($s))"; Start-Sleep 2
        foreach ($l in 'english','german','arabic','japanese') {
            Start-Process $setup -ArgumentList "/LANG=$l"; $w = Wait-Wizard; Start-Sleep 1; Shot "home-$s-$l"; Write-Output "dpi $([Look]::GetDpiForWindow($w))"; Quit
        }
        [Look]::Shot([IntPtr]::Zero, "$out\screen-$s.png")
    }
}
