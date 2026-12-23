# Compatibility entry point; both toolsets ship in the workspace package.
& (Join-Path $PSScriptRoot '../../scripts/package.ps1') @args
