<#
.SYNOPSIS
  Official Windows PowerShell installer for the Shiki CLI (Windows x86_64, no Administrator required).

.DESCRIPTION
  Downloads the official Shiki Windows release ZIP and SHA256SUMS.txt, verifies the SHA-256 digest
  before extraction (fail-closed), optionally verifies GitHub Artifact Attestation via `gh`,
  atomically swaps the bundle into the user-local install directory, and updates the User PATH.

.EXAMPLE
  irm https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.ps1 | iex

.EXAMPLE
  .\install.ps1 -Version v0.10.0 -InstallDir "$env:LOCALAPPDATA\Shiki"
#>
[CmdletBinding()]
param(
    [string]$Version = $env:SHIKI_VERSION,
    [string]$InstallDir = $env:SHIKI_INSTALL_DIR,
    [string]$BaseUrl = $env:SHIKI_RELEASE_BASE_URL,
    [string]$Repo = $env:SHIKI_REPO,
    [string]$Token = $(if ($env:GITHUB_TOKEN) { $env:GITHUB_TOKEN } else { $env:GH_TOKEN }),
    [switch]$VerifyAttestation,
    [switch]$NoModifyPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    # PowerShell 7+ on modern .NET manages TLS versions automatically.
}

function ConvertTo-StrictBool {
    param(
        [string]$Value,
        [string]$Name
    )
    if ([string]::IsNullOrWhiteSpace($Value)) { return $false }
    switch ($Value.Trim().ToLowerInvariant()) {
        { $_ -in @('1', 'true', 'yes') } { return $true }
        { $_ -in @('0', 'false', 'no') } { return $false }
        default { throw "Invalid boolean value for ${Name}: '$Value' (expected true/false/1/0)." }
    }
}

function Test-ValidRepo {
    param([string]$Value)
    if ([string]::IsNullOrWhiteSpace($Value)) { return $false }
    if ($Value -cnotmatch '\A[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+\z') { return $false }
    $parts = $Value.Split('/')
    return ($parts.Length -eq 2) -and ($parts[0] -notin @('.', '..')) -and ($parts[1] -notin @('.', '..'))
}

function ConvertTo-ValidatedVersion {
    param([string]$Value)
    if ([string]::IsNullOrEmpty($Value)) {
        throw "Version must not be empty."
    }
    if ($Value -cnotmatch '\Av?((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))\z') {
        throw "Invalid version '$Value': expected vX.Y.Z (for example v0.10.0) or 'latest'."
    }
    $clean = $Matches[1]
    return [PSCustomObject]@{
        Version = $clean
        Tag     = "v$clean"
    }
}

function Get-WindowsTarget {
    $arch = $env:PROCESSOR_ARCHITECTURE
    if ([string]::IsNullOrWhiteSpace($arch)) {
        try {
            $arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
        } catch {
            $arch = ''
        }
    }
    switch ($arch.ToUpperInvariant()) {
        'AMD64' { return 'x86_64-pc-windows-msvc' }
        'X64'   { return 'x86_64-pc-windows-msvc' }
        default {
            throw "Unsupported Windows architecture '$arch'. Official Windows releases currently support x86_64 (x86_64-pc-windows-msvc)."
        }
    }
}

function Invoke-DownloadFile {
    param(
        [Parameter(Mandatory = $true)][string]$Url,
        [Parameter(Mandatory = $true)][string]$OutFile,
        [string]$AuthToken = ''
    )
    $currentUrl = $Url
    $initialHost = ([Uri]$currentUrl).Host
    if (-not [string]::IsNullOrEmpty($AuthToken)) {
        if ($AuthToken -match "[\r\n]") {
            throw "GITHUB_TOKEN / GH_TOKEN must not contain newline characters."
        }
        for ($hop = 0; $hop -lt 5; $hop++) {
            if (([Uri]$currentUrl).Host -ne $initialHost) {
                break
            }
            $req = [System.Net.HttpWebRequest]::Create($currentUrl)
            $req.Method = 'HEAD'
            $req.AllowAutoRedirect = $false
            $req.UserAgent = 'shiki-installer'
            $req.Headers['Authorization'] = "Bearer $AuthToken"
            $resp = $null
            try {
                $resp = $req.GetResponse()
                $statusCode = [int]$resp.StatusCode
                $location = $resp.Headers['Location']
            } catch [System.Net.WebException] {
                if ($null -ne $_.Exception.Response) {
                    $resp = $_.Exception.Response
                    $statusCode = [int]$resp.StatusCode
                    $location = $resp.Headers['Location']
                } else {
                    break
                }
            } finally {
                if ($null -ne $resp) { $resp.Dispose() }
            }
            if ($statusCode -in @(301, 302, 303, 307, 308) -and -not [string]::IsNullOrWhiteSpace($location)) {
                $currentUrl = [Uri]::new([Uri]$currentUrl, $location).AbsoluteUri
                continue
            }
            break
        }
    }

    $headers = @{ 'User-Agent' = 'shiki-installer' }
    if (-not [string]::IsNullOrEmpty($AuthToken) -and ([Uri]$currentUrl).Host -eq $initialHost) {
        $headers['Authorization'] = "Bearer $AuthToken"
    }
    $invokeParams = @{
        Uri         = $currentUrl
        OutFile     = $OutFile
        Headers     = $headers
        ErrorAction = 'Stop'
    }
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        $invokeParams['UseBasicParsing'] = $true
    }
    Invoke-WebRequest @invokeParams | Out-Null
}

function Resolve-LatestReleaseTag {
    param(
        [Parameter(Mandatory = $true)][string]$ReleasesBaseUrl,
        [string]$AuthToken = ''
    )
    $currentUrl = "$ReleasesBaseUrl/latest"
    $initialHost = ([Uri]$currentUrl).Host

    for ($hop = 0; $hop -lt 5; $hop++) {
        $req = [System.Net.HttpWebRequest]::Create($currentUrl)
        $req.Method = 'GET'
        $req.AllowAutoRedirect = $false
        $req.UserAgent = 'shiki-installer'
        if (-not [string]::IsNullOrEmpty($AuthToken) -and ([Uri]$currentUrl).Host -eq $initialHost) {
            if ($AuthToken -match "[\r\n]") {
                throw "GITHUB_TOKEN / GH_TOKEN must not contain newline characters."
            }
            $req.Headers['Authorization'] = "Bearer $AuthToken"
        }

        $resp = $null
        try {
            $resp = $req.GetResponse()
            $statusCode = [int]$resp.StatusCode
            $location = $resp.Headers['Location']
            $responseUri = $resp.ResponseUri.AbsoluteUri
        } catch [System.Net.WebException] {
            if ($null -ne $_.Exception.Response) {
                $resp = $_.Exception.Response
                $statusCode = [int]$resp.StatusCode
                $location = $resp.Headers['Location']
                $responseUri = $resp.ResponseUri.AbsoluteUri
            } else {
                throw "Failed to query latest release at ${currentUrl}: $($_.Exception.Message)"
            }
        } finally {
            if ($null -ne $resp) {
                $resp.Dispose()
            }
        }

        if ($statusCode -in @(301, 302, 303, 307, 308) -and -not [string]::IsNullOrWhiteSpace($location)) {
            $nextUri = [Uri]::new([Uri]$currentUrl, $location).AbsoluteUri
            $currentUrl = $nextUri
            if ($currentUrl -match '/tag/([^/?#]+)') {
                return ConvertTo-ValidatedVersion -Value $Matches[1]
            }
            continue
        }

        if ($responseUri -match '/tag/([^/?#]+)') {
            return ConvertTo-ValidatedVersion -Value $Matches[1]
        }
        break
    }

    throw "Could not resolve latest release tag from $ReleasesBaseUrl/latest (final URL: $currentUrl). Pass -Version vX.Y.Z explicitly."
}

function Find-ExpectedSha256 {
    param(
        [Parameter(Mandatory = $true)][string]$ChecksumsPath,
        [Parameter(Mandatory = $true)][string]$ArchiveName
    )
    $found = @()
    foreach ($rawLine in (Get-Content -Path $ChecksumsPath -Encoding UTF8)) {
        $line = $rawLine.TrimEnd("`r", "`n")
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        if ($line -cmatch '\A([0-9a-fA-F]{64})[ \t]+\*?(.+)\z') {
            $digest = $Matches[1].ToLowerInvariant()
            $name = $Matches[2]
            if ($name -ceq $ArchiveName) {
                $found += $digest
            }
        }
    }
    if ($found.Count -ne 1) {
        throw "Missing or ambiguous SHA-256 entry for '$ArchiveName' in SHA256SUMS.txt (matched $($found.Count) entries)."
    }
    return $found[0]
}

function Add-UserPathEntry {
    param([Parameter(Mandatory = $true)][string]$Directory)
    $normalizedTarget = $Directory.TrimEnd('\')
    $currentUserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $entries = @()
    if (-not [string]::IsNullOrWhiteSpace($currentUserPath)) {
        $entries = @($currentUserPath.Split(';') | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    }
    $alreadyPresent = $false
    foreach ($entry in $entries) {
        if ($entry.Trim().TrimEnd('\').Equals($normalizedTarget, [System.StringComparison]::OrdinalIgnoreCase)) {
            $alreadyPresent = $true
            break
        }
    }
    if (-not $alreadyPresent) {
        $updated = ($entries + $normalizedTarget) -join ';'
        [Environment]::SetEnvironmentVariable('Path', $updated, 'User')
        Write-Host "Added '$normalizedTarget' to User PATH."
    }

    $sessionEntries = @($env:Path.Split(';') | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $inSession = $false
    foreach ($entry in $sessionEntries) {
        if ($entry.Trim().TrimEnd('\').Equals($normalizedTarget, [System.StringComparison]::OrdinalIgnoreCase)) {
            $inSession = $true
            break
        }
    }
    if (-not $inSession) {
        $env:Path = "$normalizedTarget;$env:Path"
    }
}

if ([string]::IsNullOrWhiteSpace($Repo)) {
    $Repo = 'ks250206/shiki-lang'
}
if (-not (Test-ValidRepo -Value $Repo)) {
    throw "Invalid -Repo '$Repo': expected owner/name."
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = 'latest'
}
if ([string]::IsNullOrWhiteSpace($BaseUrl)) {
    $BaseUrl = "https://github.com/$Repo/releases"
}
$BaseUrl = $BaseUrl.TrimEnd('/')

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $InstallDir = Join-Path $env:LOCALAPPDATA 'Shiki'
    } elseif (-not [string]::IsNullOrWhiteSpace($HOME)) {
        $InstallDir = Join-Path $HOME '.shiki'
    } else {
        throw "Could not determine user-local install directory; pass -InstallDir explicitly."
    }
}
$InstallDir = [System.IO.Path]::GetFullPath($InstallDir).TrimEnd('\')
$installParent = Split-Path -Path $InstallDir -Parent
if ([string]::IsNullOrWhiteSpace($installParent)) {
    throw "Refusing to install into root path '$InstallDir'."
}

$doVerifyAttestation = $VerifyAttestation.IsPresent -or (ConvertTo-StrictBool -Value $env:SHIKI_VERIFY_ATTESTATION -Name 'SHIKI_VERIFY_ATTESTATION')
$skipPathUpdate = $NoModifyPath.IsPresent -or (ConvertTo-StrictBool -Value $env:SHIKI_NO_MODIFY_PATH -Name 'SHIKI_NO_MODIFY_PATH')

$target = Get-WindowsTarget

if ($Version -ceq 'latest') {
    $resolved = Resolve-LatestReleaseTag -ReleasesBaseUrl $BaseUrl -AuthToken $Token
} else {
    $resolved = ConvertTo-ValidatedVersion -Value $Version
}

$archiveStem = "shiki-$($resolved.Version)-$target"
$archiveName = "$archiveStem.zip"
$archiveUrl = "$BaseUrl/download/$($resolved.Tag)/$archiveName"
$checksumsUrl = "$BaseUrl/download/$($resolved.Tag)/SHA256SUMS.txt"

$guid = [Guid]::NewGuid().ToString('N')
$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) "shiki-install-$guid"
$stageDir = $null
$backupDir = $null

try {
    New-Item -ItemType Directory -Path $tempDir -Force | Out-Null
    $checksumsPath = Join-Path $tempDir 'SHA256SUMS.txt'
    $archivePath = Join-Path $tempDir $archiveName
    $extractDir = Join-Path $tempDir 'extract'

    Write-Host "Downloading Shiki $($resolved.Tag) ($target)..."
    Invoke-DownloadFile -Url $checksumsUrl -OutFile $checksumsPath -AuthToken $Token
    Invoke-DownloadFile -Url $archiveUrl -OutFile $archivePath -AuthToken $Token

    $expectedSha = Find-ExpectedSha256 -ChecksumsPath $checksumsPath -ArchiveName $archiveName
    $actualSha = (Get-FileHash -Path $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualSha -cne $expectedSha) {
        throw "SHA-256 mismatch for ${archiveName}: expected $expectedSha, got $actualSha."
    }
    Write-Host "Verified SHA-256 checksum: $actualSha"

    if ($doVerifyAttestation) {
        if ($null -eq (Get-Command gh -ErrorAction SilentlyContinue)) {
            throw "-VerifyAttestation requested, but GitHub CLI (gh) was not found on PATH."
        }
        Write-Host "Verifying GitHub Artifact Attestation for $archiveName..."
        & gh attestation verify $archivePath `
            --repo $Repo `
            --signer-workflow "$Repo/.github/workflows/release.yml" `
            --source-ref "refs/tags/$($resolved.Tag)"
        if ($LASTEXITCODE -ne 0) {
            throw "GitHub Artifact Attestation verification failed for $archiveName (exit code $LASTEXITCODE)."
        }
    }

    Expand-Archive -Path $archivePath -DestinationPath $extractDir -Force
    $extractRoot = Join-Path $extractDir $archiveStem
    $extractedExe = Join-Path $extractRoot 'shiki.exe'
    if (-not (Test-Path -Path $extractedExe -PathType Leaf)) {
        throw "Extracted archive is missing executable binary '$archiveStem\shiki.exe'."
    }
    if ((Get-Item -Path $extractedExe).Length -le 0) {
        throw "Extracted binary '$extractedExe' is empty."
    }

    New-Item -ItemType Directory -Path $installParent -Force | Out-Null
    $stageDir = Join-Path $installParent ".shiki-install-$guid"
    New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
    Copy-Item -Path (Join-Path $extractRoot '*') -Destination $stageDir -Recurse -Force
    if (-not (Test-Path -Path (Join-Path $stageDir 'shiki.exe') -PathType Leaf)) {
        throw "Staged installation is missing shiki.exe."
    }

    if (Test-Path -Path $InstallDir) {
        $backupDir = Join-Path $installParent ".shiki-backup-$guid"
        Move-Item -Path $InstallDir -Destination $backupDir -Force
        try {
            Move-Item -Path $stageDir -Destination $InstallDir -Force
            $stageDir = $null
        } catch {
            if (Test-Path -Path $backupDir) {
                Move-Item -Path $backupDir -Destination $InstallDir -Force -ErrorAction SilentlyContinue
                $backupDir = $null
            }
            throw
        }
        if ($null -ne $backupDir -and (Test-Path -Path $backupDir)) {
            Remove-Item -Path $backupDir -Recurse -Force -ErrorAction SilentlyContinue
            $backupDir = $null
        }
    } else {
        Move-Item -Path $stageDir -Destination $InstallDir -Force
        $stageDir = $null
    }

    if (-not $skipPathUpdate) {
        Add-UserPathEntry -Directory $InstallDir
    }

    Write-Host ""
    Write-Host "Installed Shiki $($resolved.Tag) to $InstallDir"
    if ($skipPathUpdate) {
        Write-Host "Add '$InstallDir' to your PATH to invoke 'shiki' directly."
    } else {
        Write-Host "Open a new terminal and run 'shiki --version --verbose' to verify."
    }
    if (-not $doVerifyAttestation) {
        Write-Host "Tip: to also verify GitHub Artifact Attestation (SLSA build provenance), re-run with -VerifyAttestation or use 'gh attestation verify'."
    }
} finally {
    if ($null -ne $stageDir -and (Test-Path -Path $stageDir)) {
        Remove-Item -Path $stageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    if ($null -ne $backupDir -and (Test-Path -Path $backupDir)) {
        Remove-Item -Path $backupDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -Path $tempDir) {
        Remove-Item -Path $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
