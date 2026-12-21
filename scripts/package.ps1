#requires -Version 7.2
[CmdletBinding()]
param([switch]$InstallCodex)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath (Split-Path $PSScriptRoot) -StackName AndroidTools
function Invoke-BoundedTool([string]$File, [string[]]$Arguments, [int]$Seconds) {
    $start = [Diagnostics.ProcessStartInfo]::new($File)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $PWD.Path
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    if (!$process.WaitForExit(1000 * $Seconds)) {
        $process.Kill($true)
        throw "$File exceeded ${Seconds}s"
    }
    if ($process.ExitCode) { throw "$File failed ($($process.ExitCode))" }
}
try {
    Invoke-BoundedTool cargo @('build','--release','--locked') 900
    $out = Join-Path $PWD 'dist/AndroidTools'
    New-Item -ItemType Directory -Force $out | Out-Null
    Copy-Item target/release/atools.exe,README.md,docs,skills -Destination $out -Recurse -Force
    $exe = Join-Path $out 'atools.exe'
    Invoke-BoundedTool $exe @('--help') 10
    if ($InstallCodex) {
        $skills = Join-Path $HOME '.agents/skills'
        New-Item -ItemType Directory -Force $skills | Out-Null
        Copy-Item skills/android-build -Destination $skills -Recurse -Force
        $env:ATOOLS_INSTALL_EXE = $exe
        Invoke-BoundedTool pwsh @('-NoProfile','-Command','codex mcp add android_tools -- $env:ATOOLS_INSTALL_EXE mcp --stdio; exit $LASTEXITCODE') 45
    }
} finally {
    Pop-Location -StackName AndroidTools
}
