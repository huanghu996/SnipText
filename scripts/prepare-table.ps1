[CmdletBinding()]
param(
    [string]$Destination = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist/ocr'),
    [string]$WheelPath
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$wheelDigest = '0558f29d5f6ac09957390c9c5495931485ee8ae7f0ce781ccee86a0ae5c2348b'
$wheel = 'https://files.pythonhosted.org/packages/59/bf/a1d282b4c753ba3e9b31f4c11abd2bc2390513dc5e3792ca3b78e42401c3/onnxruntime-1.31.1-cp313-cp313-win_amd64.whl'
$dllDigest = '68d0d5f502be4509e2a16f932627a95137d748b2fae519027f80125c0b1f550b'
$modelDigest = 'd57a942af6a2f57d6a4a0372573c696a2379bf5857c45e2ac69993f3b334514b'
$model = 'https://www.modelscope.cn/models/RapidAI/RapidTable/resolve/v2.0.0/slanet-plus.onnx'
$cache = Join-Path $env:LOCALAPPDATA 'SnipText-build/table-cache'
$stage = Join-Path ([IO.Path]::GetTempPath()) ('sniptext-table-' + [guid]::NewGuid().ToString('N'))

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
    if (!$WheelPath) { $WheelPath = Get-VerifiedFile 'onnxruntime-1.31.1-cp313-cp313-win_amd64.whl' $wheel $wheelDigest }
    if (!(Test-Hash $WheelPath $wheelDigest)) { throw "The ONNX Runtime wheel does not match the official 1.31.1 SHA-256." }
    Copy-Item -LiteralPath $WheelPath -Destination (Join-Path $stage 'onnxruntime.zip') -Force
    Expand-Archive -LiteralPath (Join-Path $stage 'onnxruntime.zip') -DestinationPath (Join-Path $stage 'wheel')
    $dll = Join-Path $stage 'wheel/onnxruntime/capi/onnxruntime.dll'
    if (!(Test-Hash $dll $dllDigest)) { throw 'The extracted onnxruntime.dll does not match the expected 1.31.1 binary.' }
    $modelFile = Get-VerifiedFile 'slanet-plus.onnx' $model $modelDigest
    $notice = Get-VerifiedFile 'RapidTable-LICENSE.txt' 'https://raw.githubusercontent.com/RapidAI/RapidTable/v2.0.0/LICENSE' '11412f3b1c5a6b1fb9878351f7ae7fffaf41cafdf53e7720e816ba675db65ba5'

    New-Item -ItemType Directory -Path (Join-Path $Destination 'models'),(Join-Path $Destination 'licenses') -Force | Out-Null
    Copy-Item -LiteralPath $dll -Destination (Join-Path $Destination 'onnxruntime.dll') -Force
    Copy-Item -LiteralPath $modelFile -Destination (Join-Path $Destination 'models') -Force
    Copy-Item -LiteralPath $notice -Destination (Join-Path $Destination 'licenses') -Force
    Write-Host "Prepared the borderless table model (SLANet_plus) and ONNX Runtime 1.31.1 in $Destination"
} finally {
    $fullStage = [IO.Path]::GetFullPath($stage)
    $tempPrefix = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\sniptext-table-'
    if ($fullStage.StartsWith($tempPrefix, [StringComparison]::OrdinalIgnoreCase) -and (Test-Path -LiteralPath $fullStage)) {
        Remove-Item -LiteralPath $fullStage -Recurse -Force
    }
}
