[CmdletBinding()]
param(
    [string]$Source = (Join-Path $PSScriptRoot '../dist/ocr'),
    [string]$Destination = (Join-Path $PSScriptRoot '../dist/SnipText-ocr-x64.zip')
)
$ErrorActionPreference = 'Stop'
# The archive is pinned in the runtime. ZIP_STORED, explicit metadata and
# ordinal member ordering make it reproducible across Python/zlib versions.
$builder = @'
from pathlib import Path
from tempfile import NamedTemporaryFile
import hashlib
import shutil
import sys
import zipfile

source = Path(sys.argv[1]).resolve(strict=True)
output = Path(sys.argv[2]).resolve()
files = [
    "RapidOCR-json.exe",
    "licenses/nlohmann-json-LICENSE.txt", "licenses/ONNXRuntime-LICENSE.txt",
    "licenses/ONNXRuntime-ThirdPartyNotices.txt", "licenses/OpenCV-LICENSE.txt",
    "licenses/PaddleOCR-LICENSE.txt", "licenses/RapidOCR-json-LICENSE.txt", "licenses/RapidOcrOnnx-LICENSE.txt",
    "models/ch_PP-OCRv3_det_infer.onnx", "models/ch_PP-OCRv4_det_infer.onnx",
    "models/ch_ppocr_mobile_v2.0_cls_infer.onnx", "models/dict_chinese.txt",
    "models/dict_chinese_cht.txt", "models/dict_cyrillic.txt", "models/dict_en.txt",
    "models/dict_japan.txt", "models/dict_korean.txt", "models/rec_ch_PP-OCRv4_infer.onnx",
    "models/rec_chinese_cht_PP-OCRv3_infer.onnx", "models/rec_cyrillic_PP-OCRv3_infer.onnx",
    "models/rec_en_PP-OCRv3_infer.onnx", "models/rec_japan_PP-OCRv3_infer.onnx",
    "models/rec_korean_PP-OCRv3_infer.onnx",
]
output.parent.mkdir(parents=True, exist_ok=True)
with NamedTemporaryFile(dir=output.parent, prefix=".ocr-package-", delete=False) as temp:
    temporary = Path(temp.name)
try:
    with zipfile.ZipFile(temporary, "w", compression=zipfile.ZIP_STORED) as archive:
        for relative in sorted(files):
            path = source / relative
            if path.resolve(strict=True) != path or not path.is_file():
                raise RuntimeError("Missing or redirected OCR resource: " + relative)
            member = zipfile.ZipInfo(relative, (1980, 1, 1, 0, 0, 0))
            member.create_system = 3
            member.external_attr = 0o100644 << 16
            with path.open("rb") as reader, archive.open(member, "w") as writer:
                shutil.copyfileobj(reader, writer)
    checksum = hashlib.sha256()
    with temporary.open("rb") as reader:
        for block in iter(lambda: reader.read(1024 * 1024), b""):
            checksum.update(block)
    digest = checksum.hexdigest()
    if digest != "f7138b1fe73c54d15b3e229fa87765bd27ba184a187e0255954959afcdbe6daf":
        raise RuntimeError("Unexpected OCR files. Restore the pinned source files with prepare-ocr.ps1.")
    print("SHA256:", digest, "Bytes:", temporary.stat().st_size)
    temporary.replace(output)
finally:
    if temporary.exists():
        temporary.unlink()
'@
$python = Get-Command python.exe -ErrorAction SilentlyContinue
if ($python) {
    $builder | & $python.Source - $Source $Destination
} else {
    $builder | & py.exe -3 - $Source $Destination
}
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
