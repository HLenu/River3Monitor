<#
.SYNOPSIS
    Stages and packages River3Monitor V3 Windows release binaries (ZIP + Inno Setup overwrite EXE + SHA256SUMS).
.DESCRIPTION
    PowerShell 5.1+ compatible release packaging script.
    Builds release binaries (unless -SkipBuild is set), stages them into
    <OutDir>/River3Monitor-v3/, reports exact binary and bundle sizes against
    the < 20 MB size gate, produces <OutDir>/river3-v3-windows-x86_64.zip,
    compiles rust/packaging/river3-v3.iss into <OutDir>/River3Monitor-<Version>-setup.exe
    when Inno Setup (ISCC.exe) is available, and writes SHA256SUMS.txt.
#>

[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$OutDir = "dist",
    [string]$Version = "3.0.1"
)

$ErrorActionPreference = "Stop"

$RustDir = Split-Path -Parent $PSScriptRoot
$RepoRoot = Split-Path -Parent $RustDir
$ReleaseDir = Join-Path (Join-Path $RustDir "target") "release"

if ([System.IO.Path]::IsPathRooted($OutDir)) {
    $OutPath = $OutDir
} else {
    $OutPath = Join-Path $RepoRoot $OutDir
}

$StageDir = Join-Path $OutPath "River3Monitor-v3"
$ZipPath = Join-Path $OutPath "river3-v3-windows-x86_64.zip"
$IssPath = Join-Path $PSScriptRoot "river3-v3.iss"

if (-not $SkipBuild) {
    Write-Host "Building River3Monitor V3 release binaries..." -ForegroundColor Cyan
    Push-Location $RustDir
    try {
        & cargo build --workspace --release --locked
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --workspace --release --locked failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$RequiredBins = @("river3d.exe", "river3-desktop.exe", "river3.exe")
foreach ($bin in $RequiredBins) {
    $binPath = Join-Path $ReleaseDir $bin
    if (-not (Test-Path -LiteralPath $binPath)) {
        throw "Missing release binary: $binPath (run without -SkipBuild or build release first)"
    }
}

$ConfigExample = Join-Path $RepoRoot "config.example.toml"
$InstallScript = Join-Path $PSScriptRoot "install-v3.ps1"
$SoakScript = Join-Path (Join-Path $RustDir "tools") "soak_sampler.ps1"
$AppIcon = Join-Path $PSScriptRoot "app.ico"
$ReadmePath = Join-Path $RepoRoot "README.md"
if (-not (Test-Path -LiteralPath $ReadmePath)) {
    $ReadmePath = Join-Path $RustDir "README.md"
}

foreach ($req in @($ConfigExample, $InstallScript, $ReadmePath)) {
    if (-not (Test-Path -LiteralPath $req)) {
        throw "Missing required packaging file: $req"
    }
}

if (Test-Path -LiteralPath $StageDir) {
    Remove-Item -LiteralPath $StageDir -Recurse -Force
}
New-Item -ItemType Directory -Path $StageDir -Force | Out-Null

foreach ($bin in $RequiredBins) {
    Copy-Item -LiteralPath (Join-Path $ReleaseDir $bin) -Destination (Join-Path $StageDir $bin) -Force
}
Copy-Item -LiteralPath $ConfigExample -Destination (Join-Path $StageDir "config.example.toml") -Force
Copy-Item -LiteralPath $InstallScript -Destination (Join-Path $StageDir "install-v3.ps1") -Force
Copy-Item -LiteralPath $ReadmePath -Destination (Join-Path $StageDir "README.md") -Force
if (Test-Path -LiteralPath $SoakScript) {
    Copy-Item -LiteralPath $SoakScript -Destination (Join-Path $StageDir "soak_sampler.ps1") -Force
}
if (Test-Path -LiteralPath $AppIcon) {
    Copy-Item -LiteralPath $AppIcon -Destination (Join-Path $StageDir "app.ico") -Force
}

if (Test-Path -LiteralPath $ZipPath) {
    Remove-Item -LiteralPath $ZipPath -Force
}
Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -Force

function Format-SizeLine([string]$Label, [long]$Bytes) {
    $mb = [Math]::Round($Bytes / 1MB, 3)
    return ("{0,-24} {1,12:N0} bytes  ({2,6:N3} MB)" -f $Label, $Bytes, $mb)
}

Write-Host ""
Write-Host "=== River3Monitor V3 Release Size Report (v$Version) ===" -ForegroundColor Cyan
$reportLines = @()
foreach ($bin in $RequiredBins) {
    $len = (Get-Item -LiteralPath (Join-Path $StageDir $bin)).Length
    $line = Format-SizeLine $bin $len
    Write-Host $line
    $reportLines += $line
}

$uncompressedBytes = 0L
Get-ChildItem -LiteralPath $StageDir -File -Recurse | ForEach-Object {
    $uncompressedBytes += $_.Length
}
$zipBytes = (Get-Item -LiteralPath $ZipPath).Length

$uncompressedLine = Format-SizeLine "Staged total (raw)" $uncompressedBytes
$zipLine = Format-SizeLine "Release ZIP" $zipBytes
Write-Host $uncompressedLine
Write-Host $zipLine

$gateLimitBytes = 20L * 1024L * 1024L
if ($uncompressedBytes -lt $gateLimitBytes) {
    $gateStatus = "PASS"
    $gateColor = "Green"
} else {
    $gateStatus = "WARN"
    $gateColor = "Yellow"
}
$gateMsg = "Size gate (< 20 MB raw): $gateStatus ($([Math]::Round($uncompressedBytes / 1MB, 2)) MB raw, $([Math]::Round($zipBytes / 1MB, 2)) MB zip)"
Write-Host $gateMsg -ForegroundColor $gateColor
Write-Host "Staged dir : $StageDir"
Write-Host "ZIP archive: $ZipPath"

if ($env:GITHUB_STEP_SUMMARY) {
    $summary = @(
        "### River3Monitor V3 Windows Release Bundle (v$Version)",
        "",
        '```text'
    ) + $reportLines + @(
        $uncompressedLine,
        $zipLine,
        $gateMsg,
        '```',
        ""
    )
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value ($summary -join "`n") -Encoding UTF8
}

$isccExe = $null
$isccCmd = Get-Command "iscc.exe" -ErrorAction SilentlyContinue
if ($isccCmd) {
    $isccExe = $isccCmd.Source
} else {
    $isccCandidates = @(
        (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"),
        (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe"),
        (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe")
    )
    foreach ($cand in $isccCandidates) {
        if ($cand -and (Test-Path -LiteralPath $cand)) {
            $isccExe = $cand
            break
        }
    }
}

$artifacts = @($ZipPath)
if ($isccExe -and (Test-Path -LiteralPath $IssPath)) {
    Write-Host ""
    Write-Host "Compiling Inno Setup installer with $isccExe..." -ForegroundColor Cyan
    & $isccExe "/DAppVersion=$Version" "/DSourceDir=$StageDir" "/DOutputDir=$OutPath" $IssPath
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }
    $setupExe = Join-Path $OutPath "River3Monitor-$Version-setup.exe"
    if (Test-Path -LiteralPath $setupExe) {
        $setupBytes = (Get-Item -LiteralPath $setupExe).Length
        Write-Host (Format-SizeLine "Installer EXE" $setupBytes) -ForegroundColor Green
        $artifacts += $setupExe
    }
} else {
    Write-Host "Inno Setup (ISCC.exe) not found; skipping setup EXE compilation." -ForegroundColor DarkGray
}

$shaPath = Join-Path $OutPath "SHA256SUMS.txt"
$shaLines = @()
foreach ($art in $artifacts) {
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $art).Hash.ToLowerInvariant()
    $name = Split-Path -Leaf $art
    $shaLines += "$hash  $name"
}
Set-Content -Path $shaPath -Value $shaLines -Encoding UTF8
Write-Host "Checksums  : $shaPath"
