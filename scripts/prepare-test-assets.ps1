[CmdletBinding()]
param(
    [string]$DistDirectory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist')
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$sourceDirectory = Join-Path (Split-Path -Parent $PSScriptRoot) 'src'
$dist = [IO.Directory]::CreateDirectory($DistDirectory).FullName

function Get-TestArchive([string]$Module, [string]$HashConstant) {
    # Use the same release and SHA-256 as the component's runtime repair path.
    $source = Get-Content -Raw -LiteralPath (Join-Path $sourceDirectory $Module)
    if ($source -notmatch '(?m)^const SOURCE:\s*&str\s*=\s*"(https://github\.com/huanghu996/SnipText/releases/download/[^"]+\.zip)";') {
        throw "Missing pinned release URL in $Module"
    }
    $url = [uri]$Matches[1]
    if ($source -notmatch "(?m)^const ${HashConstant}:\s*&str\s*=\s*`"([0-9a-f]{64})`";") {
        throw "Missing pinned SHA-256 in $Module"
    }
    $expected = $Matches[1]
    $archive = Join-Path $dist ([IO.Path]::GetFileName($url.AbsolutePath))
    if (Test-Path -LiteralPath $archive -PathType Container) {
        throw "Expected a ZIP file at $archive, but found a directory"
    }
    if ((Test-Path -LiteralPath $archive -PathType Leaf) -and
        (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash -eq $expected) {
        return $archive
    }

    $part = "$archive.$([guid]::NewGuid().ToString('N')).tmp"
    try {
        & curl.exe --fail --location --silent --show-error --retry 3 --connect-timeout 20 --speed-time 60 --speed-limit 1024 --output $part $url.AbsoluteUri
        if ($LASTEXITCODE -ne 0) { throw "Download failed for $url" }
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $part).Hash -ne $expected) {
            throw "SHA-256 mismatch for $url"
        }
        Move-Item -Force -LiteralPath $part -Destination $archive
    } finally {
        if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part }
    }
    return $archive
}

$ocr = Get-TestArchive 'ocr_download.rs' 'SHA256'
$null = Get-TestArchive 'offline_bundle.rs' 'SHA'
Expand-Archive -LiteralPath $ocr -DestinationPath (Join-Path $dist 'ocr') -Force
& (Join-Path $PSScriptRoot 'prepare-table.ps1') -Destination (Join-Path $dist 'ocr')
