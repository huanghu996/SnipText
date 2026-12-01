[CmdletBinding()]
param([string]$LogPath)

$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    # The display tests require an interactive desktop. The third case tests a
    # live public download separately from the verified local release archives.
    $arguments = @(
        'test', '--locked', '--release', '--bin', 'sniptext', '--',
        '--include-ignored', '--test-threads=1',
        '--skip', 'capture::tests::live_native_rectangle',
        '--skip', 'capture::hdr::tests::live_fp16_monitor',
        '--skip', 'ocr_health::tests::published_release_repairs_empty_cache_and_works_offline'
    )
    $results = @(& cargo @arguments | ForEach-Object { Write-Host $_; $_ })
    $code = $LASTEXITCODE
    if ($LogPath) {
        Set-Content -LiteralPath $LogPath -Value $results -Encoding utf8
    }
    $summary = $results -like 'test result:*' | Select-Object -Last 1
    if ($env:GITHUB_STEP_SUMMARY -and $summary) {
        Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value @('### Windows regression tests', '', $summary) -Encoding utf8
    }
    if ($code -ne 0) { throw "cargo test exited with code $code." }
    $counts = [regex]::Match([string]$summary, '^test result: ok\. (\d+) passed; 0 failed; 0 ignored; 0 measured; 3 filtered out;')
    if (-not $counts.Success -or [int]$counts.Groups[1].Value -lt 112) {
        throw 'Expected at least 112 passing Windows tests and exactly the three exclusions listed above.'
    }
} finally {
    Pop-Location
}
