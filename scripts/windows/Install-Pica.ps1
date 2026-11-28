# Opt-in per-user Start Menu and Markdown Open With entries for this portable folder.
[CmdletBinding()]
param([switch]$SetDefault)
$ErrorActionPreference = "Stop"
$root = [IO.Path]::GetFullPath($PSScriptRoot)
$exe = Join-Path $root "pica-desktop.exe"
$icon = Join-Path $root "pica.ico"
if (-not (Test-Path $exe -PathType Leaf)) { throw "pica-desktop.exe is missing beside this script" }
if (-not (Test-Path $icon -PathType Leaf)) { throw "pica.ico is missing beside this script" }

$progId = "HKCU:\Software\Classes\Pica.Markdown"
$commandKey = Join-Path $progId "shell\open\command"
New-Item -Path $commandKey -Force | Out-Null
Set-Item -Path $progId -Value "Pica Markdown document"
New-Item -Path (Join-Path $progId "DefaultIcon") -Force | Out-Null
Set-Item -Path (Join-Path $progId "DefaultIcon") -Value "$icon,0"
$openCommand = '"' + $exe + '" "%1"'
Set-Item -Path $commandKey -Value $openCommand
New-ItemProperty -Path $progId -Name "InstallPath" -PropertyType String -Value $root -Force | Out-Null

$markdown = "HKCU:\Software\Classes\.md"
$openWith = Join-Path $markdown "OpenWithProgids"
New-Item -Path $openWith -Force | Out-Null
New-ItemProperty -Path $openWith -Name "Pica.Markdown" -PropertyType String -Value "" -Force | Out-Null
if ($SetDefault) {
    $current = (Get-Item -Path $markdown).GetValue("")
    if ($current -ne "Pica.Markdown") {
        $exists = if ($null -eq $current) { 0 } else { 1 }
        $previous = if ($null -eq $current) { "" } else { [string]$current }
        New-ItemProperty -Path $progId -Name "PreviousDefaultExists" -PropertyType DWord -Value $exists -Force | Out-Null
        New-ItemProperty -Path $progId -Name "PreviousDefault" -PropertyType String -Value $previous -Force | Out-Null
    }
    Set-Item -Path $markdown -Value "Pica.Markdown"
}

$programs = [Environment]::GetFolderPath("Programs")
$shortcutPath = Join-Path $programs "Pica.lnk"
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($shortcutPath)
$shortcut.TargetPath = $exe
$shortcut.WorkingDirectory = $root
$shortcut.IconLocation = "$exe,0"
$shortcut.Description = "Pica Markdown notes workbench"
$shortcut.Save()
Write-Output "Created per-user Pica entries for $root. Notes and system-wide associations were not changed."
