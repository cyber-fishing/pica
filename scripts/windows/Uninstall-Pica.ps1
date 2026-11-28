# Remove only per-user entries that still point at this portable folder.
[CmdletBinding()]
param()
$ErrorActionPreference = "Stop"
$root = [IO.Path]::GetFullPath($PSScriptRoot)
$exe = Join-Path $root "pica-desktop.exe"
$progId = "HKCU:\Software\Classes\Pica.Markdown"
$commandKey = Join-Path $progId "shell\open\command"
$expected = '"' + $exe + '" "%1"'
$owned = $false
$removed = $false
if (Test-Path $commandKey) {
    $actual = (Get-Item -Path $commandKey).GetValue("")
    $owned = $actual -eq $expected
}
if ($owned) {
    $markdown = "HKCU:\Software\Classes\.md"
    if (Test-Path $markdown) {
        $item = Get-Item -Path $markdown
        if ($item.GetValue("") -eq "Pica.Markdown") {
            $previous = (Get-Item -Path $progId).GetValue("PreviousDefault")
            $hadPrevious = (Get-Item -Path $progId).GetValue("PreviousDefaultExists")
            Set-Item -Path $markdown -Value $(if ($hadPrevious -eq 1) { $previous } else { "" })
        }
    }
    $openWith = Join-Path $markdown "OpenWithProgids"
    if (Test-Path $openWith) {
        $names = (Get-Item -Path $openWith).GetValueNames()
        if ($names -contains "Pica.Markdown") {
            Remove-ItemProperty -Path $openWith -Name "Pica.Markdown"
        }
    }
    Remove-Item -Path $progId -Recurse -Force
    $removed = $true
}

$shortcutPath = Join-Path ([Environment]::GetFolderPath("Programs")) "Pica.lnk"
if (Test-Path $shortcutPath -PathType Leaf) {
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($shortcutPath)
    if ($shortcut.TargetPath -ieq $exe) {
        Remove-Item -Path $shortcutPath -Force
        $removed = $true
    }
}
if ($removed) {
    Write-Output "Removed entries owned by $root. Notes, settings and portable files were left untouched."
} else {
    Write-Output "No entries owned by $root were present. Nothing was removed."
}
