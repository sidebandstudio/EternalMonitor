# Setup and uninstall checks. The native scheduler tests live under host/src/vdd.
param([switch]$RunRegistration)

$ErrorActionPreference = 'Stop'
$systemPowerShell = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
function Assert-FixtureRegistrar([string]$Source) {
    $tokens = $parseErrors = $null
    $scriptAst = [System.Management.Automation.Language.Parser]::ParseInput($Source, [ref]$tokens, [ref]$parseErrors)
    $parameters = @($scriptAst.ParamBlock.Parameters | ForEach-Object { $_.Name.VariablePath.UserPath })
    if ($parseErrors -or 'TaskNamePrefix' -notin $parameters -or 'ResultMarker' -notin $parameters) {
        throw 'Refusing to run a VDD registrar without top-level TaskNamePrefix and ResultMarker parameters.'
    }
}

# A nested or textual mention of the parameters does not make the registrar
# safe to invoke. PowerShell can silently leave unbound arguments in $args.
try {
    Assert-FixtureRegistrar 'function Legacy { param($TaskNamePrefix, $ResultMarker) }; Legacy'
    throw 'The fixture guard accepted a legacy registrar.'
} catch {
    if ($_.Exception.Message -notlike 'Refusing to run a VDD registrar*') { throw }
}

$registrar = Join-Path $PSScriptRoot '..\..\installer\scripts\vdd-tasks-setup.ps1'
Assert-FixtureRegistrar (Get-Content -Raw $registrar)

function Test-MockedRegistrar([string]$SlowCall, [switch]$StopOnly) {
    # Use the real registrar with a scheduler whose call returns just after
    # its ten-second budget. A ready state must not hide an expired budget.
    $settings = [pscustomobject]@{ Priority = 4; DisallowStartIfOnBatteries = $false; StopIfGoingOnBatteries = $false }
    $task = [pscustomobject]@{ SlowCall = $SlowCall; SlowCallRan = $false; Stops = 0
        Definition = [pscustomobject]@{ Settings = $settings } }
    $task | Add-Member ScriptMethod SetSecurityDescriptor { param($descriptor, $flags) }
    $task | Add-Member ScriptMethod Stop {
        param($flags)
        $this.Stops++
        if ($this.SlowCall -eq 'Stop') {
            $this.SlowCallRan = $true
            Start-Sleep -Milliseconds 10100
        }
    }
    $task | Add-Member ScriptProperty State {
        if ($this.SlowCall -eq 'Stop') { throw 'Read state after the slow Stop returned.' }
        if ($this.SlowCall -eq 'State') {
            $this.SlowCallRan = $true
            Start-Sleep -Milliseconds 10100
        }
        3
    }
    $folder = [pscustomobject]@{ Task = $task }
    $folder | Add-Member ScriptMethod GetTask { param($name) $this.Task }
    $service = [pscustomobject]@{ Folder = $folder }
    $service | Add-Member ScriptMethod Connect {}
    $service | Add-Member ScriptMethod GetFolder { param($path) $this.Folder }

    function New-Object { param($ComObject) $service }
    function New-ScheduledTaskPrincipal {
        if ($StopOnly) { throw 'The stop before copying must not prepare new task definitions.' }
    }
    function New-ScheduledTaskSettingsSet {
        param([int]$Priority)
        if ($Priority -ne 4) { throw "Expected normal priority, got $Priority" }
    }
    function New-ScheduledTaskAction {
        param($Execute, $Argument)
        if ($Execute -ne $systemPowerShell) { throw "Unexpected task executable: $Execute" }
    }
    function Register-ScheduledTask {
        if ($SlowCall) { throw 'Registration continued after the deadline.' }
    }
    function powershell.exe { throw 'The registrar attempted a device toggle. Only Setup should do that.' }

    if ($StopOnly) {
        & $registrar -TaskNamePrefix 'Fixture VDD' -StopOnly | Out-Null
        if ($task.Stops -ne 2) { throw 'Setup must stop both display tasks before copying.' }
        return
    }
    if (!$SlowCall) {
        & $registrar -TaskNamePrefix 'Fixture VDD' | Out-Null
        return
    }
    try {
        & $registrar -TaskNamePrefix 'Fixture VDD'
        throw 'The registrar accepted an expired deadline.'
    } catch {
        if (!$task.SlowCallRan -or $_.Exception.Message -ne 'Timed out stopping previous virtual display tasks.') { throw }
    }
}

Test-MockedRegistrar '' -StopOnly
Test-MockedRegistrar ''
Test-MockedRegistrar 'Stop'
Test-MockedRegistrar 'State'
Write-Output 'VDD registrar checks passed: legacy registrar rejected, no direct toggle, slow Stop and state read counted against the deadline'

function Test-RemovalWithoutPowerShellOnPath {
    # Run the uninstall script with a harmless toggle and no real task removal.
    function Unregister-ScheduledTask {}
    $fixture = Join-Path $env:TEMP ('em-vdd-remove-' + [guid]::NewGuid().ToString('N'))
    $oldPath = $env:Path
    New-Item -ItemType Directory -Path $fixture | Out-Null
    try {
        Copy-Item (Join-Path $PSScriptRoot '..\..\installer\scripts\vdd-tasks-remove.ps1') $fixture
        Set-Content (Join-Path $fixture 'vdd-toggle.ps1') 'param($Action); Write-Output "toggle=$Action"'
        $env:Path = [Environment]::SystemDirectory
        $result = & (Join-Path $fixture 'vdd-tasks-remove.ps1')
        if ($result -ne 'toggle=disable') { throw "Uninstall failed to disable the display: $result" }
    } finally {
        $env:Path = $oldPath
        Remove-Item -LiteralPath $fixture -Recurse -Force
    }
}
Test-RemovalWithoutPowerShellOnPath

if ($env:CI -ne 'true' -and !$RunRegistration) {
    Write-Output 'Skipping real VDD task registration checks outside CI. Use -RunRegistration to opt in.'
    exit 0
}

# The mock cases above also run in a normal shell.
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$user = [Security.Principal.WindowsPrincipal]::new($identity)
if (!$user.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Output 'Skipping real VDD task registration checks: this shell is not elevated.'
    exit 0
}

$id = [guid]::NewGuid().ToString('N')
$prefix = "EternalMonitor VDD Test $id"
$names = "$prefix Enable", "$prefix Disable"
# A task surviving an interrupted test must not run a script a normal user can edit.
$fixture = Join-Path $env:ProgramFiles "em-vdd-task-setup-test-$id"
$created = @()
New-Item -ItemType Directory -Path $fixture | Out-Null
try {
    Copy-Item $registrar $fixture
    $fixtureRegistrar = Join-Path $fixture 'vdd-tasks-setup.ps1'
    Assert-FixtureRegistrar (Get-Content -Raw $fixtureRegistrar)
    Set-Content -Path (Join-Path $fixture 'vdd-toggle.ps1') -Value 'param([string]$Action); exit 0'

    # Install older definitions with sleeping actions. Allow starts so this
    # test also works on a laptop already on battery.
    $action = New-ScheduledTaskAction -Execute $systemPowerShell `
        -Argument '-NoProfile -NonInteractive -Command "Start-Sleep -Seconds 300"'
    $principal = New-ScheduledTaskPrincipal -UserId 'SYSTEM' -LogonType ServiceAccount -RunLevel Highest
    $oldSettings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries
    $service = New-Object -ComObject Schedule.Service
    $service.Connect()
    $folder = $service.GetFolder('\')
    foreach ($name in $names) {
        Register-ScheduledTask -TaskPath '\' -TaskName $name -Action $action -Principal $principal -Settings $oldSettings | Out-Null
        $created += $name
        Start-ScheduledTask -TaskPath '\' -TaskName $name
    }
    $deadline = (Get-Date).AddSeconds(30)
    foreach ($name in $names) {
        while ($folder.GetTask($name).State -ne 4) {
            if ((Get-Date) -ge $deadline) { throw "The sleeping test task '$name' did not start." }
            Start-Sleep -Milliseconds 100
        }
    }

    $marker = Join-Path $fixture 'verified'
    & $fixtureRegistrar -TaskNamePrefix $prefix -ResultMarker $marker
    foreach ($name in $names) {
        $task = $folder.GetTask($name)
        if ($task.State -in @(2, 4) -or $task.GetInstances(0).Count -ne 0) {
            throw "An instance of '$name' survived task registration."
        }
        $registered = Get-ScheduledTask -TaskPath '\' -TaskName $name
        if ($registered.Actions.Count -ne 1 -or $registered.Actions[0].Execute -ne $systemPowerShell) {
            throw "'$name' must run Windows PowerShell by its full path."
        }
        $settings = $registered.Settings
        if ($settings.Priority -ne 4) { throw "'$name' must run at normal priority." }
        if ($settings.DisallowStartIfOnBatteries -ne $false -or $settings.StopIfGoingOnBatteries -ne $false) {
            throw "'$name' must be allowed to start and keep running on battery."
        }
    }
    if (!(Test-Path -LiteralPath $marker)) { throw 'Setup did not record verified task registration.' }
    Write-Output 'Setup stopped both old task instances and registered both tasks with battery power allowed.'
} finally {
    $cleanupErrors = @()
    foreach ($name in $created) {
        Stop-ScheduledTask -TaskPath '\' -TaskName $name -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -TaskPath '\' -TaskName $name -Confirm:$false -ErrorAction SilentlyContinue -ErrorVariable +cleanupErrors
    }
    Remove-Item -LiteralPath $fixture -Recurse -Force -ErrorAction SilentlyContinue
    if ($cleanupErrors) { throw "Could not remove the VDD test tasks: $cleanupErrors" }
}
# Some cases end their child with exit code 1 on purpose. Without this the
# last one stays in $LASTEXITCODE, and a CI step that ends with it fails.
# Every failure above throws, which exits 1.
exit 0
