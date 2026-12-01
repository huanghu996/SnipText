[CmdletBinding()]
param(
    [string]$IsccPath,
    [string]$DistDirectory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist'),
    [string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$dist = (Resolve-Path -LiteralPath $DistDirectory).Path
if (!$OutputDirectory) { $OutputDirectory = $dist }
$output = (New-Item -ItemType Directory -Path $OutputDirectory -Force).FullName

foreach ($name in @('SnipText.exe','THIRD-PARTY-NOTICES.txt','ocr/RapidOCR-json.exe','ocr/models/rec_en_PP-OCRv3_infer.onnx',
        'ocr/models/rec_ch_PP-OCRv4_infer.onnx','ocr/models/rec_chinese_cht_PP-OCRv3_infer.onnx',
        'ocr/models/rec_japan_PP-OCRv3_infer.onnx','ocr/models/rec_korean_PP-OCRv3_infer.onnx',
        'ocr/models/rec_cyrillic_PP-OCRv3_infer.onnx','ocr/licenses/RapidOCR-json-LICENSE.txt')) {
    if (!(Test-Path -LiteralPath (Join-Path $dist $name) -PathType Leaf)) {
        throw "Missing $name in $dist. Build SnipText and run scripts/prepare-ocr.ps1 first."
    }
}

$offline = Join-Path $dist 'offline'
if (!(Test-Path -LiteralPath $offline -PathType Container)) {
    throw 'The installer needs the offline model. Run scripts/prepare-offline.ps1 first.'
}
$entries = @(Get-Content -LiteralPath (Join-Path $project 'offline/files.sha256') -Encoding UTF8)
$members = @(Get-ChildItem -LiteralPath $offline -Recurse -Force -File)
if ($members.Count -ne $entries.Count) {
    throw 'Unexpected offline files. Use the clean offline folder from the release package.'
}
foreach ($entry in $entries) {
    $digest, $bytes, $name = $entry -split "`t"
    $file = Get-Item -LiteralPath (Join-Path $offline $name) -ErrorAction Stop
    if ($file.Length -ne [long]$bytes -or (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash -ne $digest) {
        throw "Offline package file differs from the release manifest: $name"
    }
}

if (!$IsccPath) {
    $onPath = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    $locations = @(
        (Join-Path $env:LOCALAPPDATA 'Programs/Inno Setup 6/ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6/ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'SnipText-build/inno-nuget/tools/ISCC.exe')
    )
    if ($onPath) { $locations = @($onPath.Source) + $locations }
    $IsccPath = $locations | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}
if (!$IsccPath) { throw 'Inno Setup 6 compiler not found. Install Inno Setup 6 or pass -IsccPath.' }
$compiler = (Resolve-Path -LiteralPath $IsccPath).Path

$manifest = Get-Content -Raw -LiteralPath (Join-Path $project 'Cargo.toml')
$version = [regex]::Match($manifest, '(?m)^version\s*=\s*"(?<number>\d+\.\d+\.\d+)(?<suffix>[-+][A-Za-z0-9.+-]+)?"\s*$')
if (!$version.Success) { throw 'Cannot determine the application version from Cargo.toml.' }
$number = $version.Groups['number'].Value
$displayVersion = $number + $version.Groups['suffix'].Value
$script = Join-Path $project 'packaging/SnipText.iss'
& $compiler '/Qp' "/DAppVersion=$displayVersion" "/DNumericVersion=$number.0" "/DDistDirectory=$dist" "/DOutputDirectory=$output" $script
if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE." }
Get-Item -LiteralPath (Join-Path $output 'SnipText-Setup-x64.exe')
