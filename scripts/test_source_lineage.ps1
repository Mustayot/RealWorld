#Requires -Version 5.1
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$tempRoot = [System.IO.Path]::GetTempPath()
$root = Join-Path $tempRoot ('realworld-source-lineage-test-' + [guid]::NewGuid().ToString('N'))
$generator = Join-Path $root 'scripts/gen_source_lineage.ps1'
$documentPath = Join-Path $root 'SOURCE_LINEAGE.md'
$encoding = New-Object System.Text.UTF8Encoding($false)

try {
    New-Item -ItemType Directory -Path (Join-Path $root 'scripts'), (Join-Path $root 'src') | Out-Null
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'gen_source_lineage.ps1') -Destination $generator
    [System.IO.File]::WriteAllText((Join-Path $root 'src/lib.rs'), 'pub fn fixture() {}', $encoding)
    $generated = & $generator
    $digest = $generated | Where-Object { $_ -like 'source_lineage_digest = *' }
    if ($digest -notmatch '^source_lineage_digest = sha256:[a-f0-9]{64}$') {
        throw 'Generator did not report a source fingerprint'
    }

    $lf = [System.IO.File]::ReadAllText($documentPath).Replace("`r`n", "`n")
    foreach ($document in @($lf, $lf.Replace("`n", "`r`n"))) {
        [System.IO.File]::WriteAllText($documentPath, $document, $encoding)
        $checked = & $generator -Check
        if ($checked -notcontains $digest -or [System.IO.File]::ReadAllText($documentPath) -cne $document) {
            throw 'Check changed a document or reported a different source fingerprint'
        }
    }

    [System.IO.File]::WriteAllText($documentPath, $lf.Replace('src/lib.rs', 'src/Lib.rs'), $encoding)
    $stale = $false
    try { & $generator -Check | Out-Null } catch {
        if ($_.Exception.Message -notlike 'SOURCE_LINEAGE.md is stale*') { throw }
        $stale = $true
    }
    if (!$stale) { throw 'Check accepted a changed inventory entry' }
    'Source lineage regression passed'
}
finally {
    if (Test-Path -LiteralPath $root) {
        $resolved = (Resolve-Path -LiteralPath $root).Path
        $temp = (Resolve-Path -LiteralPath $tempRoot).Path
        if ((Split-Path -Parent $resolved) -eq $temp -and (Split-Path -Leaf $resolved) -like 'realworld-source-lineage-test-*') {
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    }
}
