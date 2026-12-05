---
title: Development
---

## Building

You need Windows x64, stable Rust, MSVC Build Tools and the Windows SDK. Open PowerShell in the project root:

```powershell
cargo build --locked --release
```

## Testing

Prepare the public test components, then run the tests:

```powershell
./scripts/prepare-test-assets.ps1
./scripts/test-windows.ps1
```

The first script downloads and verifies the released OCR package and offline translation package. The tests check recognition against sample images and test online translation against a mock API, so no API key is needed.

Three tests have to be run separately:

- Mouse selection: needs an interactive Windows desktop.
- HDR capture: needs an HDR-capable GPU and display. Run `cargo test --release live_fp16_monitor -- --ignored --nocapture`.
- Downloading and repairing the OCR component from the internet.

The table model test needs the packaged assets from `scripts/prepare-table.ps1`; run `cargo test real_model -- --ignored --nocapture`.

Use `scripts/test-update-helper.ps1` to test installing updates, rolling back and tamper checks.

## Continuous integration

On every push and pull request update, GitHub Actions builds and tests on Windows, then checks installing and rolling back an update. Open a run and look at Windows-test-results at the bottom of the page for each test's result.

[Windows CI runs](https://github.com/huanghu996/SnipText/actions/workflows/windows.yml)

## Building the installer

You also need Inno Setup 6 and Python 3.

```powershell
cargo build --locked --release
.\scripts\prepare-ocr.ps1
.\scripts\prepare-table.ps1
.\scripts\package-ocr.ps1
.\scripts\prepare-offline.ps1
Copy-Item target\release\sniptext.exe dist\SnipText.exe -Force
.\scripts\collect-notices.ps1
.\scripts\build-installer.ps1
```

The installer is written to `dist/SnipText-Setup-x64.exe`.

## Releasing a new version

1. Bump the version in `Cargo.toml` and commit `Cargo.toml` and `Cargo.lock`.
2. Push, wait for GitHub Actions to pass, and download the `sniptext.exe` it built.
3. Create a GitHub release with the same version number. Rename the exe to `SnipText-windows-x64.exe` and upload it together with the installer and the offline translation package `offline-en-zh-x64.zip`.

Installed copies only download `SnipText-windows-x64.exe` to update. The "download the full installer" link in the app points to `SnipText-Setup-x64.exe` in the latest release, so every release needs to include the installer.

The download URL, size and SHA-256 of the OCR repair package `SnipText-ocr-x64.zip` are in `src/ocr_download.rs`; update all three when you replace the package. The offline translation package URL is in `src/offline_bundle.rs`.

## Documentation

These docs live in the `docs/` directory of the repository and are published with GitHub Pages; the English pages are in `docs/en/`. In the repository's Pages settings, set the source to the `/docs` folder on the `main` branch.
