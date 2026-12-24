# For the uninstaller: starts the app once as the person at this screen, so that it takes away what
# it made for them (host/src/clean_up.rs). The uninstaller runs as administrator, maybe with another
# person's password; the app must run as its own user, without those rights. Windows does that with a
# scheduled task that exists only for this.
#
# Exit code: the app's (0 done, 3 something small stayed, 2 settings stayed that should have gone),
# or 2 when nobody is signed in or the app couldn't be started or didn't end in time. Never 1:
# PowerShell says that when it can't run a script at all.
param(
    [Parameter(Mandatory = $true)][string]$App,
    [switch]$Settings,
    [string]$TaskName = 'EternalMonitor Clean-up'
)
$ErrorActionPreference = 'Stop'
$notDone = 2
# The app gives itself 25 seconds.
$within = 35
# Task Scheduler's results while a task waits or runs.
$notYet = 0x41303, 0x41301, 0x41325

# The person whose desktop this is.
function Get-PersonHere {
    $session = (Get-Process -Id $PID).SessionId
    $desktop = Get-CimInstance Win32_Process -Filter "Name = 'explorer.exe' AND SessionId = $session" | Select-Object -First 1
    if ($desktop) { (Invoke-CimMethod -InputObject $desktop -MethodName GetOwnerSid).Sid }
}

$registered = $false
try {
    $person = Get-PersonHere
    if (!$person) {
        Write-Output 'Nobody is signed in here, so nothing is taken away for a person.'
        exit $notDone
    }
    $arguments = if ($Settings) { '--clean-up settings' } else { '--clean-up' }
    $action = New-ScheduledTaskAction -Execute "`"$App`"" -Argument $arguments
    $principal = New-ScheduledTaskPrincipal -UserId $person -LogonType Interactive -RunLevel Limited
    $options = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit (New-TimeSpan -Minutes 1)
    # One that was left behind would still show its old result.
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false -ErrorAction SilentlyContinue
    Register-ScheduledTask -TaskName $TaskName -Action $action -Principal $principal -Settings $options -Force | Out-Null
    $registered = $true
    Start-ScheduledTask -TaskName $TaskName
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 200
        $result = (Get-ScheduledTaskInfo -TaskName $TaskName).LastTaskResult
        $ended = $result -notin $notYet -and (Get-ScheduledTask -TaskName $TaskName).State -ne 'Running'
    } until ($ended -or $watch.Elapsed.TotalSeconds -ge $within)
    if (!$ended) {
        # The app lives on for about a second after its task was stopped, and its file goes next.
        $late = @(Get-Process -ErrorAction SilentlyContinue | Where-Object Path -eq $App)
        Stop-ScheduledTask -TaskName $TaskName
        foreach ($process in $late) {
            if (!$process.WaitForExit(5000)) {
                $process.Kill()
                $process.WaitForExit(5000) | Out-Null
            }
        }
        Write-Output 'The app did not end in time.'
        exit $notDone
    }
    Write-Output "The app ended with $result."
    if ($result -in 0, 3) { exit $result }
    exit $notDone
} catch {
    Write-Output "Not cleaned up: $($_.Exception.Message)"
    exit $notDone
} finally {
    if ($registered) { Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false -ErrorAction SilentlyContinue }
}
