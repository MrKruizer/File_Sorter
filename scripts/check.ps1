# Local CI-like quality gate for Sorter (T-018).
#
# Runs the same checks expected from a CI pipeline on Windows:
#   cargo fmt --all -- --check
#   cargo clippy --workspace --all-targets -- -D warnings
#   cargo test --workspace
# With -Bench it also runs the 10 000-file sort planning and search/index
# benchmarks (release builds, temporary data under target/test-tmp only).
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts/check.ps1 [-Bench]

param(
    [switch]$Bench
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
    function Invoke-Checked {
        param([string]$Label, [scriptblock]$Body)
        Write-Host "==> $Label" -ForegroundColor Cyan
        & $Body
        if ($LASTEXITCODE -ne 0) {
            throw "$Label failed with exit code $LASTEXITCODE"
        }
    }

    Invoke-Checked 'cargo fmt --all -- --check' {
        cargo fmt --all -- --check
    }
    Invoke-Checked 'cargo clippy --workspace --all-targets -- -D warnings' {
        cargo clippy --workspace --all-targets -- -D warnings
    }
    Invoke-Checked 'cargo test --workspace' {
        cargo test --workspace
    }

    if ($Bench) {
        Invoke-Checked 'sort_bench (10k files)' {
            cargo run --release -p sorter-core --example sort_bench
        }
        Invoke-Checked 'search_bench (10k files)' {
            cargo run --release -p sorter-core --example search_bench
        }
    }

    Write-Host 'All checks passed.' -ForegroundColor Green
}
finally {
    Pop-Location
}
