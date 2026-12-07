#Requires -Version 7.3
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'store-submission.psm1') -Force

function Assert-That {
    param([bool]$Condition, [string]$Message)
    if (!$Condition) { throw $Message }
}

function Assert-Rejected {
    param([scriptblock]$Action, [string]$Expected)
    try { & $Action | Out-Null }
    catch {
        Assert-That ($_.Exception.Message -like "*$Expected*") "Unexpected rejection: $($_.Exception.Message)"
        return
    }
    throw "Expected rejection containing $Expected"
}

function New-StoreTestBackend {
    $state = @{
        requests = [Collections.Generic.List[string]]::new()
        pending = $null; status = 'PendingCommit'; draft = $null
        failUpload = $false; failCommit = $false
      }
    $api = {
        param($Method, $Path, $Body)
        $state.requests.Add("$Method $Path")
        switch ("$Method $Path") {
            'GET ' {
                return @{
                    id = '9NJWR5NG65RC'
                    packageIdentityName = 'pan2013e.Meta-Harness'
                    publisherName = 'CN=EB6DF389-F6E4-4979-B86E-56C12C4F0020'
                    lastPublishedApplicationSubmission = @{ id = '100' }
                    pendingApplicationSubmission = @{ id = $state.pending }
                }
            }
            'GET /submissions/100' {
                return @{
                    applicationPackages = @(
                        @{ fileName='old-x64.appx'; architecture='X64'; version='1.2.0.0'; fileStatus='Uploaded' },
                        @{ fileName='old-arm64.appx'; architecture='ARM64'; version='1.2.0.0'; fileStatus='Uploaded' }
                    )
                }
            }
            'POST /submissions' {
                $state.pending = '101'
                $state.draft = @{
                    id = '101'; status = 'PendingCommit'; fileUploadUrl = 'https://example.invalid/signed'
                    visibility = 'Public'; targetPublishMode = 'Immediate'
                    listings = @{ 'en-us' = @{ baseListing = @{ title = 'Meta-Harness'; releaseNotes = 'Previous notes' } } }
                    packageDeliveryOptions = @{ packageRollout = @{ isPackageRollout = $false }; isMandatoryUpdate = $true }
                    applicationPackages = @(
                        @{ id='201'; fileName='meta-harness-store-windows-x64.appx'; architecture='x64'
                           version='1.2.0.0'; fileStatus='Uploaded'
                           targetDeviceFamilies=@('Windows.Desktop min version 10.0.14316.0') },
                        @{ id='202'; fileName='old-arm64.appx'; architecture='ARM64'; version='1.2.0.0'; fileStatus='Uploaded' }
                    )
                }
                return $state.draft
            }
            'GET /submissions/101' { return $state.draft }
            'PUT /submissions/101' {
                foreach ($existing in $state.draft.applicationPackages) {
                    $record = $Body.applicationPackages | Where-Object fileName -CEQ $existing.fileName
                    if ($existing.id -and $record.id -cne $existing.id) {
                        throw "Partner Center requires the ID of an existing package ($($existing.fileName))."
                    }
                }
                $state.payload = $Body
                return @{ id = '101'; applicationPackages = $Body.applicationPackages }
            }
            'POST /submissions/101/commit' {
                if ($state.failCommit) { throw 'Commit connection interrupted' }
                $state.status = 'Certification'
                return @{ status = 'CommitStarted' }
            }
            'GET /submissions/101/status' { return @{ status = $state.status } }
            default { throw "Unexpected request $Method $Path" }
        }
    }.GetNewClosure()
    $upload = {
        param($Location, $Archive)
        if ($Location -cne 'https://example.invalid/signed') { throw 'Wrong upload destination' }
        $state.requests.Add('UPLOAD')
        if ($state.failUpload) { throw 'Temporary upload failure' }
        $zip = [IO.Compression.ZipFile]::OpenRead($Archive)
        try { $state.zipEntries = @($zip.Entries | ForEach-Object FullName) }
        finally { $zip.Dispose() }
    }.GetNewClosure()
    @{ state=$state; api=$api; upload=$upload }
}

$scratch = [IO.Directory]::CreateTempSubdirectory('mh-store-tests-')
try {
    $file = Join-Path $scratch.FullName 'fixture.appx'
    $zip = [IO.Compression.ZipFile]::Open($file, [IO.Compression.ZipArchiveMode]::Create)
    try {
        $contents = @{
            'AppxManifest.xml' = '<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"><Identity Name="pan2013e.Meta-Harness" Publisher="CN=EB6DF389-F6E4-4979-B86E-56C12C4F0020" Version="1.2.1.0" ProcessorArchitecture="x64"/><Dependencies><TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.14316.0"/></Dependencies></Package>'
            'AppxBlockMap.xml' = '<BlockMap/>'
            '[Content_Types].xml' = '<Types/>'
        }
        foreach ($entry in $contents.GetEnumerator()) {
            $writer = [IO.StreamWriter]::new($zip.CreateEntry($entry.Key).Open())
            try { $writer.Write($entry.Value) } finally { $writer.Dispose() }
        }
    } finally {
        $zip.Dispose()
    }
    $package = Read-StoreAppx $file '1.2.1.0'
    $offline = & (Join-Path $PSScriptRoot 'submit-store-appx.ps1') -PackagePath $file -ExpectedVersion '1.2.1.0' | ConvertFrom-Json
    Assert-That ($offline.sha256 -ceq $package.sha256) 'Offline CLI did not return the expected AppX digest.'
    Assert-Rejected { Read-StoreAppx $file '1.2.2.0' } 'package version 1.2.2.0'
    Assert-Rejected { & (Join-Path $PSScriptRoot 'submit-store-appx.ps1') -CheckAccess -Submit } 'Parameter set cannot be resolved'

    $access = & (Get-Module store-submission) {
        function Get-StoreAccessToken { 'mock-token' }
        function Invoke-StoreHttp {
            param($Client, $Method, $Uri, $Operation, $Content, $Token)
            if ($Method -cne 'GET' -or $Uri -cne 'https://manage.devcenter.microsoft.com/v1.0/my/applications/9NJWR5NG65RC' -or
                $null -ne $Content -or $Token -cne 'mock-token') {
                throw 'The access check made an unexpected request.'
            }
            @{
                id = '9NJWR5NG65RC'
                packageIdentityName = 'pan2013e.Meta-Harness'
                publisherName = 'CN=EB6DF389-F6E4-4979-B86E-56C12C4F0020'
            }
        }
        Test-PartnerCenterStoreAccess
    }
    Assert-That ($access.readAccess -and $access.appId -ceq $package.appId) 'The access check did not verify the listing.'

    $errorSummary = & (Get-Module store-submission) {
        Get-StoreUpdateError '{"code":"InvalidRequest","details":[{"code":"InvalidPackage","message":"applicationPackages validation failed at https://storage.invalid?sig=sensitive"}]}'
    }
    Assert-That (($errorSummary -join ' ') -ceq 'codes InvalidRequest, InvalidPackage fields applicationPackages') 'Store diagnostics exposed response data or lost validation details.'

    $key = [Security.Cryptography.RSA]::Create(2048)
    $previousKey = $env:MH_STORE_DIAGNOSTIC_PUBLIC_KEY
    try {
        $env:MH_STORE_DIAGNOSTIC_PUBLIC_KEY = [Convert]::ToBase64String($key.ExportSubjectPublicKeyInfo())
        $encrypted = & (Get-Module store-submission) {
            Get-StoreUpdateError '{"code":"InvalidRequest","message":"Fixture validation detail"}'
        } 6>&1 | Where-Object { "$_" -clike 'STORE_VALIDATION_ENCRYPTED=*' }
        $ciphertext = [Convert]::FromBase64String("$encrypted".Substring('STORE_VALIDATION_ENCRYPTED='.Length))
        $plaintext = $key.Decrypt($ciphertext, [Security.Cryptography.RSAEncryptionPadding]::OaepSHA256)
        Assert-That ([Text.Encoding]::UTF8.GetString($plaintext) -ceq 'Fixture validation detail') 'The private validation message could not be decrypted.'
    } finally {
        $env:MH_STORE_DIAGNOSTIC_PUBLIC_KEY = $previousKey
        $key.Dispose()
    }

    $fake = New-StoreTestBackend
    $receipt = Join-Path $scratch.FullName 'submission.json'
    $result = Invoke-StoreSubmission $package $receipt $fake.api $fake.upload '2026-12-08T01:00:00Z' 'New browser improvements' 0
    Assert-That ($result.status -ceq 'Certification') 'The script did not report certification.'
    Assert-That ($fake.state.zipEntries.Count -eq 1 -and $fake.state.zipEntries[0] -ceq $package.fileName) 'The upload ZIP contains the wrong entries.'
    Assert-That (($fake.state.requests -join '|') -ceq 'GET |GET /submissions/100|POST /submissions|PUT /submissions/101|UPLOAD|POST /submissions/101/commit|GET /submissions/101/status') 'Submission operations were out of order.'
    $payload = $fake.state.payload
    Assert-That ($payload.applicationPackages[0].fileStatus -ceq 'PendingDelete') 'The old desktop x64 package was not retired.'
    Assert-That ($payload.applicationPackages[1].fileStatus -ceq 'Uploaded') 'The ARM64 package was changed.'
    Assert-That ($payload.applicationPackages[0].id -ceq '201' -and $payload.applicationPackages[1].id -ceq '202') 'An existing package lost its ID.'
    Assert-That (!$payload.applicationPackages[2].id) 'A new upload must leave ID allocation to Partner Center.'
    Assert-That ($payload.packageDeliveryOptions.isMandatoryUpdate -and $payload.packageDeliveryOptions.mandatoryUpdateEffectiveDate -ceq '2026-12-08T01:00:00Z') 'Mandatory settings were lost.'
    Assert-That ($payload.listings['en-us'].baseListing.title -ceq 'Meta-Harness' -and $payload.listings['en-us'].baseListing.releaseNotes -ceq 'New browser improvements') 'The listing update changed the wrong fields.'
    Assert-That (!(Get-Content -Raw -LiteralPath $receipt).Contains('signed')) 'The receipt contains a private upload URL.'
    $fake.state.requests.Clear()
    $result = Invoke-StoreSubmission $package $receipt $fake.api $fake.upload '2026-12-08T01:00:00Z' 'New browser improvements' 0
    Assert-That ($result.status -eq 'Certification' -and !($fake.state.requests -match '^(POST|PUT|UPLOAD)')) 'Retrying certification performed another write.'

    $unknown = Join-Path $scratch.FullName 'unknown.json'
    Assert-Rejected { Invoke-StoreSubmission $package $unknown $fake.api $fake.upload '' '' 0 } 'already has submission 101'

    $retry = New-StoreTestBackend
    $retryReceipt = Join-Path $scratch.FullName 'retry.json'
    $retry.state.failUpload = $true
    Assert-Rejected { Invoke-StoreSubmission $package $retryReceipt $retry.api $retry.upload '' '' 0 } 'Temporary upload failure'
    $retry.state.failUpload = $false
    $retry.state.draft.applicationPackages += @{ id='203'; fileName=$package.fileName; fileStatus='PendingUpload' }
    $retry.state.failCommit = $true
    Assert-Rejected { Invoke-StoreSubmission $package $retryReceipt $retry.api $retry.upload '' '' 0 } 'Commit connection interrupted'
    Assert-Rejected { Invoke-StoreSubmission $package $retryReceipt $retry.api $retry.upload '' '' 0 } 'Check the existing attempt'
    Assert-That (@($retry.state.requests | Where-Object { $_ -ceq 'POST /submissions' }).Count -eq 1) 'An upload retry created a second draft.'
    Assert-That (@($retry.state.requests | Where-Object { $_ -ceq 'POST /submissions/101/commit' }).Count -eq 1) 'An ambiguous commit was replayed.'
    Assert-That ($retry.state.payload.applicationPackages[-1].id -ceq '203') 'Retrying an upload lost the pending package ID.'
    Assert-That (!$retry.state.payload.packageDeliveryOptions.isMandatoryUpdate) 'A prior mandatory schedule carried into the update.'
    Write-Output 'Microsoft Store submission tests passed.'
} finally {
    # This exact directory was generated above for the test.
    $scratch.Delete($true)
}
