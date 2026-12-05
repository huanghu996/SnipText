[CmdletBinding()]
param(
    [string]$Destination = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist/ocr'),
    [string]$ArchivePath
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$digest = '7ad9b283d03436c6cd0296723188699299cb4e5cf9140b410c59543aa5793c40'
$asset = 'https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z'
$cache = Join-Path $env:LOCALAPPDATA 'SnipText-build/ocr-cache'
$stage = Join-Path ([IO.Path]::GetTempPath()) ('sniptext-ocr-' + [guid]::NewGuid().ToString('N'))

function Test-Hash([string]$Path, [string]$Hash) {
    (Test-Path -LiteralPath $Path -PathType Leaf) -and (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -eq $Hash
}

function Get-VerifiedFile([string]$Name, [string]$Uri, [string]$Hash) {
    $file = Join-Path $cache $Name
    if (Test-Hash $file $Hash) { return $file }
    $part = Join-Path $stage $Name
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $Uri -OutFile $part -TimeoutSec 120
            if (!(Test-Hash $part $Hash)) { throw "SHA-256 mismatch for $Name" }
            Copy-Item -LiteralPath $part -Destination $file -Force
            return $file
        } catch {
            if ($attempt -eq 3) { throw }
            Start-Sleep -Seconds $attempt
        }
    }
}

New-Item -ItemType Directory -Path $stage,$cache -Force | Out-Null
try {
    if (!$ArchivePath) { $ArchivePath = Get-VerifiedFile 'RapidOCR-json_v0.2.0.7z' $asset $digest }
    if (!(Test-Hash $ArchivePath $digest)) { throw "The OCR archive does not match the official v0.2.0 SHA-256." }
    & tar.exe -xf $ArchivePath -C $stage
    if ($LASTEXITCODE -ne 0) { throw 'Could not unpack the verified OCR archive. Windows tar.exe with 7z support is required.' }
    $source = Join-Path $stage 'RapidOCR-json_v0.2.0'
    $models = @(
        'ch_PP-OCRv3_det_infer.onnx','ch_PP-OCRv4_det_infer.onnx','ch_ppocr_mobile_v2.0_cls_infer.onnx',
        'rec_ch_PP-OCRv4_infer.onnx','rec_chinese_cht_PP-OCRv3_infer.onnx','rec_en_PP-OCRv3_infer.onnx',
        'rec_japan_PP-OCRv3_infer.onnx','rec_korean_PP-OCRv3_infer.onnx','rec_cyrillic_PP-OCRv3_infer.onnx',
        'dict_chinese.txt','dict_chinese_cht.txt','dict_en.txt','dict_japan.txt','dict_korean.txt','dict_cyrillic.txt'
    )
    $raw = 'https://raw.githubusercontent.com'
    $ort = 'https://cdn.jsdelivr.net/gh/microsoft/onnxruntime@v1.31.1'
    $notices = @(
        ,@('RapidOCR-json-LICENSE.txt',"$raw/hiroi-sora/RapidOCR-json/9df9f0a73beb9d31df176bb458db72d40685567f/LICENSE",'04033bb31326a4eeb50f06c71c77dfa80ed3ccf48cf15b715b1e275028321eab')
        ,@('RapidOcrOnnx-LICENSE.txt',"$raw/RapidAI/RapidOcrOnnx/1.2.2/LICENSE",'c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4')
        ,@('PaddleOCR-LICENSE.txt',"$raw/PaddlePaddle/PaddleOCR/v2.7.0/LICENSE",'ff6311c56c1b22c9209c96cc8afc16da91c24ee55a15e14ebc46fe1960dbd856')
        ,@('OpenCV-LICENSE.txt',"$raw/opencv/opencv/4.6.0/LICENSE",'cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30')
        ,@('ONNXRuntime-LICENSE.txt',"$ort/LICENSE",'2f07c72751aed99790b8a4869cf2311df85a860b22ded05fa22803587a48922c')
        ,@('ONNXRuntime-ThirdPartyNotices.txt',"$ort/ThirdPartyNotices.txt",'143764b952fdb1a7c69ce653bfba74a7744d6a8a573bfb73e235fba356c83de3')
        ,@('nlohmann-json-LICENSE.txt',"$raw/nlohmann/json/v3.11.2/LICENSE.MIT",'86b998c792894ccb911a1cb7994f7a9652894e7a094c0b5e45be2f553f45cf14')
    )
    $licenses = foreach ($notice in $notices) { Get-VerifiedFile @notice }

    $destinationModels = Join-Path $Destination 'models'
    $destinationLicenses = Join-Path $Destination 'licenses'
    New-Item -ItemType Directory -Path $destinationModels,$destinationLicenses -Force | Out-Null
    foreach ($model in $models) {
        Copy-Item -LiteralPath (Join-Path $source "models/$model") -Destination $destinationModels -Force
    }
    foreach ($license in $licenses) {
        Copy-Item -LiteralPath $license -Destination $destinationLicenses -Force
    }
    Copy-Item -LiteralPath (Join-Path $source 'RapidOCR-json.exe') -Destination $Destination -Force
    Write-Host "Prepared offline OCR (en, zh-Hans, zh-Hant, ja, ko, ru) in $Destination"
} finally {
    $fullStage = [IO.Path]::GetFullPath($stage)
    $tempPrefix = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\sniptext-ocr-'
    if ($fullStage.StartsWith($tempPrefix, [StringComparison]::OrdinalIgnoreCase) -and (Test-Path -LiteralPath $fullStage)) {
        Remove-Item -LiteralPath $fullStage -Recurse -Force
    }
}
