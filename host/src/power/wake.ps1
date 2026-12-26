$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$power = Join-Path ([Environment]::SystemDirectory) 'powercfg.exe'
$armed = @(& $power /devicequery wake_armed)
$s3 = @(& $power /devicequery wake_from_S3_supported)
$cards = @(Get-NetAdapter -Physical | Where-Object { $_.Status -eq 'Up' -and $_.InterfaceType -in 6,71 })
foreach ($card in $cards) {
    $name = $card.InterfaceDescription
    $unique = @($cards | Where-Object InterfaceDescription -eq $name).Count -eq 1
    $magic = $false
    if ($unique -and $armed -contains $name) {
        try {
            $pm = $card | Get-NetAdapterPowerManagement
            $magic = $pm.WakeOnMagicPacket -eq 'Enabled'
        } catch {}
    }
    $canSleep = $unique -and $s3 -contains $name
    Get-NetIPAddress -InterfaceIndex $card.ifIndex -AddressFamily IPv4 -AddressState Preferred -ErrorAction SilentlyContinue |
        Where-Object { !$_.SkipAsSource } | ForEach-Object {
            '{0} {1} {2} {3} {4}' -f $_.IPAddress, $_.PrefixLength, $card.MacAddress, [int]$magic, [int]$canSleep
        }
}
