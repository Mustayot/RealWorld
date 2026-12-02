#Requires -Version 5.1
<#
.SYNOPSIS
    Restore one archived asset by its MANIFEST asset_id and verify its SHA-256.

.DESCRIPTION
    Resolves regular archive_path entries, DEDUP content-addressed entries, and
    members in ZIP or 7z packages. Archive members are streamed to a private
    temporary file, checked against MANIFEST.jsonl, then copied to Destination.
    The archive root is discovered by walking parents for archive\MANIFEST.jsonl;
    use -ArchiveRoot when this checkout is outside the RealWorld directory tree.

.EXAMPLE
    pwsh -File scripts\resolve_archived_asset.ps1 -AssetId A041586 -Destination .tmp\g4-protocol.md

.EXAMPLE
    pwsh -File scripts\resolve_archived_asset.ps1 -AssetId A041588 -ArchiveRoot D:\AI\RealWorld\archive -Destination .tmp\g4-parameters.md
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^A[0-9]{6}$')]
    [string] $AssetId,

    [Parameter(Mandatory = $true)]
    [string] $Destination,

    [string] $ArchiveRoot
)

$ErrorActionPreference = 'Stop'

function Get-CanonicalPath([string] $Path) {
    return [System.IO.Path]::GetFullPath($Path)
}

function Test-ContainedPath([string] $Root, [string] $Candidate) {
    $rootFull = (Get-CanonicalPath $Root).TrimEnd([System.IO.Path]::DirectorySeparatorChar, [System.IO.Path]::AltDirectorySeparatorChar)
    $candidateFull = Get-CanonicalPath $Candidate
    $prefix = $rootFull + [System.IO.Path]::DirectorySeparatorChar
    return $candidateFull.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)
}

function Resolve-ArchivePath([string] $Path, [string] $Root) {
    if (-not $Path.StartsWith('archive\', [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "MANIFEST archive_path is not a stored archive path: $Path"
    }
    $relative = $Path.Substring(8)
    if ([string]::IsNullOrWhiteSpace($relative)) {
        throw 'MANIFEST archive_path is empty.'
    }
    $resolved = Get-CanonicalPath (Join-Path $Root $relative)
    if (-not (Test-ContainedPath $Root $resolved)) {
        throw "Resolved source path escapes the archive root: $resolved"
    }
    if (-not (Test-Path -LiteralPath $resolved -PathType Leaf)) {
        throw "Archived asset bytes are missing: $resolved"
    }
    return $resolved
}

function Normalize-ArchiveMember([string] $Member) {
    if ([string]::IsNullOrWhiteSpace($Member) -or $Member.Contains([char]0) -or $Member.Contains('"')) {
        throw 'archive_member must be a non-empty relative path.'
    }
    $normalized = $Member.Replace('\', '/')
    if ($normalized.StartsWith('/') -or $normalized -match '^[A-Za-z]:' -or [System.IO.Path]::IsPathRooted($Member)) {
        throw "archive_member must be relative: $Member"
    }
    $segments = $normalized.Split('/')
    if ($segments | Where-Object { $_ -eq '' -or $_ -eq '.' -or $_ -eq '..' -or $_.Contains(':') }) {
        throw "archive_member contains an unsafe path segment: $Member"
    }
    return $normalized
}

function Copy-ExactLength([System.IO.Stream] $InputStream, [System.IO.Stream] $OutputStream, [long] $ExpectedBytes) {
    if ($ExpectedBytes -lt 0) { throw 'MANIFEST byte count must be non-negative.' }
    $buffer = New-Object byte[] (1024 * 1024)
    [long]$copied = 0
    while ($true) {
        $remainingPlusOne = $ExpectedBytes - $copied + 1
        $readSize = [int][Math]::Min([long]$buffer.Length, $remainingPlusOne)
        $count = $InputStream.Read($buffer, 0, $readSize)
        if ($count -eq 0) { break }
        $copied += $count
        if ($copied -gt $ExpectedBytes) {
            throw "Archive member exceeds its MANIFEST byte count ($ExpectedBytes)."
        }
        $OutputStream.Write($buffer, 0, $count)
    }
    if ($copied -ne $ExpectedBytes) {
        throw "Archive member length mismatch: expected $ExpectedBytes bytes, got $copied."
    }
}

function Get-PackageDigest([string] $ArchivePath, [string] $ArchivePathEntry, [string] $Root) {
    $sumsPath = Join-Path $Root 'SHA256SUMS'
    if (-not (Test-Path -LiteralPath $sumsPath -PathType Leaf)) {
        throw "Archive SHA256SUMS is missing: $sumsPath"
    }
    $digests = @(
        Get-Content -LiteralPath $sumsPath -Encoding UTF8 | ForEach-Object {
            if ($_ -match '^([0-9a-fA-F]{64})\s+(.+)$' -and $Matches[2] -ceq $ArchivePathEntry) {
                $Matches[1].ToLowerInvariant()
            }
        }
    )
    if ($digests.Count -ne 1) {
        throw "Expected exactly one SHA256SUMS digest for package '$ArchivePathEntry'; found $($digests.Count)."
    }
    $actual = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $digests[0]) {
        throw "Package hash mismatch for '$ArchivePathEntry': expected $($digests[0]), got $actual."
    }
    return $actual
}

function Quote-WindowsArgument([string] $Value) {
    if ($Value.Contains('"')) { throw 'Archive path contains an unsupported quote character.' }
    return '"' + $Value + '"'
}

function Extract-ArchiveMember([string] $PackagePath, [string] $Member, [long] $ExpectedBytes, [string] $TempPath) {
    $extension = [System.IO.Path]::GetExtension($PackagePath).ToLowerInvariant()
    $output = [System.IO.File]::Open($TempPath, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
    try {
        if ($extension -eq '.zip') {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [System.IO.Compression.ZipFile]::OpenRead($PackagePath)
            try {
                $matches = @($zip.Entries | Where-Object { $_.FullName.Replace('\', '/') -ceq $Member })
                if ($matches.Count -ne 1) {
                    throw "Expected exactly one ZIP member '$Member'; found $($matches.Count)."
                }
                if ([long]$matches[0].Length -ne $ExpectedBytes) {
                    throw "ZIP member length mismatch: expected $ExpectedBytes bytes, got $($matches[0].Length)."
                }
                $input = $matches[0].Open()
                try { Copy-ExactLength $input $output $ExpectedBytes } finally { $input.Dispose() }
            }
            finally { $zip.Dispose() }
            return
        }
        if ($extension -notin @('.7z', '.tar', '.tgz', '.gz')) {
            throw "Unsupported archive container extension: $extension"
        }
        $tar = Get-Command 'tar.exe' -ErrorAction SilentlyContinue
        if (-not $tar) { $tar = Get-Command 'bsdtar.exe' -ErrorAction SilentlyContinue }
        if (-not $tar) { throw 'Cannot restore this member: tar.exe or bsdtar.exe is required.' }
        $info = New-Object System.Diagnostics.ProcessStartInfo
        $info.FileName = $tar.Source
        $info.Arguments = '-xOf ' + (Quote-WindowsArgument $PackagePath) + ' -- ' + (Quote-WindowsArgument $Member)
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        $process = New-Object System.Diagnostics.Process
        $process.StartInfo = $info
        try {
            if (-not $process.Start()) { throw 'tar.exe failed to start.' }
            $stderrTask = $process.StandardError.ReadToEndAsync()
            try {
                Copy-ExactLength $process.StandardOutput.BaseStream $output $ExpectedBytes
            }
            catch {
                try { $process.Kill() } catch {}
                throw
            }
            $process.WaitForExit()
            $stderr = $stderrTask.GetAwaiter().GetResult()
            if ($process.ExitCode -ne 0) {
                throw "tar.exe failed to read '$Member' (exit $($process.ExitCode)): $stderr"
            }
        }
        finally { $process.Dispose() }
    }
    finally { $output.Dispose() }
}

$repoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($ArchiveRoot)) {
    $probe = Get-CanonicalPath $repoRoot
    while ($true) {
        $candidateRoot = Join-Path $probe 'archive'
        if (Test-Path -LiteralPath (Join-Path $candidateRoot 'MANIFEST.jsonl') -PathType Leaf) {
            $ArchiveRoot = $candidateRoot
            break
        }
        $parent = Split-Path -Parent $probe
        if ([string]::IsNullOrEmpty($parent) -or $parent -eq $probe) { break }
        $probe = $parent
    }
    if ([string]::IsNullOrWhiteSpace($ArchiveRoot)) {
        $ArchiveRoot = Join-Path (Split-Path -Parent $repoRoot) 'archive'
    }
}

$archiveRootFull = Get-CanonicalPath $ArchiveRoot
$manifestPath = Join-Path $archiveRootFull 'MANIFEST.jsonl'
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    throw "Archive manifest not found: $manifestPath"
}

$matches = @(
    Get-Content -LiteralPath $manifestPath -Encoding UTF8 | ForEach-Object {
        if ($_ -notmatch ('"asset_id"\s*:\s*"{0}"' -f $AssetId)) { return }
        $row = $_ | ConvertFrom-Json
        if ([string]$row.asset_id -ceq $AssetId) { $row }
    }
)
if ($matches.Count -ne 1) {
    throw "Expected exactly one MANIFEST entry for $AssetId; found $($matches.Count)."
}
$entry = $matches[0]
$expectedHash = ([string]$entry.sha256).ToLowerInvariant()
if ($expectedHash -notmatch '^[0-9a-f]{64}$') {
    throw "MANIFEST entry $AssetId has no valid SHA-256 digest."
}
$expectedBytes = [long]$entry.bytes
$archivePath = [string]$entry.archive_path
$tempPath = $null
$restorePath = $null

try {
    if ($archivePath -match '^dedup:([0-9a-fA-F]{64})$') {
        $dedupHash = $Matches[1].ToLowerInvariant()
        if ($dedupHash -ne $expectedHash) {
            throw "DEDUP hash for $AssetId does not match its MANIFEST SHA-256."
        }
        $extension = [System.IO.Path]::GetExtension([string]$entry.source_path).ToLowerInvariant()
        if ([string]::IsNullOrEmpty($extension) -or $extension -notmatch '^\.[a-z0-9]{1,12}$') {
            throw "Cannot determine a safe file extension for DEDUP asset $AssetId."
        }
        $relativePath = Join-Path (Join-Path 'large-binary-evidence' $dedupHash.Substring(0, 2)) ($dedupHash + $extension)
        $restorePath = Get-CanonicalPath (Join-Path $archiveRootFull $relativePath)
        if (-not (Test-ContainedPath $archiveRootFull $restorePath)) {
            throw "Resolved source path escapes the archive root: $restorePath"
        }
        if (-not (Test-Path -LiteralPath $restorePath -PathType Leaf)) {
            throw "Archived asset bytes are missing: $restorePath"
        }
    }
    else {
        $restorePath = Resolve-ArchivePath $archivePath $archiveRootFull
    }

    $memberProperty = $entry.PSObject.Properties['archive_member']
    if ($null -ne $memberProperty -and -not [string]::IsNullOrWhiteSpace([string]$memberProperty.Value)) {
        $member = Normalize-ArchiveMember ([string]$memberProperty.Value)
        if ($archivePath -notmatch '^archive\\') {
            throw 'archive_member requires an archive_path that names a stored package.'
        }
        [void](Get-PackageDigest $restorePath $archivePath $archiveRootFull)
        $tempPath = Join-Path ([System.IO.Path]::GetTempPath()) ('realworld-restore-' + [guid]::NewGuid().ToString('N') + '.tmp')
        Extract-ArchiveMember $restorePath $member $expectedBytes $tempPath
        $restorePath = $tempPath
    }

    if ((Get-Item -LiteralPath $restorePath).Length -ne $expectedBytes) {
        throw "Archived asset byte count mismatch for ${AssetId}: expected $expectedBytes, got $((Get-Item -LiteralPath $restorePath).Length)."
    }
    $sourceHash = (Get-FileHash -LiteralPath $restorePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($sourceHash -ne $expectedHash) {
        throw "Archived asset hash mismatch for ${AssetId}: expected $expectedHash, got $sourceHash."
    }

    $destinationFull = Get-CanonicalPath $Destination
    if (Test-Path -LiteralPath $destinationFull) {
        throw "Destination already exists: $destinationFull"
    }
    $destinationParent = Split-Path -Parent $destinationFull
    if (-not (Test-Path -LiteralPath $destinationParent -PathType Container)) {
        New-Item -ItemType Directory -Path $destinationParent -Force | Out-Null
    }
    [System.IO.File]::Copy($restorePath, $destinationFull, $false)
    $destinationHash = (Get-FileHash -LiteralPath $destinationFull -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($destinationHash -ne $expectedHash) {
        Remove-Item -LiteralPath $destinationFull -Force
        throw "Restored asset hash mismatch for ${AssetId}: expected $expectedHash, got $destinationHash."
    }

    [pscustomobject]@{
        AssetId = $AssetId
        Destination = $destinationFull
        Bytes = (Get-Item -LiteralPath $destinationFull).Length
        SHA256 = $destinationHash
    } | Format-List
}
finally {
    if ($tempPath -and (Test-Path -LiteralPath $tempPath)) {
        Remove-Item -LiteralPath $tempPath -Force
    }
}
