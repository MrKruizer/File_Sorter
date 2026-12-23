#requires -Version 5.1
<#
.SYNOPSIS
Builds Windows release artifacts for Sorter: portable directory + zip and Inno Setup installer.

.DESCRIPTION
Run from any directory:
  powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
Optional parameters:
  -SkipBuild        reuse target\release\sorter.exe
  -NoInstaller      build only the portable directory and zip
  -NoZip            skip the portable zip
  -IsccPath <path>  explicit path to ISCC.exe (Inno Setup 6)

If dist\ocr\tesseract.exe exists (built by scripts\package-ocr.ps1), the whole
OCR package is included in the portable zip as ocr\ and the installer gets an
optional OCR component (selected by default in the full setup type).

The script writes only to dist\ (ignored by git). It does not touch PATH,
autostart registry entries or user data.
#>
param(
    [switch]$SkipBuild,
    [switch]$NoInstaller,
    [switch]$NoZip,
    [string]$IsccPath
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
$dist = Join-Path $root 'dist'
$stageName = "Sorter-$version-windows-x64-portable"
$stage = Join-Path $dist $stageName
$zipPath = Join-Path $dist "$stageName.zip"
$setupName = "Sorter-$version-windows-x64-setup"
$setupPath = Join-Path $dist "$setupName.exe"
$exePath = Join-Path $root 'target\release\sorter.exe'

$notices = Join-Path $root 'THIRD_PARTY_NOTICES.md'
if (-not (Test-Path -LiteralPath $notices)) {
    throw 'THIRD_PARTY_NOTICES.md is missing; run: python scripts\gen_third_party_notices.py'
}

if (-not $SkipBuild) {
    Write-Host "Building sorter-app release ($version, static CRT)..."
    $oldRustflags = $env:RUSTFLAGS
    $staticFlag = '-C target-feature=+crt-static'
    if ($oldRustflags) { $env:RUSTFLAGS = "$oldRustflags $staticFlag" } else { $env:RUSTFLAGS = $staticFlag }
    try {
        & cargo build --release --locked -p sorter-app
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    } finally {
        if ($null -eq $oldRustflags) { Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue }
        else { $env:RUSTFLAGS = $oldRustflags }
    }
}
if (-not (Test-Path -LiteralPath $exePath)) {
    throw "release binary not found: $exePath (run without -SkipBuild)"
}

New-Item -ItemType Directory -Force -Path $dist | Out-Null
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stage | Out-Null

Copy-Item -LiteralPath $exePath -Destination (Join-Path $stage 'sorter.exe')
Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $stage 'LICENSE')
Copy-Item -LiteralPath $notices -Destination (Join-Path $stage 'THIRD_PARTY_NOTICES.md')

$template = Get-Content -LiteralPath (Join-Path $root 'packaging\windows\README.txt') -Raw -Encoding UTF8
$readme = $template.Replace('@VERSION@', $version).Replace("`r`n", "`n").Replace("`n", "`r`n")
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllText((Join-Path $stage 'README.txt'), $readme, $utf8NoBom)
# The empty marker enables portable mode (<exe_dir>\sorter-data) without the --portable flag.
New-Item -ItemType File -Force -Path (Join-Path $stage 'sorter.portable') | Out-Null

$ocrSource = Join-Path $dist 'ocr'
$haveOcr = Test-Path -LiteralPath (Join-Path $ocrSource 'tesseract.exe')
if ($haveOcr) {
    $stageOcr = Join-Path $stage 'ocr'
    New-Item -ItemType Directory -Force -Path $stageOcr | Out-Null
    Copy-Item -Path (Join-Path $ocrSource '*') -Destination $stageOcr -Recurse
    Write-Host "Included OCR package: $ocrSource"
} else {
    Write-Host 'OCR package not found in dist\ocr; building without bundled OCR (run scripts\package-ocr.ps1 to include it).'
}

Write-Host "Portable directory: $stage"
$created = @()

if (-not $NoZip) {
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    $sevenZip = Find-SevenZip
    if ($sevenZip) {
        Push-Location $stage
        try {
            & $sevenZip a -tzip -mx=9 -bso0 -bsp0 $zipPath '*'
            if ($LASTEXITCODE -ne 0) { throw "7-Zip failed with exit code $LASTEXITCODE" }
        } finally {
            Pop-Location
        }
    } else {
        Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zipPath -CompressionLevel Optimal
    }
    Write-Host "Portable zip: $zipPath"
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
        "/DMinWindowsVersion=10.0",
        "/DArchMode=x64compatible",
        $iss
    )
    if ($haveOcr) { $isccArgs = @("/DHaveOcr=1") + $isccArgs }
    if (Test-Path -LiteralPath $setupPath) { Remove-Item -LiteralPath $setupPath -Force }
    & $iscc @isccArgs
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE" }
    if (-not (Test-Path -LiteralPath $setupPath)) { throw "installer was not created: $setupPath" }
    Write-Host "Installer: $setupPath"
    $created += $setupPath
}

if ($created.Count -gt 0) {
    $lines = foreach ($file in $created) {
        $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $(Split-Path -Leaf $file)"
    }
    [IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS.txt'), (($lines -join "`r`n") + "`r`n"), $utf8NoBom)
    Write-Host "Checksums: $(Join-Path $dist 'SHA256SUMS.txt')"
    $lines | ForEach-Object { Write-Host $_ }
}
