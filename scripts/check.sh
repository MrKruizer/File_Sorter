#!/usr/bin/env bash
# Local CI-like quality gate for Sorter (T-018), POSIX counterpart of check.ps1.
# Usage: bash scripts/check.sh [--bench]
set -euo pipefail

cd "$(dirname "$0")/.."

bench=0
for arg in "$@"; do
    case "$arg" in
        --bench) bench=1 ;;
        *) echo "unknown argument: $arg" >&2; exit 2 ;;
    esac
done

step() {
    echo "==> $1"
    shift
    "$@"
}

step "cargo fmt --all -- --check" cargo fmt --all -- --check
step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
step "cargo test --workspace" cargo test --workspace

if [ "$bench" -eq 1 ]; then
    step "sort_bench (10k files)" \
        cargo run --release -p sorter-core --example sort_bench
    step "search_bench (10k files)" \
        cargo run --release -p sorter-core --example search_bench
fi

echo "All checks passed."
