#Requires -Version 7.3
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$PackagePath,
    [Parameter(Mandatory)]
    [ValidatePattern('^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.0$')]
    [string]$ExpectedVersion,
    [string]$ReceiptPath,
    [ValidatePattern('^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$')]
    [string]$MandatoryAfterUtc,
    [string]$WhatsNewPath,
    [switch]$Submit
)

$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'store-submission.psm1') -Force
$package = Read-StoreAppx $PackagePath $ExpectedVersion
$whatsNew = if ($WhatsNewPath) { (Get-Content -LiteralPath $WhatsNewPath -Raw).Trim() } else { '' }
if ($MandatoryAfterUtc) {
    [void][DateTimeOffset]::ParseExact($MandatoryAfterUtc, "yyyy-MM-dd'T'HH:mm:ss'Z'", [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AssumeUniversal)
}
if (!$Submit) {
    @{ appId = $package.appId; version = $package.version; architecture = $package.architecture; sha256 = $package.sha256 } |
        ConvertTo-Json -Compress
    return
}
if (!$ReceiptPath) { $ReceiptPath = $package.path + '.submission.json' }
$receipt = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ReceiptPath)
Invoke-PartnerCenterStoreSubmission $package $receipt $MandatoryAfterUtc $whatsNew | ConvertTo-Json -Compress
