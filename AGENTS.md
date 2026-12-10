# coversync

## Local context
- Before working, read `AGENTS.local.md` at the repository root if it exists for local deployment and development workflow rules.

## Repository layout
- `crates/coversync-core`: Core library (scanning, tagging, MusicBrainz/AcoustID identification, import planning, art, sync logic). Built with `--no-default-features` by clients (Android, musl, armv7, Windows).
- `crates/coversync-protocol`: Shared sync API request/reply types.
- `crates/coversync-replica`: Client sync engine.
- `crates/coversync-desktop-core`, `crates/coversync-proxy`: Shared desktop client library and local webview proxy.
- `crates/coversync-cli`: CLI client.
- `crates/coversyncd`: HTTP daemon that embeds `web/build`.
- `web/`: SvelteKit SPA (`pnpm`) embedded into `coversyncd`.
- `apps/desktop-linux/`: Linux Qt 6 / Qt WebEngine desktop app (excluded from root Cargo workspace; built on its own).

## Verification (matches CI)
- Web UI (run in `web/`, and build before Rust when `web/` changes since `coversyncd` embeds `web/build`):
  - `pnpm lint`
  - `pnpm check`
  - `pnpm test`
  - `pnpm build`
- Rust:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo clippy -p coversync-core --no-default-features --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- Keep `Cargo.toml` workspace version and `packaging/arch/PKGBUILD` in sync (checked by CI).
