# GitHub Windows runner only. Exercise a real major upgrade of a small prior
# installation, then verify the new payload and uninstall it.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Msi, [Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = "Stop"
if ($env:GITHUB_ACTIONS -ne "true" -or $env:PICA_RUNNER_ENVIRONMENT -ne "github-hosted") {
    throw "Installer smoke tests require an isolated hosted runner"
}
$work = Join-Path $env:RUNNER_TEMP "pica-msi-test"
$root = Join-Path $env:LOCALAPPDATA "Programs\Pica"
$shortcut = Join-Path ([Environment]::GetFolderPath("Programs")) "Pica.lnk"
$progId = "HKCU:\Software\Classes\Pica.Installed.Markdown"
if ((Test-Path $root) -or (Test-Path $shortcut) -or (Test-Path $progId)) {
    throw "unexpected existing install"
}
New-Item -ItemType Directory -Path $work | Out-Null

function Invoke-PicaInstaller([string]$Package, [string]$Action, [string]$LogName) {
    $log = Join-Path $work "$LogName.log"
    $arguments = @($Action, ('"' + $Package + '"'), "/qn", "/norestart", "/l*v", ('"' + $log + '"'))
    $result = Start-Process msiexec.exe -ArgumentList $arguments -Wait -PassThru
    if ($result.ExitCode -ne 0) {
        if (Test-Path $log) {
            Select-String -Path $log -Pattern 'Return value 3' -Context 8,2 | Out-Host
        }
        throw "Windows Installer $LogName failed with $($result.ExitCode)"
    }
}

$fixture = Join-Path $work "old"
$old = Join-Path $work "old.msi"
New-Item -ItemType Directory -Path "$fixture/export-runtime" -Force | Out-Null
Copy-Item "docs/assets/pica.ico" $fixture
Copy-Item "LICENSE" $fixture
foreach ($name in @("pica.exe", "pica-desktop.exe", "export-runtime/runtime.toml", "old-only.txt")) {
    Set-Content "$fixture/$name" -Value "prior installation"
}
& "$PSScriptRoot/New-PicaMsi.ps1" -Root $fixture -Version "0.0.1" -OutputPath $old
Invoke-PicaInstaller $old "/i" "install"
if (-not (Test-Path "$root/old-only.txt")) { throw "fixture missing" }
Set-Content "$root/keep.md" -Value "untouched"
Invoke-PicaInstaller $Msi "/i" "upgrade"
if (Test-Path "$root/old-only.txt") { throw "obsolete payload survived the upgrade" }
foreach ($item in @($shortcut, $progId, "$root/keep.md", "$root/pica-installed", "$root/export-runtime/bin/pandoc.exe")) {
    if (-not (Test-Path $item)) { throw "upgrade lost $item" }
}
if ((& "$root/pica.exe" --version) -ne "pica $Version") { throw "incorrect upgraded CLI" }
if ((& "$root/pica-desktop.exe" --version) -ne "pica-desktop $Version") { throw "incorrect upgraded desktop" }
Invoke-PicaInstaller $Msi "/x" "uninstall"
foreach ($item in @($shortcut, $progId, "$root/pica.exe", "$root/pica-desktop.exe", "$root/pica-installed")) {
    if (Test-Path $item) { throw "uninstall left $item" }
}
if ((Get-Content "$root/keep.md") -ne "untouched") { throw "uninstall modified a note" }
Write-Output "MSI install, upgrade and uninstall verified"
