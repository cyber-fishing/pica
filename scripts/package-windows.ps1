# Build a Windows portable ZIP and, with -Installer, a per-user MSI using WiX 3.
# Signing is opt-in through PICA_WINDOWS_CERTIFICATE_SHA1 and a signtool on PATH.
[CmdletBinding()]
param([switch]$Installer)
$ErrorActionPreference = "Stop"
if ($env:OS -ne "Windows_NT") { throw "package-windows.ps1 only runs on Windows" }
Set-Location (Join-Path $PSScriptRoot "..")

function Invoke-Native([string]$File, [string[]]$Arguments) {
    & $File @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$File exited with $LASTEXITCODE" }
}

$packageId = (cargo pkgid --package pica-desktop)
if ($LASTEXITCODE -ne 0) { throw "cargo pkgid failed" }
if ($packageId -notmatch "[#@]([^#@]+)$") { throw "cannot read pica-desktop version" }
$version = $Matches[1]
$arch = switch ($env:PROCESSOR_ARCHITECTURE) {
    "AMD64" { "x86_64" }
    default { throw "unsupported architecture $env:PROCESSOR_ARCHITECTURE" }
}
$target = "$arch-pc-windows-msvc"
$package = "Pica-$version-windows-$arch"
$dist = Join-Path (Get-Location) "dist"
$archive = Join-Path $dist "$package.zip"
if ((Test-Path $archive) -or (Test-Path "$archive.sha256")) {
    throw "refusing to replace $archive or its checksum"
}
$msi = Join-Path $dist "$package.msi"
if ($Installer -and ((Test-Path $msi) -or (Test-Path "$msi.sha256"))) {
    throw "refusing to replace $msi or its checksum"
}
Invoke-Native cargo @("build", "--locked", "--release", "--package", "pica-desktop")

New-Item -ItemType Directory -Path $dist -Force | Out-Null
$staging = Join-Path $dist (".package-windows-" + [Guid]::NewGuid().ToString("N"))
$root = Join-Path $staging $package
try {
    New-Item -ItemType Directory -Path $root -Force | Out-Null
    Copy-Item "target/release/pica-desktop.exe" $root
    Copy-Item "target/release/pica-cli-shim.exe" (Join-Path $root "pica.exe")
    Copy-Item "LICENSE" $root
    Copy-Item "docs/assets/pica.ico" (Join-Path $root "pica.ico")
    Copy-Item "docs/desktop-release.zh-CN.md" (Join-Path $root "RELEASE.md")
    Copy-Item "scripts/windows/Install-Pica.ps1" $root
    Copy-Item "scripts/windows/Uninstall-Pica.ps1" $root
    Invoke-Native python @("-I", "scripts/fetch-export-runtime.py", $target, (Join-Path $root "export-runtime"))

    if ($env:PICA_WINDOWS_CERTIFICATE_SHA1) {
        $signtool = Get-Command signtool.exe -ErrorAction Stop
        $executables = @((Join-Path $root "pica-desktop.exe"), (Join-Path $root "pica.exe"))
        Invoke-Native $signtool.Source (@("sign", "/fd", "SHA256", "/td", "SHA256", "/tr", "https://timestamp.digicert.com", "/sha1", $env:PICA_WINDOWS_CERTIFICATE_SHA1) + $executables)
    }
    Invoke-Native python @("-I", "scripts/release_artifact.py", "archive", $root, $archive)
    Invoke-Native python @("-I", "scripts/release_artifact.py", "checksum", $archive)
    Write-Output $archive
    Write-Output "$archive.sha256"
    if ($Installer) {
        & "$PSScriptRoot/windows/New-PicaMsi.ps1" -Root $root -Version $version -OutputPath $msi
        if ($env:PICA_WINDOWS_CERTIFICATE_SHA1) {
            Invoke-Native $signtool.Source @("sign", "/fd", "SHA256", "/td", "SHA256", "/tr", "https://timestamp.digicert.com", "/sha1", $env:PICA_WINDOWS_CERTIFICATE_SHA1, $msi)
        }
        Invoke-Native python @("-I", "scripts/release_artifact.py", "checksum", $msi)
        Write-Output $msi
        Write-Output "$msi.sha256"
    }
} finally {
    if (Test-Path $staging) { Remove-Item $staging -Recurse -Force }
}
