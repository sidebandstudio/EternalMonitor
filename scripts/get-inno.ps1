# Gives the path of the Inno Setup compiler that Setup is made for, and gets it first when
# it isn't there. Setup's window (installer\window.iss) uses what this version can do, and
# what a runner or a developer's PC has can be older or newer. It goes into build\, needs no
# administrator and leaves an installed Inno Setup alone.
$ErrorActionPreference = "Stop"
$version = "6.7.4"
$sha256 = "a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c"

$repo = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $repo "build\inno-$version"
$iscc = Join-Path $dir "ISCC.exe"
if (Test-Path $iscc) { return $iscc }

New-Item -ItemType Directory -Path (Join-Path $repo "build") -Force | Out-Null
$setup = Join-Path $repo "build\innosetup-$version.exe"
$url = "https://github.com/jrsoftware/issrc/releases/download/is-$($version.Replace('.', '_'))/innosetup-$version.exe"
$ProgressPreference = "SilentlyContinue"
# GitHub's download servers sometimes answer 5xx for a minute or two.
$waits = 10, 20, 30, 60
for ($try = 1; ; $try++) {
    try {
        Invoke-WebRequest -Uri $url -OutFile $setup -UseBasicParsing
        break
    } catch {
        if ($try -gt $waits.Count) { throw }
        Write-Warning "Download of $url failed (try $try): $($_.Exception.Message)"
        Start-Sleep -Seconds $waits[$try - 1]
    }
}
$hash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
if ($hash -ne $sha256) {
    Remove-Item $setup
    throw "Inno Setup $version has the hash $hash, expected $sha256."
}
$run = Start-Process $setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CURRENTUSER", "/PORTABLE=1", "/DIR=`"$dir`"" -Wait -PassThru
if ($run.ExitCode -ne 0 -or -not (Test-Path $iscc)) { throw "Inno Setup $version could not be unpacked (code $($run.ExitCode))." }
$iscc
