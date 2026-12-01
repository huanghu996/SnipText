[CmdletBinding()]
param([string]$Destination = (Join-Path $PSScriptRoot '../dist/THIRD-PARTY-NOTICES.txt'))
$ErrorActionPreference = 'Stop'
$target = ((& rustc -vV | Select-String '^host: ').Line -replace '^host: ', '').Trim()
$data = & cargo metadata --format-version 1 --locked --filter-platform $target
if ($LASTEXITCODE) { throw 'Could not read locked package metadata.' }
$packages = (($data -join "`n") | ConvertFrom-Json).packages | Where-Object { $_.source }
$out = [Text.StringBuilder]::new()
[void]$out.AppendLine('SnipText - Third-party notices')
[void]$out.AppendLine('Screenshot and Windows integration: XCap, windows-rs. Rust dependency notices follow below.')
[void]$out.AppendLine('OCR: RapidOCR-json, PaddleOCR models, ONNX Runtime and OpenCV. See ocr/licenses next to SnipText.exe.')
[void]$out.AppendLine('Local English-to-Chinese translation: the Argos OPUS-MT model, CTranslate2, SentencePiece and pySBD. See offline/NOTICE.txt and offline/licenses.')
[void]$out.AppendLine('Encrypted configuration backups: ring. Its license is included below.')
[void]$out.AppendLine()
foreach ($package in ($packages | Sort-Object name,version)) {
    [void]$out.AppendLine("$($package.name) $($package.version)  |  $($package.license)")
    [void]$out.AppendLine($package.repository)
    $folder = Split-Path -Parent $package.manifest_path
    $files = @(Get-ChildItem -LiteralPath $folder -File | Where-Object { $_.Name -match '^(LICEN[SC]E|COPYING|NOTICE)([-.].*)?$' })
    foreach ($lic in $files) {
        [void]$out.AppendLine($lic.Name)
        [void]$out.AppendLine([IO.File]::ReadAllText($lic.FullName))
    }
    [void]$out.AppendLine()
}
$path = [IO.Path]::GetFullPath($Destination)
[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
[IO.File]::WriteAllText($path,$out.ToString(),[Text.UTF8Encoding]::new($false))
