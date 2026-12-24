param([string]$Scene)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$out = "$repo\build\look"; New-Item -ItemType Directory -Force $out | Out-Null
Start-Transcript "$out\transcript.txt" | Out-Null
$iscc = & "$repo\scripts\get-inno.ps1"

Add-Type -ReferencedAssemblies System.Drawing, System.Windows.Forms -TypeDefinition (Get-Content -Raw "$PSScriptRoot\Look.cs")
[Look]::Aware()

# A program with the app's name and window, so that Setup has something to open.
$stage = "$repo\build\look-stage"; New-Item -ItemType Directory -Force $stage | Out-Null
$stub = @'
using System; using System.Drawing; using System.Windows.Forms;
class P { [STAThread] static void Main(string[] a) { if (a.Length > 0) return; var f = new Form(); f.Text = "EternalMonitor"; f.BackColor = Color.FromArgb(10,10,11); f.ClientSize = new Size(820,640); f.StartPosition = FormStartPosition.CenterScreen; Application.Run(f); } }
'@
Remove-Item "$stage\*" -Recurse -Force -ErrorAction SilentlyContinue
Add-Type -TypeDefinition $stub -ReferencedAssemblies System.Windows.Forms, System.Drawing -OutputAssembly "$stage\EternalMonitor-host.exe" -OutputType WindowsApplication
Copy-Item "$stage\EternalMonitor-host.exe" "$stage\EternalMonitor-updater.exe"
# As large as the real thing, so that the files take their time.
$random = New-Object byte[] (60MB); (New-Object Random 1).NextBytes($random); [IO.File]::WriteAllBytes("$stage\avcodec.dll", $random)
foreach ($f in 'LICENSE','Geist-OFL.txt','Noto-OFL.txt','Microsoft.Management.Deployment.winmd','winget-LICENSE.txt') { Copy-Item "$repo\LICENSE" "$stage\$f" }

function Build([string]$Version, [string]$Name, [scriptblock]$Patch) {
    Copy-Item "$repo\installer\window.iss" "$repo\build\window.keep"
    try {
        if ($Patch) {
            $text = [IO.File]::ReadAllText("$repo\installer\window.iss").Replace("`r`n", "`n")
            $new = & $Patch $text
            if ($new -ceq $text) { throw "Nothing patched for $Name" }
            [IO.File]::WriteAllText("$repo\installer\window.iss", $new)
        }
        & $iscc /Q "/DStagingDir=$stage" "/DAppVersion=$Version" "/O$repo\build\look-setup" "/F$Name" "$repo\installer\EternalMonitor.iss"
        if ($LASTEXITCODE) { throw "ISCC $LASTEXITCODE" }
    } finally { Copy-Item "$repo\build\window.keep" "$repo\installer\window.iss" -Force }
    "$repo\build\look-setup\$Name.exe"
}
. "$PSScriptRoot\scenes.ps1"
Stop-Transcript | Out-Null
