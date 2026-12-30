# Publish only a build containing the USB and capture isolation hooks. On
# launch, keep the same file open against replacement until Start-Process
# owns the image. An ordinary cargo build must never overwrite this copy.
param(
    [Parameter(Mandatory=$true)][string]$Path,
    [string]$PublishFrom
)
$ErrorActionPreference = 'Stop'
$hashFile = "$Path.sha256"
if ($PublishFrom) {
    New-Item -ItemType Directory -Force (Split-Path $Path -Parent) | Out-Null
    Remove-Item -LiteralPath $hashFile -ErrorAction SilentlyContinue
    Copy-Item -LiteralPath $PublishFrom -Destination $Path -Force
}
$file = [IO.File]::Open($Path, 'Open', 'Read', 'Read')
try {
    $hash = (Get-FileHash -InputStream $file -Algorithm SHA256).Hash
    if (!$PublishFrom -and $hash -ne (Get-Content -LiteralPath $hashFile -Raw).Trim()) {
        throw 'The virtual-only host changed after it was built'
    }
    # Inspect the artifact, never run an unknown executable to ask its version.
    $bytes = [IO.File]::ReadAllBytes($Path)
    if (![Text.Encoding]::ASCII.GetString($bytes).Contains('EM_FIXTURE_USB_DIRECT_VIRTUAL_ONLY_V4')) {
        throw 'Missing USB, virtual-only capture or temporary pairing test hooks'
    }
    if ($PublishFrom) {
        [IO.File]::WriteAllText($hashFile, $hash)
        $file.Dispose()
    } else {
        return $file
    }
} catch {
    $file.Dispose()
    throw
}
