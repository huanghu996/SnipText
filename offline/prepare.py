"""Build the Windows x64 offline pack for the installer and update repair."""

import argparse
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
import uuid
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


SOURCE = Path(__file__).resolve().parent
FILES = {
    "python.zip": ("4acbed6dd1c744b0376e3b1cf57ce906f9dc9e95e68824584c8099a63025a3c3",
                   "https://www.python.org/ftp/python/3.12.10/python-3.12.10-embed-amd64.zip"),
    "ctranslate2.whl": ("511cdf810a5bf6a2cec735799e5cd47966e63f8f7688fdee1b97fed621abda00",
        "https://files.pythonhosted.org/packages/ec/4c/0ecd260233290bee4b2facec4d8e755e57d8781d68f276e1248433993c9f/ctranslate2-4.6.0-cp312-cp312-win_amd64.whl"),
    "sentencepiece.whl": ("4cdc7c36234fda305e85c32949c5211faaf8dd886096c7cea289ddc12a2d02de",
        "https://files.pythonhosted.org/packages/2d/81/92df5673c067148c2545b1bfe49adfd775bcc3a169a047f5a0e6575ddaca/sentencepiece-0.2.1-cp312-cp312-win_amd64.whl"),
    "pysbd.whl": ("cd838939b7b0b185fcf86b0baf6636667dfb6e474743beeff878e9f42e022953",
        "https://files.pythonhosted.org/packages/48/0a/c99fb7d7e176f8b176ef19704a32e6a9c6aafdf19ef75a187f701fc15801/pysbd-0.3.4-py3-none-any.whl"),
    "openmp.whl": ("77414289c14cb48d7f99926da69c9ced9e70c27feb825b0608f304f9d49844ae",
        "https://files.pythonhosted.org/packages/a0/39/9be1803f45c779ef2df43920fe24140915b992a1e42bf9a37e3beec1ee48/intel_openmp-2022.2.1-py2.py3-none-win_amd64.whl"),
    "vc.conda": ("5547e03109c11a4a8acfd518996f9ed2996138c0be8ea0cab1c84feb0b673eb6",
        "https://conda.anaconda.org/conda-forge/win-64/vc14_runtime-14.44.35211-hfead6ff_45.conda"),
    "en-zh.argosmodel": ("433e7c4f034d87fbe2353161e05f18646d7999452f801a4e1f0378522b9850ab",
        "https://argos-net.com/v1/translate-en_zh-1_9.argosmodel",
        "https://data.argosopentech.com/argospm/v1/translate-en_zh-1_9.argosmodel"),
    "ctranslate2-LICENSE.txt": ("54aa79d9fe3c09e67a16dcd95b9e88676405a6ec174efda31036983cf7672ecb",
        "https://raw.githubusercontent.com/OpenNMT/CTranslate2/v4.6.0/LICENSE"),
    "sentencepiece-LICENSE.txt": ("cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
        "https://raw.githubusercontent.com/google/sentencepiece/v0.2.1/LICENSE"),
    "model-LICENSE.txt": ("9ba9550ad48438d0836ddab3da480b3b69ffa0aac7b7878b5a0039e7ab429411",
        "https://creativecommons.org/licenses/by/4.0/legalcode.txt"),
    "cudnn-LICENSE.txt": ("4fce5a3b1ecaf4d7d202478e969e4563c7220db2718a76067e286c0202e1195f",
        "https://developer.download.nvidia.com/compute/cudnn/redist/cudnn/LICENSE.txt"),
}


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as reader:
        for block in iter(lambda: reader.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def fetch(cache, name):
    expected, *urls = FILES[name]
    target = cache / name
    if target.is_file() and digest(target) == expected:
        return
    part = cache / (name + "." + uuid.uuid4().hex + ".part")
    try:
        for attempt in range(3):
            for url in urls:
                try:
                    print("Downloading", name, flush=True)
                    with urllib.request.urlopen(url, timeout=45) as response, part.open("wb") as out:
                        shutil.copyfileobj(response, out)
                    if digest(part) != expected:
                        raise ValueError("SHA-256 mismatch")
                    part.replace(target)
                    return
                except (OSError, ValueError) as exc:
                    error = str(exc)
            time.sleep(attempt + 1)
        raise RuntimeError(f"Could not download {name}: {error}")
    finally:
        part.unlink(missing_ok=True)


def copy_member(archive, member, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    with archive.open(member) as source, target.open("wb") as output:
        shutil.copyfileobj(source, output)


def populate(cache, root):
    runtime, packages, licenses, model = (root / name for name in ("runtime", "packages", "licenses", "model"))
    for directory in (runtime, packages, licenses, model):
        directory.mkdir(parents=True)
    for name in ("worker.py", "NOTICE.txt"):
        # Release payloads keep these text files identical across Git checkout settings.
        (root / name).write_bytes((SOURCE / name).read_bytes().replace(b"\r\n", b"\n"))
    for name in FILES:
        if name.endswith("LICENSE.txt"):
            shutil.copy2(cache / name, licenses)
    with zipfile.ZipFile(cache / "python.zip") as archive:
        for name in ("python.exe", "python312.dll", "python3.dll", "python312.zip", "unicodedata.pyd", "_decimal.pyd"):
            copy_member(archive, name, runtime / name)
        copy_member(archive, "LICENSE.txt", licenses / "Python.txt")
    # The embedded interpreter resolves only these private directories.
    (runtime / "python312._pth").write_text("python312.zip\n.\n../packages\n", encoding="ascii")
    with zipfile.ZipFile(cache / "ctranslate2.whl") as archive:
        for name in ("_ext.cp312-win_amd64.pyd", "ctranslate2.dll", "cudnn64_9.dll"):
            copy_member(archive, "ctranslate2/" + name, packages / "ctranslate2" / name)
    with zipfile.ZipFile(cache / "openmp.whl") as archive:
        dll = next(n for n in archive.namelist() if n.endswith("/libiomp5md.dll"))
        copy_member(archive, dll, packages / "ctranslate2" / "libiomp5md.dll")
        copy_member(archive, "intel_openmp-2022.2.1.dist-info/LICENSE.txt", licenses / "Intel-OpenMP.txt")
    with zipfile.ZipFile(cache / "sentencepiece.whl") as archive:
        for name in archive.namelist():
            if name.startswith("sentencepiece/") and name.endswith((".py", ".pyd")):
                copy_member(archive, name, packages / name)
    with zipfile.ZipFile(cache / "pysbd.whl") as archive:
        for name in archive.namelist():
            if name.startswith("pysbd/") and name.endswith(".py"):
                copy_member(archive, name, packages / name)
        copy_member(archive, "pysbd-0.3.4.dist-info/LICENSE", licenses / "pySBD.txt")
    with zipfile.ZipFile(cache / "en-zh.argosmodel") as archive:
        prefix = "translate-en_zh-1_9/"
        for name in ("sentencepiece.model", "model/model.bin", "model/config.json", "model/shared_vocabulary.json"):
            copy_member(archive, prefix + name, model / Path(name).name)
        copy_member(archive, prefix + "README.md", licenses / "OPUS-MT-README.md")
        copy_member(archive, prefix + "metadata.json", licenses / "Argos-model.json")
    # Use app-local CRT DLLs from a pinned redistributable package.
    with zipfile.ZipFile(cache / "vc.conda") as archive:
        payload = next(n for n in archive.namelist() if n.startswith("pkg-"))
        info = next(n for n in archive.namelist() if n.startswith("info-"))
        for entry in (payload, info):
            archive.extract(entry, root.parent)
        for name in ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"):
            with (runtime / name).open("wb") as out:
                subprocess.run(["tar.exe", "-xOf", payload, name], cwd=root.parent, stdout=out, check=True)
        for name in ("LICENSE.TXT", "LICENSE.RTF", "LICENSE.DOCX"):
            with (licenses / ("Microsoft-" + name)).open("wb") as out:
                subprocess.run(["tar.exe", "-xOf", info, "info/licenses/" + name], cwd=root.parent, stdout=out, check=True)


def verify(root):
    # A fresh isolated interpreter, no system Python packages, no inherited DLL
    # search path and an audit hook that rejects every socket operation.
    code = ("import runpy,sys\n"
            "def deny(event, args):\n"
            " if event.startswith('socket.'): raise RuntimeError('offline test attempted network I/O')\n"
            "sys.addaudithook(deny)\n"
            "runpy.run_path('worker.py', run_name='__main__')")
    testenv = {**os.environ, "PATH": str(Path(os.environ["SystemRoot"]) / "System32")}
    result = subprocess.run([str(root / "runtime/python.exe"), "-B", "-I", "-X", "utf8", "-c", code],
                            cwd=root, input="Thank you.\n\nThe weather is good today.".encode(), capture_output=True,
                            env=testenv, timeout=90)
    if result.returncode:
        raise RuntimeError(result.stderr.decode("utf-8", errors="replace"))
    text = result.stdout.decode("utf-8").strip()
    if "\n\n" not in text or "谢" not in text or "天气" not in text:
        raise RuntimeError("Unexpected real-model translation: " + repr(text))
    print("Offline smoke test:", ascii(text), flush=True)


def publish(root, archive_path, output):
    import msvcrt
    # Two builders can download concurrently. Serialize the directory swap so
    # a failed update can restore the previous complete component.
    tag = hashlib.sha256(str(output).casefold().encode("utf-8")).hexdigest()[:24]
    lock = Path(tempfile.gettempdir()) / ("sniptext-offline-publish-" + tag + ".lock")
    with lock.open("a+b") as guard:
        guard.seek(0)
        msvcrt.locking(guard.fileno(), msvcrt.LK_LOCK, 1)
        try:
            installed = output / "offline"
            previous = root.parent / "previous-offline"
            if installed.exists():
                if installed.resolve() != installed or not (installed / "NOTICE.txt").is_file():
                    raise RuntimeError("An unrelated offline folder already exists in the output directory.")
                if not (installed / "NOTICE.txt").read_bytes().startswith(b"English to Simplified Chinese offline component"):
                    raise RuntimeError("The existing offline folder does not belong to this package.")
                installed.rename(previous)
            try:
                root.rename(installed)
                try:
                    archive_path.replace(output / archive_path.name)
                except OSError:
                    installed.rename(root)
                    raise
            except OSError:
                if previous.exists():
                    previous.rename(installed)
                raise
        finally:
            guard.seek(0)
            msvcrt.locking(guard.fileno(), msvcrt.LK_UNLCK, 1)


def build(output, cache):
    if sys.platform != "win32":
        raise RuntimeError("This pack is built and verified on Windows x64.")
    output.mkdir(parents=True, exist_ok=True)
    cache.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(lambda name: fetch(cache, name), FILES))
    with tempfile.TemporaryDirectory(prefix=".offline-build-", dir=output) as staging:
        root = Path(staging).resolve() / "offline"
        populate(cache, root)
        verify(root)
        zip_name = "offline-en-zh-x64.zip"
        archive_path = root.parent / zip_name
        with zipfile.ZipFile(archive_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as archive:
            for path in sorted(root.rglob("*")):
                if path.is_file():
                    archive.write(path, path.relative_to(root.parent))
        with zipfile.ZipFile(archive_path) as archive:
            if archive.testzip() is not None:
                raise RuntimeError("Invalid release archive.")
        publish(root, archive_path, output)
        print(f"Created {zip_name} ({(output / zip_name).stat().st_size:,} bytes)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cache", type=Path, required=True)
    options = parser.parse_args()
    build(options.output.resolve(), options.cache.resolve())
