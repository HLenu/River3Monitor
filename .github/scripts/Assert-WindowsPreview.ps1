# Reporting a public preview does not approve executable QA or publish files.
[CmdletBinding()]
param([switch]$RecheckPublishedPreview)

$ErrorActionPreference = 'Stop'

function Get-River3PendingPreviewTag([string]$Manifest, [string]$Tag) {
    if ($Manifest -cnotmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+-rc\.\d+)"\s*$') {
        throw 'Tag is on hold. A stable release requires independent Windows review.'
    }
    $expected = 'v' + $Matches[1]
    if ($Tag -and $Tag -cne $expected) {
        throw 'Tag does not match the workspace release candidate.'
    }
    return $expected
}

function Assert-River3PublicPreview([string]$Tag, $Release, [string]$Commit, [string]$ExpectedCommit) {
    if ($Release.tag_name -cne $Tag -or $Release.draft -isnot [bool] -or $Release.draft -or
        $Release.prerelease -isnot [bool] -or -not $Release.prerelease) {
        throw 'A pending revision must be an existing, public GitHub prerelease.'
    }
    if ($Commit -cnotmatch '^[0-9a-f]{40}$' -or ($ExpectedCommit -and $Commit -cne $ExpectedCommit)) {
        throw 'The published tag does not resolve to the expected commit.'
    }
}

if ($MyInvocation.InvocationName -eq '.') { return }

$hold = 'Windows binary QA is pending independent review of the 360 alert. No binary tests, installer or release assets are produced by this job.'
if ($env:GITHUB_STEP_SUMMARY) { $hold >> $env:GITHUB_STEP_SUMMARY }
if ($env:GITHUB_REF_TYPE -ne 'tag' -and -not $RecheckPublishedPreview) { return }

$manifest = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '../../rust/Cargo.toml')
$refName = ''
$expectedCommit = ''
if ($env:GITHUB_REF_TYPE -eq 'tag') {
    $refName = $env:GITHUB_REF_NAME
    $expectedCommit = $env:GITHUB_SHA
    if (-not $refName -or -not $expectedCommit) { throw 'Incomplete tag identity.' }
} elseif ($env:GITHUB_EVENT_NAME -ne 'workflow_dispatch') {
    throw 'Preview recheck requires a manual dispatch.'
}

$tag = Get-River3PendingPreviewTag $manifest $refName
$repo = $env:GITHUB_REPOSITORY
$metadata = & gh api "repos/$repo/releases/tags/$tag"
if ($LASTEXITCODE -ne 0) { throw 'Cannot verify the GitHub prerelease.' }
$release = $metadata | ConvertFrom-Json
$commit = & gh api "repos/$repo/commits/$tag" --jq '.sha'
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve the prerelease commit.' }
Assert-River3PublicPreview $tag $release $commit $expectedCommit

$notice = "Verified GitHub prerelease $tag ($commit). $hold"
Write-Output "::warning::$notice"
if ($env:GITHUB_STEP_SUMMARY) { $notice >> $env:GITHUB_STEP_SUMMARY }
