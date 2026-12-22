# Runs one of these scripts with a deadline, for Setup and Uninstall. Windows' driver tools have none:
# its publisher prompt waits until someone answers, and a driver can hang while it starts or stops.
# An in-app update has closed the app by then, so it must not wait forever.
#
#   vdd-run.ps1 -Seconds <n> -Script <name.ps1> [the script's own arguments]
#
# At the deadline the script and what it started are stopped, and Windows' prompt for this driver is
# closed, which refuses it. The install and update script then takes its step back (-Undo), as it does
# after a crash. Returns the script's exit code, or 1 when the deadline passed.
param([int]$Seconds, [string]$Script, [Parameter(ValueFromRemainingArguments = $true)][string[]]$Rest)
$ErrorActionPreference = 'Stop'
$UndoSeconds = 120

# The exit code, or nothing when the deadline passed.
function Invoke-Script([string[]]$Arguments, [int]$Seconds) {
    $line = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $PSScriptRoot $Script)) + $Arguments |
        Where-Object { $_ } | ForEach-Object { if ($_ -match '\s') { "`"$_`"" } else { $_ } }
    $windowsPowerShell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $process = Start-Process -PassThru -NoNewWindow -FilePath $windowsPowerShell -ArgumentList ($line -join ' ')
    $null = $process.Handle # Without it Windows PowerShell has no exit code to give.
    if ($process.WaitForExit($Seconds * 1000)) { return $process.ExitCode }
    Write-Host "$Script did not finish in $Seconds seconds and was stopped."
    & (Join-Path ([Environment]::SystemDirectory) 'taskkill.exe') /T /F /PID $process.Id | Out-Null
    # Windows shows the prompt from a process of its own, not the script's, and names the INF there.
    Get-CimInstance Win32_Process -Filter "Name='rundll32.exe'" |
        Where-Object { $_.CommandLine -match 'InstallSecurityPrompt' -and $_.CommandLine -match '\\MttVDD\.inf' } |
        ForEach-Object { Write-Host 'Closed the open Windows prompt for the driver.'; Stop-Process -Id $_.ProcessId -Force }
}

$code = Invoke-Script $Rest $Seconds
if ($null -eq $code -and $Script -eq 'vdd-driver-repair.ps1') { $code = Invoke-Script @('-Undo') $UndoSeconds }
exit $(if ($null -eq $code) { 1 } else { $code })
