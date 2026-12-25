<#
.SYNOPSIS
  Official Windows PowerShell installer for the Shiki CLI (Windows x86_64, no Administrator required).

.DESCRIPTION
  Downloads the official Shiki Windows release ZIP and SHA256SUMS.txt, verifies the SHA-256 digest
  and archive member table before extraction (fail-closed), optionally verifies GitHub Artifact
  Attestation via `gh`, atomically swaps the bundle into the user-local toolchain directory
  (%LOCALAPPDATA%\Shiki\toolchain), and updates the User PATH.

.EXAMPLE
  irm https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.ps1 | iex

.EXAMPLE
  .\install.ps1 -Version vX.Y.Z -InstallDir "$env:LOCALAPPDATA\Shiki\toolchain"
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

Add-Type -AssemblyName System.IO.Compression.FileSystem

$ManagedMarker = '.shiki-managed'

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

function Test-ValidBaseUrl {
    param([string]$Value)
    if ([string]::IsNullOrWhiteSpace($Value)) { return $false }
    if ($Value -match "[\s\r\n]") { return $false }
    $uri = $null
    if (-not [Uri]::TryCreate($Value, [UriKind]::Absolute, [ref]$uri)) { return $false }
    if (-not [string]::IsNullOrEmpty($uri.UserInfo)) { return $false }
    if ($uri.Scheme -ceq 'https') {
        return -not [string]::IsNullOrWhiteSpace($uri.Host)
    }
    if ($uri.Scheme -ceq 'http') {
        $h = $uri.Host.ToLowerInvariant()
        return $h -in @('127.0.0.1', 'localhost', '::1', '[::1]')
    }
    return $false
}

function Test-TrustedGitHubOrigin {
    param([string]$Url)
    $uri = $null
    if (-not [Uri]::TryCreate($Url, [UriKind]::Absolute, [ref]$uri)) { return $false }
    if ($uri.Scheme -cne 'https') { return $false }
    if (-not [string]::IsNullOrEmpty($uri.UserInfo)) { return $false }
    if ($uri.Port -ne 443) { return $false }
    $h = $uri.Host.ToLowerInvariant()
    return $h -in @('github.com', 'api.github.com')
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

function Resolve-RedirectHop {
    param(
        [Parameter(Mandatory = $true)][string]$Url,
        [Parameter(Mandatory = $true)][string]$Method,
        [string]$AuthToken = ''
    )
    $req = [System.Net.HttpWebRequest]::Create($Url)
    $req.Method = $Method
    $req.AllowAutoRedirect = $false
    $req.UserAgent = 'shiki-installer'
    if (-not [string]::IsNullOrEmpty($AuthToken) -and (Test-TrustedGitHubOrigin -Url $Url)) {
        if ($AuthToken -match "[\r\n]") {
            throw "GITHUB_TOKEN / GH_TOKEN must not contain newline characters."
        }
        $req.Headers['Authorization'] = "Bearer $AuthToken"
    }

    $resp = $null
    try {
        $resp = $req.GetResponse()
        return [PSCustomObject]@{
            StatusCode  = [int]$resp.StatusCode
            Location    = $resp.Headers['Location']
            ResponseUri = $resp.ResponseUri.AbsoluteUri
        }
    } catch [System.Net.WebException] {
        if ($null -ne $_.Exception.Response) {
            $resp = $_.Exception.Response
            return [PSCustomObject]@{
                StatusCode  = [int]$resp.StatusCode
                Location    = $resp.Headers['Location']
                ResponseUri = $resp.ResponseUri.AbsoluteUri
            }
        }
        throw "Failed to request ${Url}: $($_.Exception.Message)"
    } finally {
        if ($null -ne $resp) {
            $resp.Dispose()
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
    for ($hop = 0; $hop -lt 5; $hop++) {
        $probe = Resolve-RedirectHop -Url $currentUrl -Method 'HEAD' -AuthToken $AuthToken
        if ($probe.StatusCode -in @(301, 302, 303, 307, 308) -and -not [string]::IsNullOrWhiteSpace($probe.Location)) {
            $currentUrl = [Uri]::new([Uri]$currentUrl, $probe.Location).AbsoluteUri
            continue
        }
        break
    }

    $headers = @{ 'User-Agent' = 'shiki-installer' }
    if (-not [string]::IsNullOrEmpty($AuthToken) -and (Test-TrustedGitHubOrigin -Url $currentUrl)) {
        if ($AuthToken -match "[\r\n]") {
            throw "GITHUB_TOKEN / GH_TOKEN must not contain newline characters."
        }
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

    for ($hop = 0; $hop -lt 5; $hop++) {
        $probe = Resolve-RedirectHop -Url $currentUrl -Method 'GET' -AuthToken $AuthToken
        if ($probe.StatusCode -in @(301, 302, 303, 307, 308) -and -not [string]::IsNullOrWhiteSpace($probe.Location)) {
            $currentUrl = [Uri]::new([Uri]$currentUrl, $probe.Location).AbsoluteUri
            if ($currentUrl -match '/tag/([^/?#]+)') {
                return ConvertTo-ValidatedVersion -Value $Matches[1]
            }
            continue
        }
        if ($probe.ResponseUri -match '/tag/([^/?#]+)') {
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

function Assert-SafeZipArchive {
    param(
        [Parameter(Mandatory = $true)][string]$ArchivePath,
        [Parameter(Mandatory = $true)][string]$ExpectedStem
    )
    $prefix = "$ExpectedStem/"
    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    $hasBinary = $false

    $zip = [System.IO.Compression.ZipFile]::OpenRead($ArchivePath)
    try {
        if ($zip.Entries.Count -eq 0) {
            throw "Release archive '$ArchivePath' is empty."
        }
        foreach ($entry in $zip.Entries) {
            $name = $entry.FullName
            if ([string]::IsNullOrEmpty($name) -or $name.Contains('\') -or $name.StartsWith('/') -or $name.Contains(':') -or $name.Contains([char]0)) {
                throw "Unsafe archive member path rejected: '$name'."
            }
            $parts = @($name.Split('/') | Where-Object { $_ -ne '' })
            if ($parts.Length -eq 0) {
                throw "Empty archive member path rejected: '$name'."
            }
            foreach ($part in $parts) {
                if ($part -eq '..' -or $part -eq '.') {
                    throw "Archive member path traversal rejected: '$name'."
                }
            }
            if ($name -cne $ExpectedStem -and $name -cne $prefix -and -not $name.StartsWith($prefix, [System.StringComparison]::Ordinal)) {
                throw "Unexpected archive root for member '$name' (expected '$prefix')."
            }

            $norm = $name.TrimEnd('/')
            if (-not $seen.Add($norm)) {
                throw "Duplicate archive member rejected: '$name'."
            }

            # Reject Unix symlinks (mode nibble 10 / 0xA) and non-regular/non-dir special modes
            # without casting negative signed Int32 values to uint32 (bit 31 is set for regular files).
            $unixType = ($entry.ExternalAttributes -shr 28) -band 15
            if ($unixType -eq 10) {
                throw "Symlink archive member rejected: '$name'."
            }
            if ($unixType -notin @(0, 4, 8)) {
                throw "Special file archive member rejected: '$name' (mode type $unixType)."
            }

            if ($name -ceq "${prefix}shiki.exe") {
                if ($entry.Length -le 0) {
                    throw "Archive entry '${prefix}shiki.exe' is empty."
                }
                $hasBinary = $true
            }
        }
    } finally {
        $zip.Dispose()
    }

    if (-not $hasBinary) {
        throw "Archive is missing expected executable '${prefix}shiki.exe'."
    }
}

function Assert-SafeInstallDir {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) {
        return
    }
    $item = Get-Item -LiteralPath $Path -Force
    if (-not $item.PSIsContainer) {
        throw "Refusing to overwrite existing non-directory at '$Path'."
    }
    if (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Refusing to overwrite existing symlink or junction at '$Path'."
    }
    $children = @(Get-ChildItem -LiteralPath $Path -Force)
    if ($children.Count -eq 0) {
        return
    }
    $markerPath = Join-Path $Path $ManagedMarker
    if (Test-Path -LiteralPath $markerPath -PathType Leaf) {
        return
    }
    $hasLib = Test-Path -LiteralPath (Join-Path $Path 'lib\shiki') -PathType Container
    $hasExe = (Test-Path -LiteralPath (Join-Path $Path 'shiki.exe') -PathType Leaf) -or (Test-Path -LiteralPath (Join-Path $Path 'bin\shiki.exe') -PathType Leaf)
    if ($hasLib -and $hasExe) {
        return
    }
    throw "Refusing to overwrite non-empty directory '$Path' that does not look like a managed Shiki installation (missing '$ManagedMarker' or Shiki bundle layout). Choose an empty directory or remove it manually."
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
if (-not (Test-ValidBaseUrl -Value $BaseUrl)) {
    throw "Invalid -BaseUrl '$BaseUrl': expected https:// URL (or http://127.0.0.1 / http://localhost for local testing)."
}

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        # Keep the managed toolchain separate from %LOCALAPPDATA%\Shiki runtime/test caches.
        $InstallDir = Join-Path (Join-Path $env:LOCALAPPDATA 'Shiki') 'toolchain'
    } elseif (-not [string]::IsNullOrWhiteSpace($HOME)) {
        $InstallDir = Join-Path (Join-Path $HOME '.shiki') 'toolchain'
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

Assert-SafeInstallDir -Path $InstallDir

$archiveStem = "shiki-$($resolved.Version)-$target"
$archiveName = "$archiveStem.zip"
$archiveUrl = "$BaseUrl/download/$($resolved.Tag)/$archiveName"
$checksumsUrl = "$BaseUrl/download/$($resolved.Tag)/SHA256SUMS.txt"

$guid = [Guid]::NewGuid().ToString('N')
$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) "shiki-install-$guid"
$stageDir = $null
$backupDir = $null
$swapState = 'none'

function Invoke-RollbackSwap {
    if ($script:swapState -ne 'backed_up') { return }
    if ($null -eq $script:backupDir -or -not (Test-Path -LiteralPath $script:backupDir)) { return }
    try {
        if (-not (Test-Path -LiteralPath $script:InstallDir)) {
            Move-Item -LiteralPath $script:backupDir -Destination $script:InstallDir -Force
            if (Test-Path -LiteralPath $script:InstallDir) {
                $script:swapState = 'none'
                $script:backupDir = $null
                Write-Warning "Restored previous Shiki installation at '$script:InstallDir'."
                return
            }
        }
    } catch {
        # Leave backup intact and report recovery path below.
    }
    Write-Warning "CRITICAL: failed to roll back previous installation to '$script:InstallDir'; backup preserved at '$script:backupDir'."
}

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

    Assert-SafeZipArchive -ArchivePath $archivePath -ExpectedStem $archiveStem
    Expand-Archive -Path $archivePath -DestinationPath $extractDir -Force

    $extractRoot = Join-Path $extractDir $archiveStem
    $extractedExe = Join-Path $extractRoot 'shiki.exe'
    if (-not (Test-Path -LiteralPath $extractedExe -PathType Leaf)) {
        throw "Extracted archive is missing executable binary '$archiveStem\shiki.exe'."
    }
    if ((Get-Item -LiteralPath $extractedExe).Length -le 0) {
        throw "Extracted binary '$extractedExe' is empty."
    }
    $reparseEntries = @(Get-ChildItem -LiteralPath $extractRoot -Recurse -Force | Where-Object { ($_.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0 })
    if ($reparseEntries.Count -gt 0) {
        throw "Disallowed symlink or reparse point found in extracted archive: '$($reparseEntries[0].FullName)'."
    }

    New-Item -ItemType Directory -Path $installParent -Force | Out-Null
    $stageDir = Join-Path $installParent ".shiki-install-$guid"
    New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
    Copy-Item -Path (Join-Path $extractRoot '*') -Destination $stageDir -Recurse -Force
    if (-not (Test-Path -LiteralPath (Join-Path $stageDir 'shiki.exe') -PathType Leaf)) {
        throw "Staged installation is missing shiki.exe."
    }
    @(
        'schema=1'
        "version=$($resolved.Version)"
        "target=$target"
    ) | Set-Content -LiteralPath (Join-Path $stageDir $ManagedMarker) -Encoding UTF8

    Assert-SafeInstallDir -Path $InstallDir

    if (Test-Path -LiteralPath $InstallDir) {
        $backupDir = Join-Path $installParent ".shiki-backup-$guid"
        Move-Item -LiteralPath $InstallDir -Destination $backupDir -Force
        $swapState = 'backed_up'

        Move-Item -LiteralPath $stageDir -Destination $InstallDir -Force
        $stageDir = $null

        $liveOk = (Test-Path -LiteralPath $InstallDir -PathType Container) `
            -and (Test-Path -LiteralPath (Join-Path $InstallDir 'shiki.exe') -PathType Leaf) `
            -and (Test-Path -LiteralPath (Join-Path $InstallDir $ManagedMarker) -PathType Leaf)
        if (-not $liveOk) {
            throw "Post-swap verification failed for '$InstallDir'."
        }
        $swapState = 'swapped'

        if ($null -ne $backupDir -and (Test-Path -LiteralPath $backupDir)) {
            Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
            $backupDir = $null
        }
    } else {
        Move-Item -LiteralPath $stageDir -Destination $InstallDir -Force
        $stageDir = $null
        $swapState = 'swapped'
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
    if ($swapState -eq 'backed_up') {
        Invoke-RollbackSwap
    }
    if ($null -ne $stageDir -and (Test-Path -LiteralPath $stageDir)) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
