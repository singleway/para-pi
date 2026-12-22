# GitHub Actions builds and releases

**English** · [简体中文](ci-builds.zh-CN.md)

[GPUI desktop and Rust checks](../../.github/workflows/build.yml) runs on pushes to main/master, `v*` tags, pull requests and manual dispatch. Desktop runners use `apps/work-desktop/Cargo.lock`, check formatting, tests and strict Clippy, then build and package release binaries. Shared Rust checks run on Linux.

| Platform | Rust target | Runner | Artifact |
| --- | --- | --- | --- |
| macOS Apple Silicon | `aarch64-apple-darwin` | `macos-15` | `ParaPi-macos-arm64` |
| macOS Intel | `x86_64-apple-darwin` | `macos-15-intel` | `ParaPi-macos-x64` |
| Linux x64 | `x86_64-unknown-linux-gnu` | `ubuntu-24.04` | `ParaPi-linux-x64` |
| Linux ARM64 | `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` | `ParaPi-linux-arm64` |
| Windows x64 | `x86_64-pc-windows-msvc` | `windows-2022` | `ParaPi-windows-x64` |
| Windows ARM64 | `aarch64-pc-windows-msvc` | `windows-11-arm` | `ParaPi-windows-arm64` |

Extract the ZIP on macOS or Windows and open `ParaPi.app` or `ParaPi.exe`. On Linux extract the tar.gz and run `ParaPi`. The separate `pi-para-cli-*` archives contain `para-pi`. [Older versions](automatic-updates.md#desktop)

Branches and PRs validate packaging. Use [Run workflow](https://github.com/singleway/para-pi/actions/workflows/build.yml) for downloadable artifacts retained 14 days. Temporary tag artifacts last 3 days. Use Releases for stable packages. [Local builds](../../apps/work-desktop/README.md#build-and-platforms)

## Flutter Android APK

ARM64 uses Flutter 3.50.1, JDK 21, SDK 36 and NDK 28.2.13676358. Manual branch builds provide `ParaPi-android-arm64-dev.apk` under Artifacts → ParaPi-android-arm64. Uninstall this temporary-signed version before installing the stable build. Tags use `ANDROID_KEYSTORE_BASE64` and `ANDROID_KEYSTORE_PASSWORD` and verify signature, ID and ABI.

Check updates on the pairing page or in settings. Automatic mode checks and downloads at startup and in the foreground. Stable files are `ParaPi-android-arm64.apk` and its `.sha256`. Clients expecting the old name need one manual upgrade. Android prompts after digest, package, version and signature verification.

## Publish desktop and Android

[Daily release](../../.github/workflows/daily-release.yml) checks main at 09:17 Beijing time. If files changed since the latest stable release and none shipped today, it bumps the patch, updates notes, pushes the commit and tag and starts validation. It retries pending tags unless newer changes require another bump. Dispatch manually to preview or select a pending tag in the checks workflow to retry.

1. For a manual release update desktop `Cargo.toml`, `Cargo.lock` and [release notes](../../apps/work-desktop/RELEASE.md).
2. Push the matching `v<version>` tag. Android derives the base code as `major × 1000000 + minor × 10000 + patch × 100 + 1` with two-digit minor and patch limits. Flutter adds 2000 for ARM64.
3. After six desktop builds, Android and shared checks pass, verify SHA-256 for six desktop archives, six CLI archives and one APK. Each ships with a checksum. The manifest and signature bring the total to 28 assets. Verify before making the [release](https://github.com/singleway/para-pi/releases/latest) public.

## RustFS CDN mirror

After publication the mirror job verifies release digests and uploads under `para-pi/releases/download/v<version>/`. Matching files are reused and differing files fail. Each public CDN download is verified again. For the latest release update `para-pi/releases/latest/download/` APK links before `para-pi/releases/latest.json`.

Set secrets `RPI_RUSTFS_ENDPOINT`, `RPI_RUSTFS_BUCKET`, `RPI_RUSTFS_ACCESS_KEY` and `RPI_RUSTFS_SECRET_KEY`. Automatic publishing skips mirroring when all are absent. Manual backfill requires all four. `RPI_CDN_BASE_URL` accepts a secret or variable and defaults to `https://assets.bigfisharc.cn`. Retry the independent job or dispatch checks on main with `cdn_release_tag` to backfill. Then set these Actions variables for subsequent builds.

```env
PARA_PI_UPDATE_METADATA_URL=https://assets.bigfisharc.cn/para-pi/releases/latest.json
PARA_PI_UPDATE_RELEASES_URL=https://assets.bigfisharc.cn/para-pi/releases
```

[Client overrides](automatic-updates.md#update-sources) · [Historical Dioxus workflow](https://github.com/singleway/para-pi/tree/8c57933a73c5313ddca618ff1a93eec6fc34d695/docs/guides/ci-builds.md)
