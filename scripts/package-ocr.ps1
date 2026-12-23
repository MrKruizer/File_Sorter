#requires -Version 5.1
<#
.SYNOPSIS
Builds the optional portable OCR package for Sorter (Tesseract 5.4.0, rus+eng).

.DESCRIPTION
Copies the pinned minimal Tesseract x64 runtime (tesseract.exe + recursive DLL
dependencies + tessdata_fast eng/rus) from a local Tesseract installation into
dist\ocr, strips PE debug sections with GNU strip --strip-debug, copies the
curated license texts/notices, generates manifest.json with SHA-256 hashes and
creates dist\Sorter-OCR-5.4.0-windows-x64.zip with a top-level ocr\ folder.

The script writes only to dist\ and never modifies the Tesseract installation,
PATH, registry or user data.

Parameters:
  -TesseractDir <path>  source Tesseract-OCR folder (default: TESSERACT_DIR,
                        C:\Program Files\Tesseract-OCR, or tesseract.exe in PATH)
  -StripPath <path>     GNU strip.exe (default: STRIP, strip.exe in PATH)
  -SkipZip              build dist\ocr and manifest only

Source files are verified against packaging\ocr\source.sha256; the pinned
Tesseract version is 5.4.0.20240606 (UB Mannheim build).
#>
param(
    [string]$TesseractDir = '',
    [string]$StripPath = '',
    [switch]$SkipZip
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Get-Sha256 {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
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

if (-not $TesseractDir) {
    if ($env:TESSERACT_DIR) {
        $TesseractDir = $env:TESSERACT_DIR
    } elseif (Test-Path -LiteralPath 'C:\Program Files\Tesseract-OCR\tesseract.exe') {
        $TesseractDir = 'C:\Program Files\Tesseract-OCR'
    } else {
        $cmd = Get-Command tesseract.exe -ErrorAction SilentlyContinue
        if ($cmd) { $TesseractDir = Split-Path -Parent $cmd.Source }
    }
}
if (-not $TesseractDir -or -not (Test-Path -LiteralPath (Join-Path $TesseractDir 'tesseract.exe'))) {
    throw 'Tesseract installation not found. Pass -TesseractDir or set TESSERACT_DIR.'
}
$TesseractDir = (Resolve-Path -LiteralPath $TesseractDir).Path
Write-Host "Tesseract source directory: $TesseractDir"

if (-not $StripPath) {
    if ($env:STRIP) { $StripPath = $env:STRIP }
    else {
        $cmd = Get-Command strip.exe -ErrorAction SilentlyContinue
        if ($cmd) { $StripPath = $cmd.Source }
    }
}
if (-not $StripPath -or -not (Test-Path -LiteralPath $StripPath)) {
    throw 'GNU strip.exe not found. Pass -StripPath or set STRIP.'
}
$StripPath = (Resolve-Path -LiteralPath $StripPath).Path
$stripVersion = ((& $StripPath --version 2>&1 | Select-Object -First 1) -join '').Trim()
if ($LASTEXITCODE -ne 0 -or $stripVersion -notmatch 'GNU strip') {
    throw "unexpected strip tool at ${StripPath}: $stripVersion"
}
Write-Host "Strip tool: $StripPath ($stripVersion)"

$sourceHashFile = Join-Path $root 'packaging\ocr\source.sha256'
$noticeFile = Join-Path $root 'packaging\ocr\NOTICE.txt'
$readmeFile = Join-Path $root 'packaging\ocr\README.txt'
$licensesDir = Join-Path $root 'packaging\ocr\licenses'
foreach ($required in @($sourceHashFile, $noticeFile, $readmeFile, $licensesDir)) {
    if (-not (Test-Path -LiteralPath $required)) { throw "missing packaging input: $required" }
}

# Verify the pinned source Tesseract build before copying anything.
$entries = @()
foreach ($line in (Get-Content -LiteralPath $sourceHashFile -Encoding UTF8)) {
    if ($line.Trim() -eq '') { continue }
    if ($line -notmatch '^([0-9a-f]{64})  (.+)$') { throw "bad source.sha256 line: $line" }
    $expected = $Matches[1]
    $rel = $Matches[2].Replace('/', '\')
    $src = Join-Path $TesseractDir $rel
    if (-not (Test-Path -LiteralPath $src)) { throw "pinned Tesseract source file is missing: $src" }
    $actual = Get-Sha256 -Path $src
    if ($actual -ne $expected) {
        throw "Tesseract source file differs from pinned hash: $rel (expected $expected, got $actual). Install pinned Tesseract 5.4.0.20240606."
    }
    $entries += [pscustomobject]@{ Relative = $Matches[2]; Source = $src; IsPe = ($rel -match '\.(exe|dll)$') }
}
Write-Host "Verified $($entries.Count) pinned source files"

$versionLine = ((& (Join-Path $TesseractDir 'tesseract.exe') --version 2>&1 | Select-Object -First 1) -join '').Trim()
if ($LASTEXITCODE -ne 0 -or $versionLine -notmatch '^tesseract v5\.4\.0\.20240606') {
    throw "unexpected Tesseract version: $versionLine (expected tesseract v5.4.0.20240606)"
}
Write-Host "Version: $versionLine"

$dist = Join-Path $root 'dist'
$stage = Join-Path $dist 'ocr'
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stage | Out-Null

$peFiles = @()
foreach ($entry in $entries) {
    $dest = Join-Path $stage $entry.Relative
    $destDir = Split-Path -Parent $dest
    if (-not (Test-Path -LiteralPath $destDir)) {
        New-Item -ItemType Directory -Force -Path $destDir | Out-Null
    }
    Copy-Item -LiteralPath $entry.Source -Destination $dest
    if ($entry.IsPe) {
        & $StripPath --strip-debug $dest
        if ($LASTEXITCODE -ne 0) { throw "strip failed for $($entry.Relative): exit code $LASTEXITCODE" }
        $peFiles += $entry.Relative
    }
}
Write-Host "Copied and stripped $($peFiles.Count) PE files"

Copy-Item -LiteralPath $noticeFile -Destination (Join-Path $stage 'NOTICE.txt')
Copy-Item -LiteralPath $readmeFile -Destination (Join-Path $stage 'README.txt')
$stageLicenses = Join-Path $stage 'licenses'
New-Item -ItemType Directory -Force -Path $stageLicenses | Out-Null
Copy-Item -Path (Join-Path $licensesDir '*') -Destination $stageLicenses

# Build a deterministic manifest of all package files (except the manifest itself).
$fileEntries = @()
$stageFull = (Resolve-Path -LiteralPath $stage).Path.TrimEnd('\')
foreach ($file in (Get-ChildItem -LiteralPath $stage -Recurse -File | Sort-Object FullName)) {
    if ($file.Name -eq 'manifest.json' -and $file.DirectoryName -eq $stageFull) { continue }
    $relative = $file.FullName.Substring($stageFull.Length + 1).Replace('\', '/')
    $fileEntries += [ordered]@{
        path = $relative
        size = [int64]$file.Length
        sha256 = Get-Sha256 -Path $file.FullName
    }
}
$manifest = [ordered]@{
    package = 'sorter-ocr-windows-x64'
    package_version = '5.4.0.20240606'
    tesseract_version = $versionLine
    leptonica_version = '1.84.1'
    languages = @('eng', 'rus')
    modifications = 'PE debug sections removed with GNU strip --strip-debug; no executable code changed'
    strip_version = $stripVersion
    files = $fileEntries
}
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$manifestPath = Join-Path $stage 'manifest.json'
[IO.File]::WriteAllText($manifestPath, (($manifest | ConvertTo-Json -Depth 6) + "`n"), $utf8NoBom)
Write-Host "Manifest: $manifestPath ($($fileEntries.Count) files)"

# Self-test the standalone package with a minimal PATH so it cannot pick up
# system Tesseract or its tessdata.
$testImage = Join-Path $root 'crates\sorter-core\src\search\testdata\ocr-sample.png'
$oldPath = $env:PATH
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
try {
    $testVersion = ((& (Join-Path $stage 'tesseract.exe') --version 2>&1 | Select-Object -First 1) -join '').Trim()
    if ($LASTEXITCODE -ne 0 -or $testVersion -ne $versionLine) { throw "packaged tesseract --version failed: $testVersion" }
    $langsOutput = (& (Join-Path $stage 'tesseract.exe') --list-langs 2>&1) -join "`n"
    if ($LASTEXITCODE -ne 0) { throw 'packaged tesseract --list-langs failed' }
    foreach ($lang in @('eng', 'rus')) {
        if ($langsOutput -notmatch "(?m)^$lang\r?$") { throw "packaged tesseract is missing language $lang" }
    }
    if ($langsOutput -match '(?m)^osd\r?$') { throw 'packaged tesseract unexpectedly contains osd' }
    $ocrOutput = (& (Join-Path $stage 'tesseract.exe') $testImage stdout -l rus+eng --psm 3 2>$null) -join "`n"
    if ($LASTEXITCODE -ne 0) { throw 'packaged tesseract OCR smoke test failed' }
    if ($ocrOutput -notmatch 'SORTER' -or $ocrOutput -notmatch '42') {
        throw "packaged tesseract OCR output mismatch: $ocrOutput"
    }
} finally {
    $env:PATH = $oldPath
}
Write-Host 'Standalone package self-test OK (version, languages eng/rus, OCR sample "SORTER ... 42")'

$created = @()
$zipPath = Join-Path $dist 'Sorter-OCR-5.4.0-windows-x64.zip'
if (-not $SkipZip) {
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    $sevenZip = Find-SevenZip
    if ($sevenZip) {
        Push-Location $dist
        try {
            & $sevenZip a -tzip -mx=9 -bso0 -bsp0 $zipPath 'ocr'
            if ($LASTEXITCODE -ne 0) { throw "7-Zip failed with exit code $LASTEXITCODE" }
        } finally { Pop-Location }
    } else {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::CreateFromDirectory(
            $stage,
            $zipPath,
            [IO.Compression.CompressionLevel]::Optimal,
            $true
        )
    }
    Write-Host "OCR zip: $zipPath"
    $created += $zipPath
}

$checksumLines = @()
if (-not $SkipZip) {
    $checksumLines += "$(Get-Sha256 -Path $zipPath)  $(Split-Path -Leaf $zipPath)"
}
$checksumLines += "$(Get-Sha256 -Path $manifestPath)  ocr/manifest.json"
[IO.File]::WriteAllText(
    (Join-Path $dist 'SHA256SUMS-ocr.txt'),
    (($checksumLines -join "`r`n") + "`r`n"),
    $utf8NoBom
)
$packBytes = (Get-ChildItem -LiteralPath $stage -Recurse -File | Measure-Object -Property Length -Sum).Sum
Write-Host "OCR package directory: $stage ($packBytes bytes)"
Write-Host "Checksums: $(Join-Path $dist 'SHA256SUMS-ocr.txt')"
$checksumLines | ForEach-Object { Write-Host $_ }
