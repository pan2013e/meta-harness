#Requires -Version 7.3
[CmdletBinding(DefaultParameterSetName = 'Package')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Package')]
    [string]$PackagePath,
    [Parameter(Mandatory, ParameterSetName = 'Package')]
    [ValidatePattern('^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.0$')]
    [string]$ExpectedVersion,
    [Parameter(ParameterSetName = 'Package')]
    [string]$ReceiptPath,
    [Parameter(ParameterSetName = 'Package')]
    [ValidatePattern('^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$')]
    [string]$MandatoryAfterUtc,
    [Parameter(ParameterSetName = 'Package')]
    [string]$WhatsNewPath,
    [Parameter(ParameterSetName = 'Package')]
    [switch]$Submit,
    [Parameter(Mandatory, ParameterSetName = 'Access')]
    [switch]$CheckAccess
)

$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'store-submission.psm1') -Force
if ($CheckAccess) {
    Test-PartnerCenterStoreAccess | ConvertTo-Json -Compress
    return
}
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
