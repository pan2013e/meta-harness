#Requires -Version 7.3
$ErrorActionPreference = 'Stop'
$script:StoreId = '9NJWR5NG65RC'
$script:StoreIdentity = 'pan2013e.Meta-Harness'
$script:StorePublisher = 'CN=EB6DF389-F6E4-4979-B86E-56C12C4F0020'
$script:StoreOrigin = 'https://manage.devcenter.microsoft.com'
$script:StoreAppUrl = "$script:StoreOrigin/v1.0/my/applications/$script:StoreId"
$script:AcceptedStates = @('CommitStarted', 'PreProcessing', 'Certification', 'Release', 'PendingPublication', 'Publishing', 'Published')

function Read-StoreAppx {
    param([string]$Path, [string]$ExpectedVersion)

    $file = Get-Item -LiteralPath $Path
    if ($file.PSIsContainer -or $file.Extension -ine '.appx') {
        throw 'Expected an x64 .appx file.'
    }
    $packageStream = [IO.File]::OpenRead($file.FullName)
    try {
        $zip = [IO.Compression.ZipArchive]::new($packageStream, [IO.Compression.ZipArchiveMode]::Read, $true)
        try {
            $entry = $zip.GetEntry('AppxManifest.xml')
            if (!$entry -or !$zip.GetEntry('AppxBlockMap.xml') -or !$zip.GetEntry('[Content_Types].xml') -or $entry.Length -gt 1048576) {
                throw 'The archive is missing AppX package metadata.'
            }
            $stream = $entry.Open()
            try {
                $settings = [Xml.XmlReaderSettings]::new()
                $settings.DtdProcessing = [Xml.DtdProcessing]::Prohibit
                $reader = [Xml.XmlReader]::Create($stream, $settings)
                try {
                    $xml = [xml]::new()
                    $xml.Load($reader)
                    $identity = $xml.Package.Identity
                    if ($identity.Name -cne $script:StoreIdentity -or $identity.Publisher -cne $script:StorePublisher -or
                        $identity.ProcessorArchitecture -cne 'x64' -or $identity.Version -cne $ExpectedVersion) {
                        throw "Expected the reserved Meta-Harness identity and x64 package version $ExpectedVersion."
                    }
                    $families = @($xml.Package.Dependencies.TargetDeviceFamily | ForEach-Object {
                        "$($_.Name) min version $($_.MinVersion)"
                    })
                } finally {
                    $reader.Dispose()
                }
            } finally {
                $stream.Dispose()
            }
        } finally {
            $zip.Dispose()
        }
        $packageStream.Position = 0
        $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($packageStream)).ToLowerInvariant()
    } finally {
        $packageStream.Dispose()
    }
    @{
        appId = $script:StoreId
        version = $ExpectedVersion
        architecture = 'x64'
        sha256 = $digest
        path = $file.FullName
        fileName = "meta-harness-$ExpectedVersion-$digest.appx"
        targetDeviceFamilies = $families
    }
}

function New-StoreUploadZip {
    param([hashtable]$Package, [string]$Path)

    $appx = [IO.File]::OpenRead($Package.path)
    try {
        $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($appx)).ToLowerInvariant()
        if ($digest -cne $Package.sha256) {
            throw 'The AppX changed after validation.'
        }
        $appx.Position = 0
        $archive = [IO.Compression.ZipFile]::Open($Path, [IO.Compression.ZipArchiveMode]::Create)
        try {
            $entry = $archive.CreateEntry($Package.fileName, [IO.Compression.CompressionLevel]::NoCompression)
            $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
            $output = $entry.Open()
            try { $appx.CopyTo($output) } finally { $output.Dispose() }
        } finally {
            $archive.Dispose()
        }
    } finally {
        $appx.Dispose()
    }
}

function Read-StoreSubmissionId {
    param([object]$Value)
    if ([string]$Value -notmatch '^[1-9][0-9]{0,24}$') {
        throw 'Partner Center did not return a valid submission ID.'
    }
    [string]$Value
}

function Save-StoreReceipt {
    param([string]$Path, [hashtable]$Receipt)
    $temp = $Path + '.' + [Guid]::NewGuid().ToString('n') + '.tmp'
    try {
        [IO.File]::WriteAllText($temp, ($Receipt | ConvertTo-Json -Compress))
        [IO.File]::Move($temp, $Path, $true)
    } finally {
        if ([IO.File]::Exists($temp)) { [IO.File]::Delete($temp) }
    }
}

function Make-StoreUpdate {
    param([System.Collections.IDictionary]$Draft, [hashtable]$Package, [string]$MandatoryAfterUtc, [string]$WhatsNew)

    $payload = [ordered]@{}
    foreach ($key in $Draft.Keys) {
        if ($key -notin @('id','status','statusDetails','fileUploadUrl','friendlyName')) { $payload[$key] = $Draft[$key] }
    }
    $upload = @{
        fileName = $Package.fileName
        fileStatus = 'PendingUpload'
        minimumDirectXVersion = 'None'
        minimumSystemRam = 'None'
    }
    $payload.applicationPackages = @(
        foreach ($existing in $Draft.applicationPackages) {
            if ($existing.fileName -ceq $Package.fileName) {
                if ($existing.fileStatus -ne 'PendingUpload') { throw 'An existing package has the same upload name.' }
                if ($existing.id) { $upload.id = $existing.id }
                continue
            }
            if ($existing.fileStatus -eq 'PendingUpload') { throw 'The draft contains another pending package.' }
            if (!$existing.id) { throw 'Partner Center returned an existing package without its ID.' }
            $sameFamilies = $Package.targetDeviceFamilies.Count -gt 0 -and
                $existing.targetDeviceFamilies.Count -eq $Package.targetDeviceFamilies.Count -and
                !(Compare-Object $Package.targetDeviceFamilies $existing.targetDeviceFamilies)
            $replace = $existing.architecture -ieq 'x64' -and $sameFamilies -and
                ([version]$existing.version -lt [version]$Package.version)
            @{
                id = $existing.id
                fileName = $existing.fileName
                fileStatus = if ($replace) { 'PendingDelete' } else { $existing.fileStatus }
                minimumDirectXVersion = $existing.minimumDirectXVersion ?? 'None'
                minimumSystemRam = $existing.minimumSystemRam ?? 'None'
            }
        }
        $upload
    )
    if (!$payload.packageDeliveryOptions) { $payload.packageDeliveryOptions = [ordered]@{} }
    $payload.packageDeliveryOptions.isMandatoryUpdate = [bool]$MandatoryAfterUtc
    $payload.packageDeliveryOptions.mandatoryUpdateEffectiveDate = if ($MandatoryAfterUtc) { $MandatoryAfterUtc } else { '1601-01-01T00:00:00Z' }
    if ($WhatsNew) {
        if (!$payload.listings['en-us'].baseListing) { throw 'The draft has no English (United States) listing.' }
        $payload.listings['en-us'].baseListing.releaseNotes = $WhatsNew
    }
    $payload
}

function Invoke-StoreSubmission {
    param(
        [hashtable]$Package,
        [string]$ReceiptPath,
        [scriptblock]$Api,
        [scriptblock]$Upload,
        [string]$MandatoryAfterUtc,
        [string]$WhatsNew,
        [int]$PollSeconds = 5
    )
    $publishedApp = & $Api GET ''
    Assert-StoreAppIdentity $publishedApp
    $publishedId = Read-StoreSubmissionId $publishedApp.lastPublishedApplicationSubmission.id
    $published = & $Api GET "/submissions/$publishedId"
    $publishedX64 = @($published.applicationPackages | Where-Object { $_.architecture -ieq 'x64' -and $_.fileStatus -ne 'PendingDelete' })
    if ($publishedX64 | Where-Object { [version]$_.version -gt [version]$Package.version }) {
        throw 'A newer x64 version is already in the Store.'
    }
    if ($publishedX64 | Where-Object { $_.version -ceq $Package.version }) {
        return @{ submissionId = $publishedId; version = $Package.version; status = 'Published' }
    }

    $pending = $publishedApp.pendingApplicationSubmission.id
    $configurationBytes = [Text.Encoding]::UTF8.GetBytes("$MandatoryAfterUtc`n$WhatsNew")
    $configurationHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($configurationBytes))
    if (Test-Path -LiteralPath $ReceiptPath) {
        $receipt = Get-Content -Raw -LiteralPath $ReceiptPath | ConvertFrom-Json -AsHashtable
        if ($receipt.appId -cne $Package.appId -or $receipt.sha256 -cne $Package.sha256 -or
            $receipt.version -cne $Package.version -or $receipt.configurationHash -cne $configurationHash) {
            throw 'The receipt belongs to another package or submission configuration.'
        }
        $id = Read-StoreSubmissionId $receipt.submissionId
        $status = (& $Api GET "/submissions/$id/status").status
        if ($status -in $script:AcceptedStates) {
            return @{ submissionId = $id; version = $Package.version; status = $status }
        }
        if ($pending -cne $id -or $status -cne 'PendingCommit' -or $receipt.commitRequested) {
            throw "Submission $id reports $status. Check the existing attempt in Partner Center before retrying."
        }
        $draft = & $Api GET "/submissions/$id"
    } else {
        if ($pending) {
            $pendingId = Read-StoreSubmissionId $pending
            throw "Partner Center already has submission $pendingId. Resume it with its original receipt or wait until it clears."
        }
        $draft = & $Api POST '/submissions'
        $id = Read-StoreSubmissionId $draft.id
        $receipt = @{
            appId = $Package.appId; version = $Package.version; sha256 = $Package.sha256
            submissionId = $id; configurationHash = $configurationHash
            commitRequested = $false
        }
        Save-StoreReceipt $ReceiptPath $receipt
    }
    if ($draft.id -cne $id -or $draft.status -cne 'PendingCommit') {
        throw "Submission $id is no longer an editable draft."
    }
    $payload = Make-StoreUpdate $draft $Package $MandatoryAfterUtc $WhatsNew
    $reply = & $Api PUT "/submissions/$id" $payload
    if ($reply.id -cne $id -or !($reply.applicationPackages | Where-Object fileName -CEQ $Package.fileName)) {
        throw "Partner Center did not confirm the package for submission $id."
    }
    $uploadZip = Join-Path ([IO.Path]::GetTempPath()) ('mh-store-upload-' + [Guid]::NewGuid().ToString('n') + '.zip')
    try {
        New-StoreUploadZip $Package $uploadZip
        & $Upload $draft.fileUploadUrl $uploadZip
    } finally {
        if ([IO.File]::Exists($uploadZip)) { [IO.File]::Delete($uploadZip) }
    }
    # Record intent before the non-idempotent request to handle a lost response safely.
    $receipt.commitRequested = $true
    Save-StoreReceipt $ReceiptPath $receipt
    $null = & $Api POST "/submissions/$id/commit"
    for ($attempt = 0; $attempt -lt 12; $attempt++) {
        $statusReply = & $Api GET "/submissions/$id/status"
        $status = $statusReply.status
        if ($status -in $script:AcceptedStates) {
            return @{ submissionId = $id; version = $Package.version; status = $status }
        }
        if ($status -cne 'PendingCommit') { throw "Partner Center reports $status for submission $id." }
        if ($attempt -lt 11) { Start-Sleep -Seconds $PollSeconds }
    }
    throw "Submission $id still reports PendingCommit. Keep the receipt and verify the existing submission before trying again."
}

function Get-StoreUpdateError {
    param([string]$Body)

    # Responses can contain signed upload URLs and unpublished listing details.
    # Record only structured codes and names of known submission fields.
    try { $errorResponse = $Body | ConvertFrom-Json -AsHashtable }
    catch { return }
    if ($errorResponse -isnot [System.Collections.IDictionary]) { return }
    if ($errorResponse['error'] -is [System.Collections.IDictionary]) {
        $errorResponse = $errorResponse['error']
    }
    $values = @(
        $errorResponse['code']
        foreach ($detail in $errorResponse['details']) {
            if ($detail -is [System.Collections.IDictionary]) { $detail['code'] }
        }
    )
    $codes = $values |
        Where-Object { $_ -is [string] -and $_ -cmatch '^[A-Za-z][A-Za-z0-9._-]{0,63}$' } |
        Select-Object -Unique -First 8
    $fields = @(
        'applicationCategory', 'applicationPackages', 'fileName', 'fileStatus', 'minimumDirectXVersion',
        'minimumSystemRam', 'targetDeviceFamilies', 'listings', 'pricing', 'releaseNotes', 'packageDeliveryOptions',
        'packageRollout', 'mandatoryUpdateEffectiveDate', 'targetPublishDate', 'notesForCertification', 'trailers'
    ) | Where-Object { $Body -match ('\b' + $_ + '\b') }
    if ($codes) { "codes $($codes -join ', ')" }
    if ($fields) { "fields $($fields -join ', ')" }

    $publicKey = $env:MH_STORE_DIAGNOSTIC_PUBLIC_KEY
    $message = [string]$errorResponse['message']
    if ($publicKey -and $message) {
        $rsa = [Security.Cryptography.RSA]::Create()
        try {
            if ($publicKey.Length -gt 1024) { throw 'Public key is too long.' }
            $keyBytes = [Convert]::FromBase64String($publicKey)
            $bytesRead = 0
            $rsa.ImportSubjectPublicKeyInfo($keyBytes, [ref]$bytesRead)
            if ($bytesRead -ne $keyBytes.Length -or $rsa.KeySize -notin 2048,3072,4096) {
                throw 'Use a 2048-, 3072-, or 4096-bit RSA public key.'
            }
            $bytes = [Text.Encoding]::UTF8.GetBytes($message)
            $limit = $rsa.KeySize / 8 - 66
            if ($bytes.Length -gt $limit) { $bytes = [byte[]]$bytes[0..($limit - 1)] }
            $encrypted = $rsa.Encrypt($bytes, [Security.Cryptography.RSAEncryptionPadding]::OaepSHA256)
            Write-Host ('STORE_VALIDATION_ENCRYPTED=' + [Convert]::ToBase64String($encrypted))
        } catch {
            Write-Warning 'Could not encrypt the Store validation message with the supplied public key.'
        } finally {
            $rsa.Dispose()
        }
    }
}

function Invoke-StoreHttp {
    param($Client, [string]$Method, [uri]$Uri, [string]$Operation, $Content, [string]$Token)

    $request = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::new($Method), $Uri)
    if ($Content) { $request.Content = $Content }
    if ($Token) { $request.Headers.Authorization = [Net.Http.Headers.AuthenticationHeaderValue]::new('Bearer', $Token) }
    try {
        try { $response = $Client.SendAsync($request).GetAwaiter().GetResult() }
        catch { throw "$Operation failed to reach Microsoft." }
        try {
            if (!$response.IsSuccessStatusCode) {
                $detail = ''
                if ($Operation -like 'Store PUT /submissions/*') {
                    $body = $response.Content.ReadAsStringAsync().GetAwaiter().GetResult()
                    $summary = @(Get-StoreUpdateError $body)
                    if ($summary.Count) { $detail = " ($($summary -join '; '))" }
                }
                throw "$Operation returned HTTP $([int]$response.StatusCode)$detail."
            }
            if ($Operation -cne 'Upload package') {
                $body = $response.Content.ReadAsStringAsync().GetAwaiter().GetResult()
                if ($body) { $body | ConvertFrom-Json -AsHashtable }
            }
        } finally {
            $response.Dispose()
        }
    } finally {
        $request.Dispose()
    }
}

function Assert-StoreAppIdentity {
    param([System.Collections.IDictionary]$Application)

    if ($Application.id -cne $script:StoreId -or $Application.packageIdentityName -cne $script:StoreIdentity -or
        $Application.publisherName -cne $script:StorePublisher) {
        throw 'Partner Center returned a different app identity.'
    }
}

function New-StoreHttpClient {
    $handler = [Net.Http.HttpClientHandler]::new()
    $handler.AllowAutoRedirect = $false
    $client = [Net.Http.HttpClient]::new($handler)
    $client.Timeout = [TimeSpan]::FromMinutes(15)
    $client
}

function Get-StoreAccessToken {
    param([Net.Http.HttpClient]$Client)

    $tenant = $env:MH_STORE_TENANT_ID
    $clientId = $env:MH_STORE_CLIENT_ID
    $secret = $env:MH_STORE_CLIENT_SECRET
    $identifier = [guid]::Empty
    if (!$secret -or ![guid]::TryParse($tenant, [ref]$identifier) -or ![guid]::TryParse($clientId, [ref]$identifier)) {
        throw 'Set MH_STORE_TENANT_ID, MH_STORE_CLIENT_ID, and MH_STORE_CLIENT_SECRET for the Partner Center service principal.'
    }
    $credentials = [System.Collections.Generic.Dictionary[string,string]]::new()
    $credentials.Add('grant_type','client_credentials')
    $credentials.Add('client_id',$clientId)
    $credentials.Add('client_secret',$secret)
    $credentials.Add('resource',$script:StoreOrigin)
    $token = (Invoke-StoreHttp $Client POST "https://login.microsoftonline.com/$tenant/oauth2/token" 'Store authentication' ([Net.Http.FormUrlEncodedContent]::new($credentials))).access_token
    if (!$token) { throw 'Microsoft Entra ID did not return a Store access token.' }
    $token
}

function Test-PartnerCenterStoreAccess {
    $client = New-StoreHttpClient
    try {
        $token = Get-StoreAccessToken $client
        $app = Invoke-StoreHttp $client GET $script:StoreAppUrl 'Read the Partner Center listing' $null $token
        Assert-StoreAppIdentity $app
        @{ appId = $script:StoreId; readAccess = $true }
    } finally {
        $client.Dispose()
    }
}

function Invoke-PartnerCenterStoreSubmission {
    param([hashtable]$Package, [string]$ReceiptPath, [string]$MandatoryAfterUtc, [string]$WhatsNew)

    $directory = Split-Path -Parent $ReceiptPath
    [IO.Directory]::CreateDirectory($directory) | Out-Null
    $lock = [IO.File]::Open("$ReceiptPath.lock", [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
    $client = $null
    try {
        $client = New-StoreHttpClient
        $token = Get-StoreAccessToken $client
        $api = {
            param($Method, $Suffix, $Body)
            $content = if ($null -ne $Body) { [Net.Http.StringContent]::new(($Body | ConvertTo-Json -Compress -Depth 100), [Text.Encoding]::UTF8, 'application/json') }
            Invoke-StoreHttp $client $Method "$script:StoreAppUrl$Suffix" "Store $Method $Suffix" $content $token
        }
        $upload = {
            param($Location, $Archive)
            $uri = [uri]$Location
            if (!$uri.IsAbsoluteUri -or $uri.Scheme -cne 'https' -or $uri.Port -ne 443 -or $uri.UserInfo -or
                $uri.Host -notmatch '^[a-z0-9]+\.blob\.core\.windows\.net$' -or !$uri.Query) {
                throw 'Partner Center returned an invalid upload URL.'
            }
            $stream = [IO.File]::OpenRead($Archive)
            try {
                $content = [Net.Http.StreamContent]::new($stream)
                $content.Headers.ContentType = [Net.Http.Headers.MediaTypeHeaderValue]::new('application/zip')
                # Azure's signed blob PUT requires this request header.
                $client.DefaultRequestHeaders.Add('x-ms-blob-type', 'BlockBlob')
                try { Invoke-StoreHttp $client PUT $uri 'Upload package' $content }
                finally { [void]$client.DefaultRequestHeaders.Remove('x-ms-blob-type') }
            } finally {
                $stream.Dispose()
            }
        }
        Invoke-StoreSubmission $Package $ReceiptPath $api $upload $MandatoryAfterUtc $WhatsNew
    } finally {
        if ($null -ne $client) { $client.Dispose() }
        $lock.Dispose()
    }
}

Export-ModuleMember -Function Read-StoreAppx, Invoke-StoreSubmission, Invoke-PartnerCenterStoreSubmission, Test-PartnerCenterStoreAccess
