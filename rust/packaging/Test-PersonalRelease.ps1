# Offline release gate. Reads bytes and signature metadata only. No setup, signing, upload or publication.
[CmdletBinding()]
param(
    [string]$OutDir = 'dist',
    [string]$ReviewFile = (Join-Path $PSScriptRoot 'commercial-review.json'),
    [string]$SourceCommit = '',
    [string]$SignerCertificateSha256 = ''
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$RequiredNames = @(
    'river3d.exe','river3.exe','river3-desktop.exe','config.example.toml',
    'River3-Toolkit.html','Get-River3Support.ps1','install-v3.ps1','START-HERE.txt',
    'README.md','app.ico','LICENSE.txt','THIRD-PARTY-NOTICES.txt','SUPPORT.txt','PRIVACY.txt'
)
$OptionalNames = @('MiSans-License.pdf')
$Reviews = @(
    'alert360','cleanInstall','upgradeAndRollback','uninstall','bleWindows','supportPrivacy',
    'freeAccessAndRedownload','rightsAndNotices','artifactInspection','supportTerms'
)

function Get-River3StreamHash([IO.Stream]$Stream) {
    $hash = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($hash.ComputeHash($Stream)).Replace('-','').ToLowerInvariant() }
    finally { $hash.Dispose() }
}
function Get-River3ArtifactHash([string]$Path) {
    $stream=[IO.File]::OpenRead($Path)
    try { return Get-River3StreamHash $stream } finally { $stream.Dispose() }
}
function Test-River3PlainFile([string]$Path) {
    if (-not [IO.File]::Exists($Path)) { return $false }
    $i=Get-Item -LiteralPath $Path -Force
    return ($i.Length -gt 0 -and $i.Length -le 128MB -and -not ($i.Attributes -band [IO.FileAttributes]::ReparsePoint))
}
function Get-River3ReviewFailures($Review,[string]$Version,[string]$Commit,[string]$ZipHash,[string]$SetupHash) {
    if ($Review.schema -cne 'river3.release-review.v1' -or $Review.decision -cne 'approved') { 'REVIEW_PENDING' }
    if ($Version -cnotmatch '^\d+\.\d+\.\d+$' -or $Review.version -cne $Version) { 'NOT_FINAL_VERSION' }
    if ($Commit -cnotmatch '^[a-f0-9]{40}$' -or $Review.sourceCommit -cne $Commit) { 'SOURCE_NOT_BOUND' }
    if ($ZipHash -cnotmatch '^[a-f0-9]{64}$' -or $Review.zipSha256 -cne $ZipHash) { 'ZIP_NOT_BOUND' }
    if ($SetupHash -cnotmatch '^[a-f0-9]{64}$' -or $Review.installerSha256 -cne $SetupHash) { 'SETUP_NOT_BOUND' }
    foreach ($id in $Reviews) {
        $item=$Review.checks.$id
        if ($item.result -cne 'pass' -or $item.reference -isnot [string] -or
            $item.reference -cnotmatch '^[a-zA-Z0-9][a-zA-Z0-9_./#-]{4,159}$' -or
            $item.reference -match 'pending|todo|placeholder|example|unchecked|unknown') { 'REVIEW_'+$id }
    }
}
function Get-River3SignatureFailures([string]$Path,[string]$Fingerprint) {
    if ($Fingerprint -notmatch '^[0-9a-fA-F]{64}$') { 'SIGNER_PIN_MISSING'; return }
    try {
        $sig=Get-AuthenticodeSignature -LiteralPath $Path -ErrorAction Stop
        if ($sig.Status.ToString() -ne 'Valid' -or -not $sig.SignerCertificate -or -not $sig.TimeStamperCertificate -or
            $sig.SignatureType.ToString() -ne 'Authenticode') { 'SIGNATURE_INVALID'; return }
        $cert=[IO.MemoryStream]::new($sig.SignerCertificate.RawData)
        try { if ((Get-River3StreamHash $cert) -ne $Fingerprint) { 'SIGNER_MISMATCH' } }
        finally { $cert.Dispose() }
    } catch { 'SIGNATURE_UNAVAILABLE' }
}
function Get-River3PayloadFailures([string]$Stage,[string]$Archive) {
    if (-not [IO.Directory]::Exists($Stage)) { 'STAGE_MISSING';return }
    if ((Get-Item -LiteralPath $Stage -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { 'STAGE_LINK';return }
    $allowed=$RequiredNames+$OptionalNames
    $names=@()
    foreach ($file in (Get-ChildItem -LiteralPath $Stage -Force)) {
        if ($file.Name -cnotin $allowed -or $file.PSIsContainer -or -not (Test-River3PlainFile $file.FullName)) {
            'STAGE_UNEXPECTED_OR_EMPTY';continue
        }
        $names+=$file.Name
    }
    foreach ($name in $RequiredNames) { if ($name -cnotin $names) { 'STAGE_MISSING_'+$name } }
    if ('MiSans-License.pdf' -cin $names -and
        (Get-River3ArtifactHash (Join-Path $Stage 'MiSans-License.pdf')) -ne '4a93a27cd2bd81b3b5ecfd0a853144a876fa26938a93a68443c67d74172fcb86') {
        'FONT_AGREEMENT_DRIFT'
    }
    if ('config.example.toml' -cin $names) {
        $base=Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'config.example.toml'
        if ((Get-River3ArtifactHash $base) -ne (Get-River3ArtifactHash (Join-Path $Stage 'config.example.toml'))) {
            'CONFIG_NOT_PRISTINE'
        }
    }
    foreach ($name in @('River3-Toolkit.html','START-HERE.txt','app.ico')) {
        if ($name -cin $names -and (Get-River3ArtifactHash (Join-Path $PSScriptRoot $name)) -ne
            (Get-River3ArtifactHash (Join-Path $Stage $name))) { 'PAYLOAD_DRIFT_'+$name }
    }
    $docroot=Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'docs\personal'
    foreach ($doc in @('README.md','SUPPORT.txt','PRIVACY.txt')) {
        if ($doc -cin $names -and (Get-River3ArtifactHash (Join-Path $docroot $doc)) -ne
            (Get-River3ArtifactHash (Join-Path $Stage $doc))) { 'GUIDE_DRIFT_'+$doc }
    }
    foreach ($legal in @('LICENSE.txt','THIRD-PARTY-NOTICES.txt')) {
        if ($legal -cin $names -and [IO.File]::ReadAllText((Join-Path $Stage $legal)) -match 'INTERNAL DRAFT|PREVIEW ONLY') {
            'DOCUMENT_DRAFT_'+$legal
        }
    }
    if (-not (Test-River3PlainFile $Archive)) { 'ZIP_MISSING';return }
    try {
        $zip=[IO.Compression.ZipFile]::OpenRead($Archive)
        try {
            if ($zip.Entries.Count -gt $allowed.Count) { 'ZIP_EXTRA_ENTRIES';return }
            $seen=@()
            foreach ($e in $zip.Entries) {
                if ($e.FullName -cnotin $names -or $e.FullName -in $seen) { 'ZIP_UNEXPECTED_OR_DUPLICATE';continue }
                $seen+=$e.FullName
                $path=Join-Path $Stage $e.FullName
                if ($e.Length -ne (Get-Item -LiteralPath $path).Length) { 'ZIP_SIZE_MISMATCH'; continue }
                $stream=$e.Open()
                try { if ((Get-River3StreamHash $stream) -ne (Get-River3ArtifactHash $path)) { 'ZIP_CONTENT_MISMATCH' } }
                finally { $stream.Dispose() }
            }
            foreach ($n in $names) { if ($n -cnotin $seen) { 'ZIP_MISSING_'+$n } }
        } finally { $zip.Dispose() }
    } catch { 'ZIP_UNREADABLE' }
}
function Get-River3SumFailures([string]$Sums,[hashtable]$Expected) {
    if (-not (Test-River3PlainFile $Sums)) { 'CHECKSUMS_MISSING';return }
    $seen=@()
    foreach ($line in [IO.File]::ReadAllLines($Sums)) {
        if ($line -cnotmatch '^([0-9a-f]{64})  ([a-zA-Z0-9._-]+)$') { 'CHECKSUM_SYNTAX';continue }
        $file=$Matches[2]
        if ($file -cnotin $Expected.Keys -or $file -in $seen -or $Matches[1] -cne $Expected[$file]) { 'CHECKSUM_MISMATCH' }
        $seen+=$file
    }
    if ($seen.Count -ne $Expected.Count) { 'CHECKSUM_COUNT' }
}
function Test-River3PersonalRelease([string]$Output,[string]$ReviewPath,[string]$Commit,[string]$Signer) {
    $manifest=[IO.File]::ReadAllText((Join-Path (Split-Path -Parent $PSScriptRoot) 'Cargo.toml'))
    if ($manifest -cnotmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+(?:-rc\.\d+)?)"') { throw 'Invalid workspace version' }
    $version=$Matches[1]
    $zipName='river3-v3-windows-x86_64.zip'
    $setupName="River3Monitor-$version-setup.exe"
    $stage=Join-Path $Output 'River3Monitor-v3'
    $zip=Join-Path $Output $zipName
    $setup=Join-Path $Output $setupName
    $zipHash='';$setupHash=''
    $problems=@()
    if (Test-River3PlainFile $zip) { $zipHash=Get-River3ArtifactHash $zip }
    if (Test-River3PlainFile $setup) {
        $setupHash=Get-River3ArtifactHash $setup
        $problems+=@(Get-River3SignatureFailures $setup $Signer)
    } else { $problems+='INSTALLER_MISSING' }
    if ($Signer -notmatch '^[a-fA-F0-9]{64}$') { $problems+='SIGNER_PIN_MISSING' }
    $problems+=@(Get-River3PayloadFailures $stage $zip)
    if ([IO.Directory]::Exists($stage) -and 'STAGE_LINK' -notin $problems) {
        foreach ($n in ($RequiredNames+$OptionalNames)) {
            if ($n -notmatch '\.(exe|ps1)$') { continue }
            $path=Join-Path $stage $n
            if (Test-River3PlainFile $path) {
                foreach ($reason in (Get-River3SignatureFailures $path $Signer)) { $problems+=($reason+'_'+$n) }
            }
        }
    }
    $expected=@{};$expected[$zipName]=$zipHash;$expected[$setupName]=$setupHash
    $problems+=@(Get-River3SumFailures (Join-Path $Output 'SHA256SUMS.txt') $expected)
    $review=$null
    try { $review=[IO.File]::ReadAllText($ReviewPath) | ConvertFrom-Json -ErrorAction Stop } catch { $problems+='REVIEW_INVALID' }
    $problems+=@(Get-River3ReviewFailures $review $version $Commit $zipHash $setupHash)
    [pscustomobject][ordered]@{schema='river3.release-gate.v1';version=$version;ok=($problems.Count -eq 0);
        failures=@($problems | Sort-Object -Unique);zipSha256=$zipHash;installerSha256=$setupHash}
}

if ($MyInvocation.InvocationName -eq '.') { return }
$verdict=Test-River3PersonalRelease $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir) $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ReviewFile) $SourceCommit $SignerCertificateSha256
$verdict | ConvertTo-Json -Depth 4
if (-not $verdict.ok) { exit 1 }
