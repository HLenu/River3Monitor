# Never build or execute a PE. Only temporary text fixtures, local ZIPs and a policy-only review object.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
$root=Join-Path ([IO.Path]::GetTempPath()) ('river3-packaging-'+[guid]::NewGuid().ToString('N'))
$stage=Join-Path $root 'River3Monitor-v3'
$archive=Join-Path $root 'river3-v3-windows-x86_64.zip'
$pkg=(Resolve-Path (Join-Path $PSScriptRoot '..')).Path
. (Join-Path $pkg 'Test-PersonalRelease.ps1')
$nTests=0
function Test-Case([bool]$Pass,[string]$Case) {
    if (-not $Pass) {throw "FAIL $Case"}
    $script:nTests++
    Write-Output "PASS $Case"
}
function Set-Archive([string]$Mode) {
    if ([IO.File]::Exists($archive)) { [IO.File]::Delete($archive) }
    $zf=[IO.Compression.ZipFile]::Open($archive,[IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($leaf in $RequiredNames) {
            $name=$leaf
            if ($Mode -eq 'omit' -and $name -eq 'START-HERE.txt') { continue }
            if ($Mode -eq 'case' -and $name -eq 'README.md') { $name='readme.md' }
            if ($Mode -eq 'badname' -and $name -eq 'README.md') { $name='../README.md' }
            if ($Mode -eq 'duplicate' -and $name -eq 'README.md') { $name='START-HERE.txt' }
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zf,(Join-Path $stage $leaf),$name)
        }
    } finally { $zf.Dispose() }
}
try {
    [void][IO.Directory]::CreateDirectory($stage)
    foreach ($name in $RequiredNames) { [IO.File]::WriteAllText((Join-Path $stage $name),'fixture text only') }
    foreach ($name in @('app.ico','River3-Toolkit.html','START-HERE.txt')) {
        [IO.File]::Copy((Join-Path $pkg $name),(Join-Path $stage $name),$true)
    }
    [IO.File]::Copy((Join-Path (Split-Path -Parent (Split-Path -Parent $pkg)) 'config.example.toml'),(Join-Path $stage 'config.example.toml'),$true)
    $docroot=Join-Path (Split-Path -Parent (Split-Path -Parent $pkg)) 'docs\personal'
    foreach ($doc in @('README.md','SUPPORT.txt','PRIVACY.txt')) {
        [IO.File]::Copy((Join-Path $docroot $doc),(Join-Path $stage $doc),$true)
    }
    Set-Archive 'plain'
    $errors=@(Get-River3PayloadFailures $stage $archive)
    Test-Case ($errors.Count -eq 0) 'expected local files and exact ZIP entries'
    $font=Join-Path $stage 'MiSans-License.pdf'
    [IO.File]::WriteAllText($font,'not the official agreement')
    Test-Case ('FONT_AGREEMENT_DRIFT' -in @(Get-River3PayloadFailures $stage $archive)) 'altered font agreement rejected'
    [IO.File]::Delete($font)
    $legal=Join-Path $stage 'LICENSE.txt'
    [IO.File]::WriteAllText($legal,'PREVIEW ONLY')
    Test-Case ('DOCUMENT_DRAFT_LICENSE.txt' -in @(Get-River3PayloadFailures $stage $archive)) 'preview paperwork cannot be promoted to stable'
    [IO.File]::WriteAllText($legal,'INTERNAL DRAFT')
    Test-Case ('DOCUMENT_DRAFT_LICENSE.txt' -in @(Get-River3PayloadFailures $stage $archive)) 'review-only documents block release'
    [IO.File]::WriteAllText($legal,'fixture text only')
    $guide=Join-Path $stage 'PRIVACY.txt'
    [IO.File]::WriteAllText($guide,'wrong guidance')
    Test-Case ('GUIDE_DRIFT_PRIVACY.txt' -in @(Get-River3PayloadFailures $stage $archive)) 'customer privacy guide must match source'
    [IO.File]::Copy((Join-Path $docroot 'PRIVACY.txt'),$guide,$true)
    $probe=Join-Path $stage 'config.toml'
    [IO.File]::WriteAllText($probe,'PRIVATE-DO-NOT-SHIP')
    Test-Case ('STAGE_UNEXPECTED_OR_EMPTY' -in @(Get-River3PayloadFailures $stage $archive)) 'private config rejected'
    [IO.File]::Delete($probe)
    $app=Join-Path $stage 'river3.exe'
    [IO.File]::WriteAllText($app,'different content')
    Test-Case ('ZIP_CONTENT_MISMATCH' -in @(Get-River3PayloadFailures $stage $archive)) 'same-length content drift'
    [IO.File]::WriteAllText($app,'different content with extra bytes')
    Test-Case ('ZIP_SIZE_MISMATCH' -in @(Get-River3PayloadFailures $stage $archive)) 'size mismatch'
    foreach ($mode in @('badname','case','duplicate')) {
        Set-Archive $mode
        Test-Case ('ZIP_UNEXPECTED_OR_DUPLICATE' -in @(Get-River3PayloadFailures $stage $archive)) $mode
    }
    Set-Archive 'omit'
    Test-Case ('ZIP_MISSING_START-HERE.txt' -in @(Get-River3PayloadFailures $stage $archive)) 'missing guide'
    [IO.File]::AppendAllText((Join-Path $stage 'config.example.toml'),'drift')
    Test-Case ('CONFIG_NOT_PRISTINE' -in @(Get-River3PayloadFailures $stage $archive)) 'altered example config'
    [IO.File]::WriteAllText($archive,'not zip')
    Test-Case ('ZIP_UNREADABLE' -in @(Get-River3PayloadFailures $stage $archive)) 'bad archive'
    $hashA='a'*64;$hashB='b'*64;$commit='1'*40
    $hashFile=Join-Path $root 'SHA256SUMS.txt'
    $expected=@{'app.zip'=$hashA;'app.exe'=$hashB}
    [IO.File]::WriteAllLines($hashFile,[string[]]@("$hashA  app.zip","$hashB  app.exe"))
    Test-Case (@(Get-River3SumFailures $hashFile $expected).Count -eq 0) 'valid checksums'
    [IO.File]::WriteAllLines($hashFile,[string[]]@("$hashA  app.zip","$hashA  app.zip"))
    Test-Case ('CHECKSUM_MISMATCH' -in @(Get-River3SumFailures $hashFile $expected)) 'duplicate checksums'
    $file=Join-Path $pkg 'commercial-review.json'
    $review=[IO.File]::ReadAllText($file) | ConvertFrom-Json
    Test-Case ('REVIEW_alert360' -in @(Get-River3ReviewFailures $review $review.version $commit $hashA $hashB)) 'pending alert blocks'
    $policy=(Test-River3PersonalRelease $root $file $commit '')
    Test-Case (-not $policy.ok -and 'SIGNER_PIN_MISSING' -in $policy.failures) 'no signer pin blocks'
    Test-Case (@(Get-River3SignatureFailures $app $hashA).Count -gt 0) 'unsigned text cannot be released'
    # Synthetic in-memory data exercises decision logic, never placed in a review file.
    $review.version='0.0.7';$review.sourceCommit=$commit;$review.decision='approved'
    $review.zipSha256=$hashA;$review.installerSha256=$hashB
    foreach ($id in $Reviews) { $review.checks.$id.result='pass';$review.checks.$id.reference='unit-test/123' }
    Test-Case (@(Get-River3ReviewFailures $review '0.0.7' $commit $hashA $hashB).Count -eq 0) 'complete review data in memory'
    Test-Case ('SETUP_NOT_BOUND' -in @(Get-River3ReviewFailures $review '0.0.7' $commit $hashA $hashA)) 'stale reviewed installer hash'
    Test-Case ('SOURCE_NOT_BOUND' -in @(Get-River3ReviewFailures $review '0.0.7' ('9'*40) $hashA $hashB)) 'foreign source revision'
    $review.checks.alert360.reference=''
    Test-Case ('REVIEW_alert360' -in @(Get-River3ReviewFailures $review '0.0.7' $commit $hashA $hashB)) 'missing independent review reference'
    $review.checks.alert360.reference='pending'
    Test-Case ('REVIEW_alert360' -in @(Get-River3ReviewFailures $review '0.0.7' $commit $hashA $hashB)) 'placeholder review reference'
    Write-Output "TOTAL $nTests"
} finally {
    if ([IO.Directory]::Exists($stage)) {
        foreach ($leaf in ($RequiredNames + @('config.toml'))) { [IO.File]::Delete((Join-Path $stage $leaf)) }
        [IO.Directory]::Delete($stage,$false)
    }
    if ([IO.Directory]::Exists($root)) {
        [IO.File]::Delete($archive)
        [IO.File]::Delete((Join-Path $root 'SHA256SUMS.txt'))
        [IO.Directory]::Delete($root,$false)
    }
}
