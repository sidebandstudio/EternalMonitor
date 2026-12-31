param(
    [switch]$Release, [switch]$Test, [switch]$Lint,
    [string]$Repository = 'D:\AgentWork\Eternal-Monitor',
    [string]$RunnerRoot = 'D:\AgentWork\em-v030',
    [string]$FFmpegBin = 'D:\AgentWork\sdk\ffmpeg-7.1.1-full_build-shared\bin'
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$work = Split-Path -Parent $RunnerRoot
$env:FFMPEG_DIR = Split-Path -Parent $FFmpegBin.TrimEnd('\')
$env:LIBCLANG_PATH = Join-Path $work 'LLVM\bin'
$env:CARGO_HOME = Join-Path $work 'cargo'
$env:RUSTUP_HOME = Join-Path $work 'rustup'
$env:CARGO_TARGET_DIR = Join-Path $Repository 'target'
$env:TEMP = Join-Path $work 'temp'
$env:TMP = $env:TEMP
$env:PATH = "$env:FFMPEG_DIR\bin;$env:USERPROFILE\.cargo\bin;" + $env:PATH
$vsRoot = 'C:\Program Files\Microsoft Visual Studio\2022\Community'
Import-Module "$vsRoot\Common7\Tools\Microsoft.VisualStudio.DevShell.dll"
Enter-VsDevShell -VsInstallPath $vsRoot -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
$env:BINDGEN_EXTRA_CLANG_ARGS = (($env:INCLUDE -split ';' | Where-Object { $_ } | ForEach-Object { '-isystem "' + $_ + '"' }) -join ' ')
Set-Location -LiteralPath $Repository
$logs = Join-Path $RunnerRoot 'logs'
New-Item -ItemType Directory -Force $logs, $env:TEMP | Out-Null
$toolchain = [regex]::Match((Get-Content rust-toolchain.toml -Raw), 'channel\s*=\s*"([^"]+)"').Groups[1].Value
if (!$toolchain) { throw 'Missing pinned toolchain' }
rustup toolchain install $toolchain --profile minimal --component rustfmt --component clippy --no-self-update
if ($LASTEXITCODE -ne 0) { throw 'Rust toolchain installation failed' }
$log = Join-Path $logs ('build-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.txt')
Start-Transcript -Path $log -Force | Out-Null
try {
    rustc --version
    # usb-direct: the remote runs keep a cabled iPad off with ETERNAL_USB_DIRECT.
    $buildArgs = @('build','-p','eternal-host','--features','usb-direct,test-hooks','--locked')
    if ($Release) { $buildArgs += '--release' }
    & cargo @buildArgs
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    if ($Release) {
        & (Join-Path $PSScriptRoot 'Open-VirtualTestHost.ps1') -Path (Join-Path $RunnerRoot 'fixture\eternal-host.exe') `
            -PublishFrom "$env:CARGO_TARGET_DIR\release\eternal-host.exe"
    }
    if ($Lint) {
        cargo clippy --workspace --all-targets --locked -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw 'cargo clippy failed' }
    }
    if ($Test) {
        cargo test --workspace --locked
        if ($LASTEXITCODE -ne 0) { throw 'cargo test failed' }
    }
    $profile = if ($Release) { 'release' } else { 'debug' }
    Write-Host "Binary: $env:CARGO_TARGET_DIR\$profile\eternal-host.exe"
    Write-Host "C: free bytes: $((Get-PSDrive C).Free)"
} finally { Stop-Transcript | Out-Null }
