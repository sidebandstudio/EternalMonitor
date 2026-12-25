# Windows asks about the driver by the name of who signed its catalog. Setup tells people that name
# (DriverAdvice in texts.iss), so it has to be the one Windows shows, in every language. Run by
# scripts\build-installer.ps1 with the catalog it puts into Setup. The check also runs against broken
# copies of the texts, which it must reject.
param([Parameter(Mandatory = $true)][string]$Catalog)
$ErrorActionPreference = 'Stop'
$signer = (Get-AuthenticodeSignature $Catalog).SignerCertificate
if (!$signer) { throw "$Catalog is not signed" }
$publisher = $signer.GetNameInfo([Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
$texts = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot '..\texts.iss')

function Get-Failures([string]$Text) {
    $advice = [regex]::Matches($Text, '(?m)^DriverAdvice_(\w+)=(.*)$')
    if ($advice.Count -ne 11) { "DriverAdvice is there in $($advice.Count) languages, not 11" }
    foreach ($line in $advice) {
        if (!$line.Groups[2].Value.Contains($publisher)) { "Windows asks about $publisher, and DriverAdvice_$($line.Groups[1].Value) names somebody else" }
    }
}

$failures = @(Get-Failures $texts)
if ($failures) { throw "The advice for Windows' question is wrong:`n  " + ($failures -join "`n  ") }

$broken = [ordered]@{
    'another name in one language' = [regex]::Replace($texts, "(?m)^(DriverAdvice_hindi=.*)$([regex]::Escape($publisher))", '$1Somebody')
    'missing in one language' = [regex]::Replace($texts, '(?m)^DriverAdvice_korean=.*\n', '')
}
foreach ($case in $broken.Keys) {
    if ($broken[$case] -ceq $texts) { throw "The '$case' copy is the real text; update this test" }
    if (!@(Get-Failures $broken[$case])) { throw "The check passes a broken text: $case" }
}
Write-Output "PASS: Setup names $publisher, who signed the driver, in 11 languages, $($broken.Count) broken copies rejected"
