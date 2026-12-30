#Requires -Version 5.1
<#
.SYNOPSIS
    QuickLaunch local gate: repo-kit checks + Rust tests + release build.
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root

function Invoke-GateStep {
    param([string]$Name, [scriptblock]$Action)
    Write-Host ""
    Write-Host "== $Name =="
    & $Action
    if ($LASTEXITCODE -ne 0) {
        throw "LOCAL GATE FAILED: $Name (exit $LASTEXITCODE)"
    }
}

Invoke-GateStep 'repo-kit check' { python tools/repo-kit/check_repo.py --root . }
Invoke-GateStep 'repo-kit generate check' { python tools/repo-kit/generate.py --root . --check }
Invoke-GateStep 'repo-kit lock check' { pwsh -NoProfile -ExecutionPolicy Bypass -File tools/update-repo-kit.ps1 -Check }
Invoke-GateStep 'cargo test --release' { cargo test --release }
Invoke-GateStep 'cargo build --release' { cargo build --release }

Write-Host ""
Write-Host "LOCAL GATE: PASS"