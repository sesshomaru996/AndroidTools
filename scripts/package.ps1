#requires -Version 7.2
[CmdletBinding()]
param(
    [switch]$InstallCodex,
    [string]$OutputDirectory = 'dist/AndroidTools'
)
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
    Invoke-BoundedTool cargo @('build','--workspace','--release','--locked') 900
    Invoke-BoundedTool pwsh @('-NoProfile','-File','scrcpy/scripts/build-inspector.ps1') 180
    Invoke-BoundedTool pwsh @('-NoProfile','-File','agent/setup-native.ps1') 300
    Invoke-BoundedTool pwsh @('-NoProfile','-Command','Set-Location agent; & .\gradlew.bat :app:assembleDebug; exit $LASTEXITCODE') 900

    $zip = 'target/scrcpy.zip'
    if (!(Test-Path -LiteralPath $zip)) {
        Invoke-WebRequest 'https://github.com/Genymobile/scrcpy/releases/download/v5.1/scrcpy-win64-v5.1.zip' -OutFile $zip -TimeoutSec 120
    }
    if ((Get-FileHash -LiteralPath $zip).Hash -ne 'c605b06a5875f54dcceecc499dcee0eca0e3102ecfacf738660c12dbcbdc78d4') {
        throw 'Invalid scrcpy 5.1 archive'
    }
    Expand-Archive -LiteralPath $zip -DestinationPath target/vendor -Force

    $out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
    $tools = Join-Path $out 'tools'
    $deviceDocs = Join-Path $out 'scrcpy'
    New-Item -ItemType Directory -Force $out,$tools,$deviceDocs | Out-Null
    Copy-Item target/release/AndroidTools.exe,target/release/atools.exe,target/release/ras.exe,README.md,docs,skills -Destination $out -Recurse -Force
    Copy-Item scrcpy/README.md,scrcpy/docs,scrcpy/skills -Destination $deviceDocs -Recurse -Force
    Copy-Item target/vendor/scrcpy-win64-v5.1/* -Include *.dll,*.exe,*.png,LICENSE.txt,scrcpy-server -Destination $tools -Force
    Copy-Item scrcpy/scripts/webview.mjs,target/ras-inspector.jar -Destination $tools -Force
    Copy-Item agent/app/build/outputs/apk/debug/app-debug.apk -Destination (Join-Path $tools 'androidtools-agent.apk') -Force
    $ffmpeg = (Get-Command ffmpeg.exe -CommandType Application | Select-Object -First 1).Source
    Copy-Item -LiteralPath $ffmpeg -Destination $tools -Force
    $license = Join-Path (Split-Path (Split-Path $ffmpeg)) LICENSE
    if (!(Test-Path -LiteralPath $license)) { $license = Join-Path (Split-Path $ffmpeg) 'FFmpeg-LICENSE.txt' }
    if (Test-Path -LiteralPath $license) { Copy-Item -LiteralPath $license -Destination (Join-Path $tools 'FFmpeg-LICENSE.txt') -Force }

    $ras = Join-Path $out 'ras.exe'
    Invoke-BoundedTool (Join-Path $out 'atools.exe') @('--help') 10
    Invoke-BoundedTool $ras @('--help') 10
    Compress-Archive -LiteralPath $out -DestinationPath "$out-win64.zip" -CompressionLevel Fastest -Force
    Get-FileHash "$out-win64.zip"

    if ($InstallCodex) {
        $skills = Join-Path $HOME '.agents/skills'
        New-Item -ItemType Directory -Force $skills | Out-Null
        Copy-Item skills/android-build,scrcpy/skills/rust-android-scrcpy -Destination $skills -Recurse -Force
        Invoke-BoundedTool codex @('mcp','add','android_tools_unified','--',$ras,'mcp','--stdio') 45
    }
} finally {
    Pop-Location -StackName AndroidTools
}
