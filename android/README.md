# Folio for Android (Rust Core)

Folio for Android is a lightweight, fast Android port of [`proclus381/folio`](https://github.com/proclus381/folio) — a fully offline 3D physical bookshelf and reader for PDF, EPUB, TXT, Markdown, TEI XML, and scholarly Greek/Latin/CJK texts with pen/pencil/highlighter annotations and built-in typographic typesetting.

## Architecture

To stay **ultra-lightweight**, **fast**, and **100% faithful** to upstream Folio — while syncing upstream updates cleanly with zero merge conflicts — the Android port leaves the entire upstream web engine untouched at the repository root and powers the native Android runtime with a compact Rust core (`libfolio_android.so`):

| Component | Location | Responsibility |
| --- | --- | --- |
| **Rust Native Core** | `android/rust/` | NDK `AAssetManager` asset router, dynamic SHA-256 CSP engine, path-traversal guard, MIME resolver, CSPRNG single-use file/folder token vault (`/.open/<token>`), streaming chunked export engine (handles multi-GB ZIP64 backups & annotated PDFs with <2 MB RAM), SemVer GitHub Releases update evaluator, and atomic state store. Compiled with LTO + `opt-level = "z"` + strip + 16 KB page alignment (`-Wl,-z,max-page-size=16384`). |
| **Android Kotlin Shell** | `android/app/` | Minimal zero-bloat single-Activity host using hardware-accelerated Android System WebView (no bundled Chromium/Electron/RN/Flutter overhead), permanent HTTPS origin (`https://appassets.androidplatform.net`), edge-to-edge safe-area insets, dynamic system bar polarity, immersive reading mode, keep-screen-on while reading, edge-gesture exclusion for page peel, OS `ACTION_VIEW`/`ACTION_SEND` file handling, SAF folder-as-shelf (`ACTION_OPEN_DOCUMENT_TREE`), and native Save/Share export. |
| **Runtime Bridge** | `android/bridge/` | Non-invasive `early.js` + `bridge.js` injected in-memory by Rust: hardware/gesture Back cascade, safe IndexedDB flush on `onPause`/`onStop`, low-RAM worker protection, persistent storage status, catalogue worker memory release, chunked streaming export, and folder-as-shelf bridge. |
| **Automated Sync & CI** | `.github/workflows/upstream-sync.yml`, `.github/workflows/android.yml`, `android/scripts/sync-upstream.py` | Automatically tracks `proclus381/folio` every 6 hours, merges upstream updates, verifies bridge hook compatibility, runs Rust/Gradle/Playwright tests, builds per-ABI & universal APKs, and publishes GitHub Releases. |

## Building Locally

### Prerequisites
- Rust stable toolchain with Android targets:
  ```bash
  rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
  ```
- Android SDK (API 35) & NDK r27 (`ndk;27.3.13750724`)
- JDK 21

### Build & Test Commands

```bash
# 1. Run Rust native core unit & integration tests
(cd android/rust && cargo test --all-targets)

# 2. Cross-compile Rust core (libfolio_android.so) for Android ABIs
./android/scripts/build-rust.sh release

# 3. Run Android unit tests and build split + universal release APKs
(cd android && ./gradlew testDebugUnitTest assembleRelease -PfolioSplitAbis=true -PfolioSkipRustBuild=true)

# 4. Run headless bridge E2E tests
node --test android/test/bridge.test.mjs
```

### Release Signing (Optional for Custom Releases)

By default, CI signs release APKs so they can be installed directly. For persistent release signing across updates with your own keystore, configure these GitHub repository secrets:

- `ANDROID_KEYSTORE_BASE64` — Base64-encoded `.jks` / `.keystore` file
- `ANDROID_KEYSTORE_PASSWORD` — Keystore password
- `ANDROID_KEY_ALIAS` — Key alias
- `ANDROID_KEY_PASSWORD` — Key password

## Upstream Auto-Sync

- `android/UPSTREAM.json` records the exact synced `proclus381/folio` commit SHA, upstream release version, and Android revision number.
- `.github/workflows/upstream-sync.yml` checks `proclus381/folio` every 6 hours (and can be triggered manually anytime from the **Actions** tab).
- When new upstream commits land, the workflow merges `upstream/main`, runs `android/scripts/sync-upstream.py verify-compat`, updates `android/UPSTREAM.json`, pushes to `main`, and automatically builds and publishes a new Android APK release.

## License

Folio and this Android port are licensed under the **GNU General Public License v3.0 (GPL-3.0)**. See [`LICENSE`](../LICENSE) and [`COPYRIGHT`](../COPYRIGHT).
