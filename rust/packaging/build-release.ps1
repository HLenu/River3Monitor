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
    [string]$Version = "3.1.0-rc.5",
    [string]$ReleaseDir = "",
    [Alias("ApprovedDocuments")][string]$NoticeDirectory = "",
    [switch]$CheckInstallerOnly
)

$ErrorActionPreference = "Stop"

$RustDir = Split-Path -Parent $PSScriptRoot
$RepoRoot = Split-Path -Parent $RustDir
if (-not $ReleaseDir) {
    $ReleaseDir = Join-Path (Join-Path $RustDir "target") "release"
} elseif (-not $SkipBuild) {
    throw "A custom binary directory requires -SkipBuild"
}
if ($CheckInstallerOnly -and -not $SkipBuild) { throw "Use -SkipBuild with -CheckInstallerOnly" }
$manifest = Get-Content -LiteralPath (Join-Path $RustDir 'Cargo.toml') -Raw
if ($manifest -notmatch '(?m)^version\s*=\s*"([^"]+)"' -or $Matches[1] -cne $Version) {
    throw 'Version must match rust/Cargo.toml'
}
if ($Version -cnotmatch '^(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$') { throw 'Invalid package version' }
$FileVersion = '{0}.{1}.{2}.{3}' -f $Matches[1],$Matches[2],$Matches[3],([int]$Matches[4])
$Extras = @('River3-Toolkit.html','Get-River3Support.ps1','START-HERE.txt')
$Documents = @('LICENSE.txt','THIRD-PARTY-NOTICES.txt')
$UserDocs = Join-Path $RepoRoot 'docs\personal'
if (-not $NoticeDirectory -and $Version -notmatch '-rc\.' -and -not $CheckInstallerOnly) {
    throw 'A final version requires approved license and notice files.'
}

if ([System.IO.Path]::IsPathRooted($OutDir)) {
    $OutPath = $OutDir
} else {
    $OutPath = Join-Path $RepoRoot $OutDir
}

$StageDir = Join-Path $OutPath "River3Monitor-v3"
$ZipPath = Join-Path $OutPath "river3-v3-windows-x86_64.zip"
$IssPath = Join-Path $PSScriptRoot "river3-v3.iss"
if (Test-Path -LiteralPath $OutPath) {
    if (-not (Test-Path -LiteralPath $OutPath -PathType Container) -or
        @(Get-ChildItem -LiteralPath $OutPath -Force).Count -ne 0) {
        throw "Choose an empty output directory. Existing builds will not be removed."
    }
}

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
$AppIcon = Join-Path $PSScriptRoot "app.ico"
$ReadmePath = Join-Path $UserDocs 'README.md'

foreach ($req in @($ConfigExample, $InstallScript, $ReadmePath)) {
    if (-not (Test-Path -LiteralPath $req)) {
        throw "Missing required packaging file: $req"
    }
}

New-Item -ItemType Directory -Path $StageDir -ErrorAction Stop | Out-Null
foreach ($extra in $Extras) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $extra) -Destination (Join-Path $StageDir $extra)
}
foreach ($doc in @('SUPPORT.txt','PRIVACY.txt')) {
    Copy-Item -LiteralPath (Join-Path $UserDocs $doc) -Destination (Join-Path $StageDir $doc)
}
if ($NoticeDirectory) {
    $fontAgreement = Join-Path $NoticeDirectory 'MiSans-License.pdf'
    if (Test-Path -LiteralPath $fontAgreement -PathType Leaf) {
        if ((Get-FileHash -LiteralPath $fontAgreement -Algorithm SHA256).Hash -ne '4A93A27CD2BD81B3B5ECFD0A853144A876FA26938A93A68443C67D74172FCB86') {
            throw 'MiSans agreement content changed'
        }
        Copy-Item -LiteralPath $fontAgreement -Destination (Join-Path $StageDir 'MiSans-License.pdf')
    }
    foreach ($doc in $Documents) {
        $file=Join-Path $NoticeDirectory $doc
        if ($Version -notmatch '-rc\.' -and ([IO.File]::ReadAllText((Resolve-Path -LiteralPath $file).Path) -match 'INTERNAL DRAFT|PREVIEW ONLY')) {
            throw 'A review draft cannot be shipped in a final version.'
        }
        if ([IO.File]::ReadAllText((Resolve-Path -LiteralPath $file).Path) -match 'PREVIEW ONLY' -and
            -not (Test-Path -LiteralPath (Join-Path $StageDir 'MiSans-License.pdf') -PathType Leaf)) {
            throw 'The preview requires the matching MiSans agreement'
        }
        Copy-Item -LiteralPath $file -Destination (Join-Path $StageDir $doc)
    }
}

foreach ($bin in $RequiredBins) {
    Copy-Item -LiteralPath (Join-Path $ReleaseDir $bin) -Destination (Join-Path $StageDir $bin) -Force
}
Copy-Item -LiteralPath $ConfigExample -Destination (Join-Path $StageDir "config.example.toml") -Force
Copy-Item -LiteralPath $InstallScript -Destination (Join-Path $StageDir "install-v3.ps1") -Force
Copy-Item -LiteralPath $ReadmePath -Destination (Join-Path $StageDir "README.md") -Force
if (Test-Path -LiteralPath $AppIcon) {
    Copy-Item -LiteralPath $AppIcon -Destination (Join-Path $StageDir "app.ico") -Force
}

if ($CheckInstallerOnly) {
    $compiler = Get-Command 'ISCC.exe' -CommandType Application -ErrorAction SilentlyContinue
    if (-not $compiler) { throw 'ISCC.exe is required on PATH for a no-output syntax check' }
    & $compiler.Source '/O-' "/DAppVersion=$Version" "/DFileVersion=$FileVersion" "/DSourceDir=$StageDir" "/DOutputDir=$OutPath" $IssPath
    if ($LASTEXITCODE -ne 0) { throw "No-output installer compilation failed" }
    return
}
Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath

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
    & $isccExe "/DAppVersion=$Version" "/DFileVersion=$FileVersion" "/DSourceDir=$StageDir" "/DOutputDir=$OutPath" $IssPath
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }
    $setupExe = Join-Path $OutPath "River3Monitor-$Version-setup.exe"
    if (-not (Test-Path -LiteralPath $setupExe -PathType Leaf)) { throw "ISCC produced no installer" }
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
