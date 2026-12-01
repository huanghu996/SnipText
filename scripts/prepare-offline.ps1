param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '../dist'),
    [string]$Cache = (Join-Path ([IO.Path]::GetTempPath()) 'sniptranslate-offline-cache')
)
$ErrorActionPreference = 'Stop'
$builder = Join-Path $PSScriptRoot '../offline/prepare.py'
$python = Get-Command python.exe -ErrorAction SilentlyContinue
if ($python) {
    & $python.Source $builder --output $OutputDirectory --cache $Cache
} else {
    & py.exe -3 $builder --output $OutputDirectory --cache $Cache
}
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
