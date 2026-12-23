#requires -Version 5.1
<#
.SYNOPSIS
Builds the separate Windows 7 SP1 legacy package for Sorter (Rust 1.77.2 + Slint 1.9.2).

.DESCRIPTION
The main workspace stays untouched: this script copies tracked project inputs
into target\win7-src, patches Slint versions and directories, uses the checked-in
packaging\win7\Cargo.lock and builds with a static CRT into target\win7-target.
Artifacts go to dist\ with the -win7-x64 suffix.

Prerequisites:
  rustup toolchain install 1.77.2 --profile minimal
  Inno Setup 6 for the installer (or pass -NoInstaller / -IsccPath)

Parameters:
  -SkipBuild     reuse target\win7-target\release\sorter.exe
  -NoInstaller   build only the portable directory and zip
  -NoZip         skip the portable zip
  -IsccPath      explicit path to ISCC.exe
  -RegenerateLock  regenerate target\win7-src\Cargo.lock with MSRV-aware Cargo
                   and copy it to packaging\win7\Cargo.lock (review the diff!)
#>
param(
    [switch]$SkipBuild,
    [switch]$NoInstaller,
    [switch]$NoZip,
    [string]$IsccPath,
    [switch]$RegenerateLock
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Get-WorkspaceVersion {
    param([string]$Root)
    $text = Get-Content -LiteralPath (Join-Path $Root 'Cargo.toml') -Raw -Encoding UTF8
    $section = [regex]::Match($text, '(?ms)^\[workspace\.package\]\s*(.*?)(?=^\[|\z)').Groups[1].Value
    $match = [regex]::Match($section, '(?m)^\s*version\s*=\s*"([^"]+)"')
    if (-not $match.Success) { throw 'workspace.package.version not found in Cargo.toml' }
    return $match.Groups[1].Value
}

function Find-SevenZip {
    $cmd = Get-Command 7z.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($p in @(
        (Join-Path ${env:ProgramFiles} '7-Zip\7z.exe'),
        (Join-Path ${env:ProgramFiles(x86)} '7-Zip\7z.exe')
    )) {
        if ($p -and (Test-Path -LiteralPath $p)) { return $p }
    }
    return $null
}

function Find-Iscc {
    param([string]$Explicit)
    if ($Explicit) {
        if (Test-Path -LiteralPath $Explicit) { return (Resolve-Path -LiteralPath $Explicit).Path }
        throw "ISCC.exe not found at -IsccPath: $Explicit"
    }
    if ($env:ISCC -and (Test-Path -LiteralPath $env:ISCC)) {
        return (Resolve-Path -LiteralPath $env:ISCC).Path
    }
    $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $candidates = @()
    if ($env:LOCALAPPDATA) { $candidates += (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe') }
    if (${env:ProgramFiles(x86)}) { $candidates += (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe') }
    if ($env:ProgramFiles) { $candidates += (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe') }
    foreach ($c in $candidates) {
        if ($c -and (Test-Path -LiteralPath $c)) { return $c }
    }
    return $null
}

$version = Get-WorkspaceVersion -Root $root
$stageSrc = Join-Path $root 'target\win7-src'
$win7Target = Join-Path $root 'target\win7-target'
$lockPath = Join-Path $root 'packaging\win7\Cargo.lock'
$notices = Join-Path $root 'THIRD_PARTY_NOTICES.md'
$dist = Join-Path $root 'dist'
$stageName = "Sorter-$version-win7-x64-portable"
$stage = Join-Path $dist $stageName
$zipPath = Join-Path $dist "$stageName.zip"
$setupName = "Sorter-$version-win7-x64-setup"
$setupPath = Join-Path $dist "$setupName.exe"
$exePath = Join-Path $win7Target 'release\sorter.exe'

if (-not (Test-Path -LiteralPath $notices)) {
    throw 'THIRD_PARTY_NOTICES.md is missing; run: python scripts\gen_third_party_notices.py'
}

if (-not $SkipBuild) {
    $toolchains = (& rustup toolchain list 2>&1 | Out-String)
    if ($toolchains -notmatch '1\.77\.2') {
        throw 'Rust 1.77.2 is not installed. Run: rustup toolchain install 1.77.2 --profile minimal'
    }
    if ($RegenerateLock) {
        if (-not (Test-Path -LiteralPath $lockPath)) {
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $lockPath) | Out-Null
        }
    } elseif (-not (Test-Path -LiteralPath $lockPath)) {
        throw 'packaging\win7\Cargo.lock is missing (use -RegenerateLock once and review the result)'
    }

    if (Test-Path -LiteralPath $stageSrc) { Remove-Item -LiteralPath $stageSrc -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $stageSrc | Out-Null
    foreach ($file in @('Cargo.toml', 'LICENSE', 'THIRD_PARTY_NOTICES.md')) {
        Copy-Item -LiteralPath (Join-Path $root $file) -Destination (Join-Path $stageSrc $file)
    }
    foreach ($dir in @('crates', 'assets', 'packaging', 'scripts')) {
        Copy-Item -LiteralPath (Join-Path $root $dir) -Destination (Join-Path $stageSrc $dir) -Recurse
    }
    if (Test-Path -LiteralPath (Join-Path $root '.cargo')) {
        Copy-Item -LiteralPath (Join-Path $root '.cargo') -Destination (Join-Path $stageSrc '.cargo') -Recurse
    }

    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    $appManifestPath = Join-Path $stageSrc 'crates\sorter-app\Cargo.toml'
    $appManifest = Get-Content -LiteralPath $appManifestPath -Raw -Encoding UTF8
    $appManifest = [regex]::Replace($appManifest, 'slint = \{ version = "[^"]+"', 'slint = { version = "=1.9.2"')
    $appManifest = [regex]::Replace($appManifest, 'slint-build = "[^"]+"', 'slint-build = "=1.9.2"')
    $appManifest = [regex]::Replace($appManifest, '(?m)^rust-version = "[^"]+"', 'rust-version = "1.77"')
    if ($appManifest -notmatch 'slint = \{ version = "=1\.9\.2"' -or $appManifest -notmatch 'slint-build = "=1\.9\.2"') {
        throw 'failed to patch Slint versions in legacy sorter-app manifest'
    }
    [IO.File]::WriteAllText($appManifestPath, $appManifest, $utf8NoBom)

    $coreManifestPath = Join-Path $stageSrc 'crates\sorter-core\Cargo.toml'
    $coreManifest = Get-Content -LiteralPath $coreManifestPath -Raw -Encoding UTF8
    $coreManifest = [regex]::Replace($coreManifest, '(?m)^directories = "[^"]+"', 'directories = "=5.0.1"')
    if ($coreManifest -notmatch 'directories = "=5\.0\.1"') {
        throw 'failed to patch directories version in legacy sorter-core manifest'
    }
    [IO.File]::WriteAllText($coreManifestPath, $coreManifest, $utf8NoBom)

    if ($RegenerateLock -or -not (Test-Path -LiteralPath $lockPath)) {
        Write-Host 'Regenerating legacy Cargo.lock with MSRV-aware resolver (Rust 1.77)...'
        $oldResolver = $env:CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS
        $env:CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS = 'fallback'
        try {
            Push-Location $stageSrc
            try {
                & cargo generate-lockfile
                if ($LASTEXITCODE -ne 0) { throw "cargo generate-lockfile failed with exit code $LASTEXITCODE" }
                # Crates without rust-version metadata may still need newer
                # Cargo/rustc (edition 2024 or newer APIs). Pin the known ones
                # to versions compatible with Rust 1.77.
                $legacyPins = @(
                    @{ Name = 'clru'; Version = '0.6.2' },
                    @{ Name = 'ab_glyph'; Version = '0.2.32' },
                    @{ Name = 'linked_hash_set'; Version = '0.1.5' },
                    @{ Name = 'fontdue'; Version = '0.9.3' },
                    @{ Name = 'immutable-chunkmap'; Version = '2.0.6' }
                )
                foreach ($pin in $legacyPins) {
                    & cargo +1.77.2 update -p $pin.Name --precise $pin.Version
                    if ($LASTEXITCODE -ne 0) {
                        throw "failed to pin $($pin.Name) $($pin.Version) for the legacy lock: exit code $LASTEXITCODE"
                    }
                }
            } finally { Pop-Location }
        } finally {
            if ($null -eq $oldResolver) { Remove-Item Env:CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS -ErrorAction SilentlyContinue }
            else { $env:CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS = $oldResolver }
        }
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $lockPath) | Out-Null
        Copy-Item -LiteralPath (Join-Path $stageSrc 'Cargo.lock') -Destination $lockPath -Force
    } else {
        Copy-Item -LiteralPath $lockPath -Destination (Join-Path $stageSrc 'Cargo.lock')
    }

    Write-Host "Building Sorter $version Win7 legacy (Rust 1.77.2, Slint 1.9.2, +crt-static)..."
    $oldTargetDir = $env:CARGO_TARGET_DIR
    $oldRustflags = $env:RUSTFLAGS
    $env:CARGO_TARGET_DIR = $win7Target
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    try {
        Push-Location $stageSrc
        try {
            & cargo +1.77.2 build --release --locked -p sorter-app
            if ($LASTEXITCODE -ne 0) { throw "legacy cargo build failed with exit code $LASTEXITCODE" }
        } finally { Pop-Location }
    } finally {
        if ($null -eq $oldTargetDir) { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
        else { $env:CARGO_TARGET_DIR = $oldTargetDir }
        if ($null -eq $oldRustflags) { Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue }
        else { $env:RUSTFLAGS = $oldRustflags }
    }
}
if (-not (Test-Path -LiteralPath $exePath)) {
    throw "legacy release binary not found: $exePath (run without -SkipBuild)"
}

New-Item -ItemType Directory -Force -Path $dist | Out-Null
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item -LiteralPath $exePath -Destination (Join-Path $stage 'sorter.exe')
Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $stage 'LICENSE')
Copy-Item -LiteralPath $notices -Destination (Join-Path $stage 'THIRD_PARTY_NOTICES.md')
$template = Get-Content -LiteralPath (Join-Path $root 'packaging\windows\README-win7.txt') -Raw -Encoding UTF8
$readme = $template.Replace('@VERSION@', $version).Replace("`r`n", "`n").Replace("`n", "`r`n")
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllText((Join-Path $stage 'README.txt'), $readme, $utf8NoBom)
New-Item -ItemType File -Force -Path (Join-Path $stage 'sorter.portable') | Out-Null

$ocrSource = Join-Path $dist 'ocr'
$haveOcr = Test-Path -LiteralPath (Join-Path $ocrSource 'tesseract.exe')
if ($haveOcr) {
    $stageOcr = Join-Path $stage 'ocr'
    New-Item -ItemType Directory -Force -Path $stageOcr | Out-Null
    Copy-Item -Path (Join-Path $ocrSource '*') -Destination $stageOcr -Recurse
    Write-Host "Included OCR package: $ocrSource"
} else {
    Write-Host 'OCR package not found in dist\ocr; building Win7 package without bundled OCR (run scripts\package-ocr.ps1 to include it).'
}
Write-Host "Win7 portable directory: $stage"

$created = @()
if (-not $NoZip) {
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    $sevenZip = Find-SevenZip
    if ($sevenZip) {
        Push-Location $stage
        try {
            & $sevenZip a -tzip -mx=9 -bso0 -bsp0 $zipPath '*'
            if ($LASTEXITCODE -ne 0) { throw "7-Zip failed with exit code $LASTEXITCODE" }
        } finally { Pop-Location }
    } else {
        Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zipPath -CompressionLevel Optimal
    }
    Write-Host "Win7 portable zip: $zipPath"
    $created += $zipPath
}

if (-not $NoInstaller) {
    $iscc = Find-Iscc -Explicit $IsccPath
    if (-not $iscc) {
        throw 'ISCC.exe (Inno Setup 6) not found. Install Inno Setup 6 or pass -IsccPath; or use -NoInstaller.'
    }
    $iss = Join-Path $root 'packaging\windows\installer.iss'
    $isccArgs = @(
        "/DAppVersion=$version",
        "/DRepoRoot=$root",
        "/DSourceDir=$stage",
        "/DOutputDir=$dist",
        "/DOutputBaseName=$setupName",
        "/DMinWindowsVersion=6.1sp1",
        "/DArchMode=x64compatible",
        $iss
    )
    if ($haveOcr) { $isccArgs = @("/DHaveOcr=1") + $isccArgs }
    if (Test-Path -LiteralPath $setupPath) { Remove-Item -LiteralPath $setupPath -Force }
    & $iscc @isccArgs
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE" }
    if (-not (Test-Path -LiteralPath $setupPath)) { throw "installer was not created: $setupPath" }
    Write-Host "Win7 installer: $setupPath"
    $created += $setupPath
}

if ($created.Count -gt 0) {
    $lines = foreach ($file in $created) {
        $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $(Split-Path -Leaf $file)"
    }
    [IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS-win7.txt'), (($lines -join "`r`n") + "`r`n"), $utf8NoBom)
    Write-Host "Checksums: $(Join-Path $dist 'SHA256SUMS-win7.txt')"
    $lines | ForEach-Object { Write-Host $_ }
}
