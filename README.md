# Sample Organizer

A fast desktop tool for browsing, auto-categorizing, searching, previewing, and
dragging audio samples into a DAW. Built as a reusable Rust engine
(`crates/engine`) with a Tauri 2 desktop app (`apps/desktop`) as its first
client. Targets macOS and Windows.

## Layout

```
Cargo.toml                 Cargo workspace
deny.toml                  licence allowlist enforced by cargo-deny
crates/engine/             pure Rust library: scanning, analysis, search, playback
apps/desktop/              React 19 + TypeScript + Vite frontend
apps/desktop/src-tauri/    Tauri 2 shell (depends on `engine`)
docs/plans/                implementation plan
.gitlab-ci.yml             test, clippy, licence check, frontend build
```

Embedding models under `crates/engine/models/*.onnx` are stored in git LFS.

## Development setup

Prerequisites on both platforms:

- Rust 1.88 or newer via [rustup](https://rustup.rs)
- Node 22 (via [nvm](https://github.com/nvm-sh/nvm) on macOS, or the Windows installer)
- [pnpm](https://pnpm.io) (`corepack enable` or `npm i -g pnpm`)
- git LFS (`git lfs install`)
- Tauri CLI and cargo-deny:

  ```sh
  cargo install tauri-cli --version "^2" --locked
  cargo install cargo-deny --locked
  ```

macOS additionally needs Xcode command line tools (`xcode-select --install`).
Windows additionally needs the Visual Studio C++ build tools and the WebView2
runtime; see the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).

Then:

```sh
git lfs pull
pnpm --dir apps/desktop install
pnpm --dir apps/desktop tauri dev
```

## Verification

```sh
cargo test --workspace
cargo clippy --workspace -- -D warnings
cargo deny check licenses
pnpm --dir apps/desktop build
```

Production bundles: `pnpm --dir apps/desktop tauri build`.
