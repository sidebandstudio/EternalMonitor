# Stage the newest signed x64 C runtime across Visual Studio installations.
# The newest product may be SQL Server Management Studio, which has none.
param(
    [Parameter(Mandatory)][string]$VsWhere,
    [Parameter(Mandatory)][string]$Staging,
    [switch]$Required
)

$ErrorActionPreference = "Stop"

# An installation path can contain brackets. Keep it literal all the way
# through signing checks and copying. Only the CRT directory name is a pattern.
$runtime = if (Test-Path -LiteralPath $VsWhere -PathType Leaf) {
    & $VsWhere -products * -property installationPath |
        Where-Object { -not [string]::IsNullOrWhiteSpace($_) } |
        ForEach-Object {
            Get-ChildItem -LiteralPath "$_\VC\Redist\MSVC" -Directory -ErrorAction SilentlyContinue
        } | ForEach-Object {
            Get-ChildItem -LiteralPath "$($_.FullName)\x64" -Directory -Filter "Microsoft.VC*.CRT" -ErrorAction SilentlyContinue
        } | ForEach-Object {
            Get-Item -LiteralPath "$($_.FullName)\vcruntime140.dll" -ErrorAction SilentlyContinue
        } | Where-Object { $_ -is [IO.FileInfo] } |
        Sort-Object { [version]$_.VersionInfo.FileVersionRaw } | Select-Object -Last 1
}
$runtimeSig = if ($runtime) { Get-AuthenticodeSignature -LiteralPath $runtime.FullName }
if ($runtimeSig -and $runtimeSig.Status -eq "Valid" -and $runtimeSig.SignerCertificate.Subject -match "O=Microsoft Corporation") {
    Copy-Item -LiteralPath $runtime.FullName -Destination $Staging
    Write-Host "      C runtime: $($runtime.VersionInfo.FileVersionRaw)"
} elseif ($Required) {
    throw "vcruntime140.dll, signed by Microsoft, was not found in Visual Studio's redistributable folder."
} else {
    Write-Warning "vcruntime140.dll was not found: the app won't start on a PC without Microsoft's C runtime."
}
