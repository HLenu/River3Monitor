# Local fixtures only. No GitHub calls, executable QA, or external writes.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Assert-WindowsPreview.ps1')
function Assert-River3Rejected([string]$Label, [scriptblock]$Case) {
    try { & $Case | Out-Null } catch { Write-Output "PASS rejected $Label"; return }
    throw "Unexpected approval of $Label"
}

$rc = '[workspace.package]' + [Environment]::NewLine + 'version = "3.1.0-rc.5"'
$tag = 'v3.1.0-rc.5'
$commit = 'a' * 40
$preview = @{tag_name=$tag; prerelease=$true; draft=$false}
if ((Get-River3PendingPreviewTag $rc $tag) -cne $tag) { throw 'Incorrect preview tag' }
if ((Get-River3PendingPreviewTag $rc '') -cne $tag) { throw 'Incorrect manual check' }
Assert-River3PublicPreview $tag $preview $commit $commit
Write-Output 'PASS exact public preview, pending QA'
Assert-River3Rejected 'stable release' { Get-River3PendingPreviewTag 'version = "3.1.0"' 'v3.1.0' }
Assert-River3Rejected 'tag mismatch' { Get-River3PendingPreviewTag $rc 'v3.1.0-rc.4' }
Assert-River3Rejected 'stable tag on rc' { Get-River3PendingPreviewTag $rc 'v3.1.0' }
Assert-River3Rejected 'extra suffix' { Get-River3PendingPreviewTag $rc ($tag + '-test') }
Assert-River3Rejected 'missing version' { Get-River3PendingPreviewTag '' $tag }
Assert-River3Rejected 'missing release' { Assert-River3PublicPreview $tag $null $commit $commit }
Assert-River3Rejected 'wrong commit' { Assert-River3PublicPreview $tag $preview $commit ('b' * 40) }
Assert-River3Rejected 'invalid commit' { Assert-River3PublicPreview $tag $preview 'main' '' }
foreach ($change in @(@{draft=$true}, @{prerelease=$false}, @{prerelease='true'}, @{tag_name='v3.0.1'})) {
    $bad = $preview.Clone()
    foreach ($key in $change.Keys) { $bad[$key]=$change[$key] }
    Assert-River3Rejected ($change | ConvertTo-Json -Compress) {
        Assert-River3PublicPreview $tag $bad $commit $commit
    }
}
