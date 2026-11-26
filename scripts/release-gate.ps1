# SPDX-License-Identifier: Apache-2.0
# Local release gate. Long-running or optional steps degrade to documented skips.

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    Write-Output '== format =='
    cargo fmt --all --check

    Write-Output '== clippy =='
    cargo clippy --workspace --all-targets -- -D warnings

    Write-Output '== tests =='
    cargo test --workspace

    Write-Output '== docs =='
    $env:RUSTDOCFLAGS = '-D warnings'
    cargo doc --workspace --no-deps
    Remove-Item Env:RUSTDOCFLAGS

    Write-Output '== deny =='
    if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
        cargo deny check
    } else {
        Write-Output 'cargo-deny is not installed; skipped.'
    }

    Write-Output '== audit =='
    if (Get-Command cargo-audit -ErrorAction SilentlyContinue) {
        cargo audit
    } else {
        Write-Output 'cargo-audit is not installed; skipped.'
    }

    Write-Output '== benchmarks compile =='
    cargo bench --workspace --no-run

    Write-Output '== docker =='
    if (Get-Command docker -ErrorAction SilentlyContinue) {
        & "$PSScriptRoot/docker-smoke.ps1"
    } else {
        Write-Output 'Docker is not available; smoke test skipped.'
    }

    Write-Output 'Release gate completed.'
}
finally {
    Pop-Location
}
