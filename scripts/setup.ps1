<#
Get this PC ready to build and test EternalMonitor (Windows).

  scripts\setup.ps1           look, ask once, install what is missing
  scripts\setup.ps1 --yes     install without asking
  scripts\setup.ps1 --check   only look; exits 1 if something is missing

If Windows refuses to run it:
  powershell -ExecutionPolicy Bypass -File scripts\setup.ps1

Everything comes from winget, except FFmpeg: that is the same 7.1.1 SDK CI
builds with, unpacked to C:\ffmpeg. FFMPEG_DIR, LIBCLANG_PATH and the PATH are
set for your account only. On macOS and Linux, run scripts/setup.sh.
#>
param(
    [switch]$Yes,
    [switch]$Check,
    [switch]$Help,
    [Parameter(ValueFromRemainingArguments = $true)][string[]]$Rest
)
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
$FfmpegUrl = 'https://github.com/GyanD/codexffmpeg/releases/download/7.1.1/ffmpeg-7.1.1-full_build-shared.zip'
$FfmpegSha256 = '9f28727e8b472a04c1d2e520aaa425dca82721b995139b35710091130ea6e699'

function Stop-Setup([string]$Message, [int]$Code = 1) {
    Write-Host $Message
    exit $Code
}

foreach ($arg in $Rest) {
    switch ($arg) {
        '--yes' { $Yes = $true }
        '--check' { $Check = $true }
        '--help' { $Help = $true }
        default { Stop-Setup "Unknown option: $arg. Try scripts\setup.ps1 --help" 2 }
    }
}
if ($Help) {
    $source = Get-Content -Raw -LiteralPath $PSCommandPath
    Write-Host (($source -split '#>')[0] -replace '^\s*<#\s*', '')
    exit 0
}
if ($env:OS -ne 'Windows_NT') { Stop-Setup 'This script is for Windows. On macOS and Linux, run scripts/setup.sh.' }
if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { Stop-Setup 'This needs a PC with an Intel or AMD processor.' }

$Toolchain = [regex]::Match((Get-Content -Raw "$Root\rust-toolchain.toml"), '(?m)^channel\s*=\s*"(.+?)"').Groups[1].Value
if (-not $Toolchain) { Stop-Setup 'rust-toolchain.toml names no Rust version.' }
# Rustup would install a missing toolchain when asked for its parts.
$env:RUSTUP_AUTO_INSTALL = '0'

# ---- What is there? None of these changes anything. ----

function Test-Command([string]$Name) { [bool](Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue) }

function Test-Compiler {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $vswhere)) { return $false }
    $found = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    # The Windows SDK has rc.exe, which puts the icon into the app.
    return [bool]$found -and (Test-Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\rc.exe")
}

function Test-Libclang([string]$Folder) { [bool]$Folder -and (Test-Path (Join-Path $Folder 'libclang.dll')) }

# FFmpeg 7.1 is libavcodec 61.19. The app needs the DLLs, the build the rest.
function Test-FfmpegSdk([string]$Folder) {
    if (-not $Folder) { return $false }
    $minor = Join-Path $Folder 'include\libavcodec\version.h'
    return (Test-Path (Join-Path $Folder 'bin\avcodec-61.dll')) -and
        (Test-Path (Join-Path $Folder 'lib\avcodec.lib')) -and (Test-Path $minor) -and
        [bool](Select-String -Path $minor -Pattern 'LIBAVCODEC_VERSION_MINOR\s+19\b' -Quiet)
}

function Test-Ffmpeg {
    if (-not (Test-FfmpegSdk $env:FFMPEG_DIR)) { return $false }
    $bin = (Join-Path $env:FFMPEG_DIR 'bin').TrimEnd('\')
    return [bool](($env:Path -split ';') | Where-Object { $_.TrimEnd('\') -eq $bin })
}

function Test-Rust {
    if (-not (Test-Command 'rustup')) { return $false }
    # Windows PowerShell turns a program's error text into an exception.
    $ErrorActionPreference = 'Continue'
    $parts = (& rustup component list --installed --toolchain $Toolchain 2>$null) -join ' '
    return $LASTEXITCODE -eq 0 -and $parts -match 'clippy' -and $parts -match 'rustfmt'
}

function Get-Missing {
    $parts = @(
        @('compiler', 'Visual Studio C++ build tools and the Windows SDK', (Test-Compiler)),
        @('llvm', 'LLVM, where the build finds it', (Test-Libclang $env:LIBCLANG_PATH)),
        @('ffmpeg', 'FFmpeg 7.1, where the build finds it', (Test-Ffmpeg)),
        @('rust', "Rust $Toolchain with clippy and rustfmt", (Test-Rust))
    )
    foreach ($part in $parts) {
        if ($part[2]) { Write-Host "  ok       $($part[1])" }
        else {
            Write-Host "  missing  $($part[1])"
            $part[0]
        }
    }
}

# ---- Installing ----

# For this window and for every new one.
function Set-Variable-For-User([string]$Name, [string]$Value) {
    [Environment]::SetEnvironmentVariable($Name, $Value, 'User')
    Set-Item "env:$Name" $Value
}

function Add-To-Path([string]$Folder) {
    # Read and write it unexpanded, so entries such as %USERPROFILE%\bin survive.
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    $old = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    if (($old -split ';') -notcontains $Folder) {
        $new = (@($old.TrimEnd(';'), $Folder) | Where-Object { $_ }) -join ';'
        $key.SetValue('Path', $new, 'ExpandString')
    }
    $key.Close()
    if (($env:Path -split ';') -notcontains $Folder) { $env:Path = "$env:Path;$Folder" }
}

function Install-Package([string]$Id, [string]$Name, [string[]]$More = @()) {
    if (-not (Test-Command 'winget')) {
        Stop-Setup 'winget is missing. Install App Installer from the Microsoft Store, then run this again.'
    }
    & winget install --exact --id $Id --source winget --accept-source-agreements --accept-package-agreements @More | Out-Host
    if ($LASTEXITCODE -ne 0) { Stop-Setup "$Name could not be installed. See the message above, then run this again." }
}

function Install-Compiler {
    # If Visual Studio is there without C++, winget would call it installed.
    Install-Package 'Microsoft.VisualStudio.2022.BuildTools' 'The Visual Studio build tools' @('--force', '--override',
        '--passive --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
}

function Install-Llvm {
    $bin = "$env:ProgramFiles\LLVM\bin"
    if (-not (Test-Libclang $bin)) { Install-Package 'LLVM.LLVM' 'LLVM' }
    if (-not (Test-Libclang $bin)) { Stop-Setup "LLVM is not in $bin. Set LIBCLANG_PATH to its bin folder, then run this again." }
    Set-Variable-For-User 'LIBCLANG_PATH' $bin
}

function Install-Ffmpeg {
    $target = 'C:\ffmpeg'
    if (Test-FfmpegSdk $env:FFMPEG_DIR) { $target = $env:FFMPEG_DIR.TrimEnd('\') }
    elseif (-not (Test-FfmpegSdk $target)) {
        # Never write into a folder that holds something else.
        if (Test-Path $target) { $target = 'C:\ffmpeg-7.1.1' }
        if (-not (Test-FfmpegSdk $target)) {
            if (Test-Path $target) { Stop-Setup "$target is not a complete FFmpeg 7.1. Rename that folder, then run this again." }
            $work = Join-Path ([IO.Path]::GetTempPath()) "ffmpeg-$([guid]::NewGuid())"
            New-Item -ItemType Directory $work | Out-Null
            try {
                Write-Host 'Downloading FFmpeg 7.1.1 (72 MB)'
                $ProgressPreference = 'SilentlyContinue' # The progress bar slows the download down a lot.
                [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
                try { Invoke-WebRequest -UseBasicParsing -Uri $FfmpegUrl -OutFile "$work\ffmpeg.zip" }
                catch { Stop-Setup 'FFmpeg could not be downloaded. Check the internet connection and run this again.' }
                if ((Get-FileHash "$work\ffmpeg.zip" -Algorithm SHA256).Hash -ne $FfmpegSha256) {
                    Stop-Setup 'The FFmpeg download is damaged. Run this again.'
                }
                Expand-Archive "$work\ffmpeg.zip" "$work\out"
                try { Move-Item "$work\out\ffmpeg-7.1.1-full_build-shared" $target }
                catch { Stop-Setup "FFmpeg could not be put into $target. Run this again in a PowerShell opened with Run as administrator." }
            }
            finally { Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue }
        }
    }
    Set-Variable-For-User 'FFMPEG_DIR' $target
    Add-To-Path "$target\bin"
}

function Install-Rust {
    if (-not (Test-Command 'rustup')) {
        Install-Package 'Rustlang.Rustup' 'Rust'
        $env:Path = "$env:Path;$env:USERPROFILE\.cargo\bin"
    }
    if (-not (Test-Command 'rustup')) { Stop-Setup 'Rust is installed. Open a new PowerShell window and run this again.' }
    $ErrorActionPreference = 'Continue'
    & rustup toolchain install $Toolchain --profile minimal --component clippy --component rustfmt | Out-Host
    if ($LASTEXITCODE -ne 0) { Stop-Setup "Rust $Toolchain could not be installed. Check the internet connection and run this again." }
}

# ---- Go ----

Write-Host 'EternalMonitor needs:'
$missing = @(Get-Missing)
$installed = $missing.Count -ne 0
if ($installed) {
    if ($Check) {
        Write-Host 'To install what is missing, run scripts\setup.ps1'
        exit 1
    }
    if (-not $Yes) {
        # Without a keyboard Read-Host returns nothing at all, and nothing
        # -notmatch 'y' is not true. Ask only a person, and want a real yes.
        if ([Console]::IsInputRedirected) {
            Stop-Setup 'Nothing was installed. Run scripts\setup.ps1 --yes to install without a question.'
        }
        $answer = [string](Read-Host 'Install what is missing? [y/N]')
        if (@('y', 'yes') -notcontains $answer.Trim()) { Stop-Setup 'Nothing was installed.' }
    }
    switch ($missing) {
        'compiler' { Install-Compiler }
        'llvm' { Install-Llvm }
        'ffmpeg' { Install-Ffmpeg }
        'rust' { Install-Rust }
    }
    Write-Host 'Now:'
    $missing = @(Get-Missing)
    if ($missing.Count -ne 0) {
        Stop-Setup "Still missing: $($missing -join ', '). Open a new PowerShell window and run this again."
    }
}

Write-Host ''
if ($installed) { Write-Host 'Ready. Open a new PowerShell window, then try:' } else { Write-Host 'Ready. Try:' }
Write-Host '  cargo test --workspace --locked'
Write-Host '  Quit the installed host first, including its tray icon. Then try EM Dev:'
Write-Host '  cargo run --locked -p eternal-host --profile developer --features developer'
exit 0
