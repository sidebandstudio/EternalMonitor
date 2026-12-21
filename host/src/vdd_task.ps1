param([string]$Task, [string]$After)
$ErrorActionPreference = 'Stop'
# Exit 2 means this request failed with the task disabled or ready.
# Exit 3 means the requested task was missing before we could start it.
# A timeout, a missing result or an unknown state leaves the outcome open.
$failureCode = 1
try {
    $service = New-Object -ComObject Schedule.Service
    $service.Connect()
    # Finish any prior invocation of this task, and of the other direction
    # ($After), before requesting another one. The host serializes its own
    # requests, but an Enable it stopped waiting for keeps running in Task
    # Scheduler; a Disable that finished first would be undone by it.
    # Waiting for them must not eat into this run's own time.
    # An install without the other task still runs this one, as before.
    $waitFor = @($Task)
    if ($After) {
        try {
            [void]$service.GetFolder('\').GetTask($After)
            $waitFor = @($After, $Task)
        } catch {
            # 0x80070002: the task does not exist.
            if ($_.Exception.GetBaseException().HResult -ne -2147024894) { throw }
        }
    }
    # A timeout says whether the instance was queued (Task Scheduler never
    # started it) or in progress (the toggle itself did not finish).
    $stateNames = @{ 2 = 'queued'; 4 = 'in progress' }
    $deadline = (Get-Date).AddSeconds(10)
    $folder = $service.GetFolder('\')
    # The requested task is last. Run the same registration we found idle.
    foreach ($name in $waitFor) {
        while ($true) {
            try { $registered = $folder.GetTask($name) } catch {
                if ($name -eq $Task -and $_.Exception.GetBaseException().HResult -eq -2147024894) {
                    $failureCode = 3
                }
                throw
            }
            $state = $registered.State
            if ($state -notin @(2,4)) { break }
            if ((Get-Date) -gt $deadline) { throw "Previous VDD task timed out: $name ($($stateNames[[int]$state]))" }
            Start-Sleep -Milliseconds 50
        }
    }
    if (!$registered.Enabled -or !$registered.Definition.Settings.AllowDemandStart) {
        if ($registered.State -in @(1,3)) { $failureCode = 2 }
        throw "VDD task cannot be started: $Task"
    }
    $running = $registered.Run($null)
    if (!$running) { throw "VDD task did not start: $Task" }
    $deadline = (Get-Date).AddSeconds(15)
    while ($true) {
        if ((Get-Date) -gt $deadline) { throw "VDD task timed out: $Task ($($stateNames[[int]$running.State]))" }
        try { $running.Refresh() } catch {
            # SCHED_E_TASK_NOT_RUNNING means the recorded instance completed.
            if ($_.Exception.GetBaseException().HResult -eq -2147216629) { break }
            throw
        }
        if ($running.State -notin @(2,4)) { break }
        Start-Sleep -Milliseconds 50
    }
    $registered = $service.GetFolder('\').GetTask($Task)
    if ($registered.LastTaskResult -ne 0) {
        if ($registered.State -in @(1,3)) { $failureCode = 2 }
        throw "VDD task failed: $Task, result=$($registered.LastTaskResult)"
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit $failureCode
}
