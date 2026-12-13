# Compile one per-user installer. The portable ZIP has no installer metadata.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Root,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$OutputPath
)
$ErrorActionPreference = "Stop"
if (Test-Path $OutputPath) { throw "refusing to replace $OutputPath" }
$wixBin = if ($env:WIX) {
    Join-Path $env:WIX "bin"
} else {
    (Get-Command candle.exe -ErrorAction Stop).DirectoryName
}
$staging = Join-Path ([IO.Path]::GetTempPath()) ("pica-installer-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $staging | Out-Null
try {
    $source = Join-Path $staging "Pica.wxs"
    $object = Join-Path $staging "Pica.wixobj"
    $package = Join-Path $staging "Pica.msi"
    & python -I "$PSScriptRoot/build_msi.py" $Root $Version $source
    if ($LASTEXITCODE -ne 0) { throw "MSI source generation failed" }
    & "$wixBin/candle.exe" -nologo -arch x64 -out $object $source
    if ($LASTEXITCODE -ne 0) { throw "MSI compilation failed" }
    & "$wixBin/light.exe" -nologo -ext WixUIExtension -out $package $object
    if ($LASTEXITCODE -ne 0) { throw "MSI linking failed" }
    [IO.File]::Copy($package, [IO.Path]::GetFullPath($OutputPath), $false)
} finally {
    Remove-Item -Recurse -Force $staging
}
