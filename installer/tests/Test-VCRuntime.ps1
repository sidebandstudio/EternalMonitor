# Exercise the real PowerShell filesystem provider. Only the product list and
# signature response are simulated. No Visual Studio installation is needed.
$ErrorActionPreference = "Stop"
$copyRuntime = Join-Path $PSScriptRoot '..\..\scripts\win\Copy-VCRuntime.ps1'
$work = Join-Path ([IO.Path]::GetTempPath()) ("em-runtime-" + [guid]::NewGuid().ToString('N'))
$staging = Join-Path $work 'staging'
$locator = Join-Path $work 'products.ps1'
$dll = 'vcruntime140.dll'
$dir = 'VC\Redist\MSVC\14.44\x64\Microsoft.VC143.CRT'
$wanted = "$work\VS [A]\$dir\$dll"

function Get-AuthenticodeSignature([string]$FilePath, [string]$LiteralPath) {
    if ($FilePath -or $LiteralPath -ne $wanted) { throw 'Setup must check the exact runtime path' }
    [pscustomobject]@{
        Status = $status
        SignerCertificate = [pscustomobject]@{ Subject = $publisher }
    }
}

function Assert-Refused {
    try {
        & $copyRuntime -VsWhere $locator -Staging $staging -Required
        throw 'Setup accepted a missing or untrusted runtime'
    } catch {
        if ($_.Exception.Message -notlike 'vcruntime140.dll, signed by Microsoft, was not found*') { throw }
    }
    if (Test-Path -LiteralPath "$staging\$dll") { throw 'The refused runtime was copied' }
}

try {
    [void][IO.Directory]::CreateDirectory($staging)
    @'
"$PSScriptRoot\SQL tools"
if ($args -contains '-latest') { return }
"$PSScriptRoot\VS [A]"
"$PSScriptRoot\VS older"
'@ | Set-Content -LiteralPath $locator -Encoding ASCII

    # The first path has no runtime. PowerShell expands [A] to A unless
    # given literal paths. The last installation has an older file version.
    foreach ($name in 'VS [A]', 'VS A', 'VS older') {
        [void][IO.Directory]::CreateDirectory("$work\$name\$dir")
    }
    [IO.File]::WriteAllText("$work\VS A\$dir\$dll", 'next door')
    [IO.File]::WriteAllText("$work\VS older\$dir\$dll", 'no version')
    [IO.File]::Copy("$env:SystemRoot\System32\kernel32.dll", $wanted)
    $status = 'Valid'
    $publisher = 'O=Microsoft Corporation'
    & $copyRuntime -VsWhere $locator -Staging $staging -Required
    if ((Get-FileHash -LiteralPath "$staging\$dll").Hash -ne (Get-FileHash -LiteralPath $wanted).Hash) {
        throw 'Setup copied a different file from the one it checked'
    }
    Remove-Item -LiteralPath "$staging\$dll"

    $status = 'NotSigned'
    Assert-Refused
    $status = 'Valid'
    $publisher = 'O=Other'
    Assert-Refused
    [IO.Directory]::Delete("$work\VS [A]", $true)
    [IO.Directory]::Delete("$work\VS older", $true)
    $x86 = "$work\VS [A]\" + $dir.Replace('x64', 'x86')
    [void][IO.Directory]::CreateDirectory($x86)
    [IO.File]::WriteAllText("$x86\$dll", 'wrong architecture')
    Assert-Refused
    Write-Host 'PASS: newest x64 runtime, literal paths, signature, publisher, missing runtime'
} finally {
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
}
