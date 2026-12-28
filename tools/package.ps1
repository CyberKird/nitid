# Builds nothing: collects a finished release build into Nitid-win-x64.zip and its SHA-256.
# Usage: tools\package.ps1 -Out <folder> [-Build <target\release folder>]
param([Parameter(Mandatory)][string]$Out, [string]$Build)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
if (-not $Build) { $Build = Join-Path ($(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' })) 'release' }
$nuget = if ($env:NUGET_PACKAGES) { $env:NUGET_PACKAGES } else { Join-Path $env:USERPROFILE '.nuget\packages' }

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products * -property installationPath
$crt = Get-ChildItem (Join-Path $vs 'VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT') -Directory | Sort-Object FullName | Select-Object -Last 1
if (-not $crt) { throw 'Visual C++ redistributable files not found' }

$stage = Join-Path $Out 'stage'
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force (Join-Path $stage 'models'), (Join-Path $stage 'licenses') | Out-Null

foreach ($f in 'Nitid.exe', 'onnxruntime.dll', 'DirectML.dll') { Copy-Item (Join-Path $Build $f) $stage }
foreach ($f in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'msvcp140_1.dll') { Copy-Item (Join-Path $crt.FullName $f) $stage }
Copy-Item (Join-Path $Build 'models\rife422lite_flowt_960x544.onnx') (Join-Path $stage 'models')
foreach ($f in 'LICENSE', 'NOTICE') { Copy-Item (Join-Path $repo $f) $stage }

$licences = @{
    'GPUI-LICENSE-APACHE.txt'        = Join-Path $repo 'vendor\gpui\LICENSE-APACHE'
    'Chivo-OFL.txt'                  = Join-Path $repo 'crates\app\assets\fonts\Chivo-OFL.txt'
    'ONNXRuntime-LICENSE.txt'        = Join-Path $nuget 'microsoft.ml.onnxruntime.directml\1.24.4\LICENSE'
    'ONNXRuntime-ThirdPartyNotices.txt' = Join-Path $nuget 'microsoft.ml.onnxruntime.directml\1.24.4\ThirdPartyNotices.txt'
    'DirectML-LICENSE.txt'           = Join-Path $nuget 'microsoft.ai.directml\1.15.4\LICENSE.txt'
    'DirectML-ThirdPartyNotices.txt' = Join-Path $nuget 'microsoft.ai.directml\1.15.4\ThirdPartyNotices.txt'
}
foreach ($l in $licences.GetEnumerator()) { Copy-Item $l.Value (Join-Path $stage "licenses\$($l.Key)") }

$zip = Join-Path $Out 'Nitid-win-x64.zip'
if (Test-Path $zip) { Remove-Item $zip -Force }
# bsdtar writes forward slashes in the archive, Compress-Archive on Windows PowerShell does not
& (Join-Path $env:SystemRoot 'System32\tar.exe') -a -c -f $zip -C $stage .
if ($LASTEXITCODE) { throw 'tar failed' }
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$zip.sha256", "$hash  Nitid-win-x64.zip`n")
Remove-Item $stage -Recurse -Force
Get-Item $zip | Select-Object Name, Length
