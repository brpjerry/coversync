# coversync

## Local context
- Before working, read `AGENTS.local.md` at the repository root if it exists for local deployment and development workflow rules.

## Repository layout
- `crates/coversync-core`: Core library (scanning, tagging, MusicBrainz/AcoustID identification, import planning, art, sync logic). Built with `--no-default-features` for client/cross-compilation targets in CI (Android, Linux musl, armv7).
- `crates/coversync-protocol`: Shared sync API request/reply types.
- `crates/coversync-replica`: Client sync engine.
- `crates/coversync-desktop-core`, `crates/coversync-proxy`: Shared desktop client library and local webview proxy.
- `crates/coversync-cli`: CLI client.
- `crates/coversync-ffi`: UniFFI bindings of pairing, the sync engine and the proxy for the Android app.
- `crates/coversyncd`: HTTP daemon that embeds `web/build`.
- `crates/paste`: Stands in for the unmaintained `paste` crate that `lofty` needs (not a workspace member; see README, Develop).
- `web/`: SvelteKit SPA (`pnpm`) embedded into `coversyncd`.
- `apps/desktop-linux/`: Linux Qt 6 / Qt WebEngine desktop app (excluded from root Cargo workspace; built on its own).
- `apps/android/`: Android app (Kotlin, Compose). Gradle builds `coversync-ffi` through `build-rust.sh`. It takes its version from the root `Cargo.toml`.
- `tools/`: `ui_smoke.py`, a headless Firefox (geckodriver) smoke test; `upload.py`, which uploads an album folder through the upload API.
- `packaging/arch/`: PKGBUILD, systemd user units and package smoke check (`check.sh`) for the pacman packages.
- `packaging/notices/`: Third-party notices for the packaged Rust crates and npm packages.
- `release-notes/`: The text of each release (see README, Release).

## Verification (matches CI)
- Web UI (run in `web/`, and build before Rust when `web/` changes since `coversyncd` embeds `web/build`):
  - `pnpm install --frozen-lockfile` (on a fresh checkout or after lockfile changes)
  - `pnpm lint`
  - `pnpm check`
  - `pnpm test`
  - `pnpm build`
- Rust (workspace):
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo clippy -p coversync-core --no-default-features --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked` (requires `ffmpeg`/`ffprobe` so transcode and import tests run instead of skipping)
- Desktop app (run in `apps/desktop-linux/` when changing the desktop app or its shared crates; requires Qt 6.9+ with Qt WebEngine):
  - `cargo fmt --check`
  - `cargo clippy --locked --all-targets -- -D warnings`
  - `cargo test --locked`
  - `cargo build --locked --release`
- Android app (run in `apps/android/` when changing it, `coversync-ffi` or the crates that uses; requires a JDK, the Android SDK and NDK r28+, and Rust's Android targets):
  - `./gradlew :app:assembleDebug :app:testDebugUnitTest :app:lintDebug`
  - `./gradlew :app:assembleRelease` (R8 can break what only native code calls)
- On pull requests CI leaves out the release builds of the desktop and Android apps and the Arch packages, and runs them on `main` after the merge. Run the ones a change can break before merging it: the release build of the app it touches, the packages for changes to `packaging/` or to what they install.
- Keep `Cargo.toml` workspace version, `apps/desktop-linux/Cargo.toml` version and `packaging/arch/PKGBUILD` in sync (checked by CI).
