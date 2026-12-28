# Developing BeatCache

BeatCache is a reusable Rust engine (`crates/engine`) with a Tauri 2 desktop app
(`apps/desktop`) as its first client. It targets macOS, Linux and Windows.
The Windows installer is built and tested by GitHub, see below.

## Layout

```
Cargo.toml                 Cargo workspace
deny.toml                  licence allowlist enforced by cargo-deny
crates/engine/             pure Rust library: scanning, analysis, search, playback
crates/signalsmith/        Signalsmith Stretch (C++), for tempo changes that keep the pitch
apps/desktop/              React 19 + TypeScript + Vite frontend
apps/desktop/src-tauri/    Tauri 2 shell (depends on `engine`)
docs/plans/                implementation plan
docs/superpowers/          designs of later features
docs/releases/             release notes, one file per version
.gitlab-ci.yml             test, clippy, licence check, frontend build; started by hand only
scripts/linux.sh           Linux checks and bundles in local Docker
scripts/release.sh         builds and publishes a release
scripts/mirror-github.sh   copies main and the releases to GitHub
```

Embedding models under `crates/engine/models/*.onnx` are stored in git LFS.

## Development setup

Prerequisites on both platforms:

- Rust via [rustup](https://rustup.rs), which picks the version in `rust-toolchain.toml`
- Node 22 (for example via [nvm](https://github.com/nvm-sh/nvm))
- [pnpm](https://pnpm.io) (`corepack enable` or `npm i -g pnpm`)
- git LFS (`git lfs install`)
- Tauri CLI and cargo-deny:

  ```sh
  cargo install tauri-cli --version "^2" --locked
  cargo install cargo-deny --locked
  ```

macOS additionally needs Xcode command line tools (`xcode-select --install`).
Linux additionally needs WebKitGTK, ALSA and a few build packages. On Debian or
Ubuntu (other distributions: see the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)):

```sh
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file \
  libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev \
  libasound2-dev xdg-utils
```

Then:

```sh
git lfs pull
pnpm --dir apps/desktop install
pnpm --dir apps/desktop tauri dev
```

## Linux from a Mac

GitLab pipelines do not start by themselves, to save runner minutes. Linux is
checked and built in local Docker (Docker Desktop or OrbStack):

```sh
scripts/linux.sh check             # format, clippy, licences, all tests
scripts/linux.sh build             # .deb, .rpm and .AppImage into dist-linux/
scripts/linux.sh smoke             # run the .deb and drag samples out of it
scripts/linux.sh smoke-rpm         # the same with the .rpm on Fedora
scripts/linux.sh load ~/Samples    # index a real folder, then play, seek, drag
ARCH=amd64 scripts/linux.sh build  # for x86-64 PCs; slower, it is emulated
```

The bundles need Ubuntu 24.04, Debian 13, or something as recent: glibc 2.39
and the libstdc++ of GCC 14. For the `.rpm` that means:

| System | |
|---|---|
| Fedora 43, 44, 45 | `sudo dnf install ./<file>.rpm` |
| openSUSE Tumbleweed, Leap 16.0 | `sudo zypper install --allow-unsigned-rpm ./<file>.rpm` |
| RHEL 10, AlmaLinux 10 and the like | as on Fedora, with the EPEL repository enabled (`sudo dnf install epel-release` on AlmaLinux): WebKitGTK is only there |
| RHEL 9, openSUSE Leap 15 and older | too old; the package refuses to install |

`scripts/linux.sh smoke-rpm IMAGE` tests another one, for example
`opensuse/tumbleweed`. The package is not signed, and is called `beat-cache`
when it is removed, like the `.deb`. On Leap 16.0 for ARM, tried in Docker on a Mac, the window
stays empty: its WebKitGTK crashes there on every page with a script, not only
on ours. On x86-64 it works.

### Releases

A release is checked, built and published from this Mac, without any GitLab
pipeline. Raise the version in
`Cargo.toml` and `tauri.conf.json`, write `docs/releases/v<version>.md`, merge
to `main`, let GitHub build the Windows installer (next section), and then:

```sh
scripts/release.sh build           # run the checks, build every installer
scripts/release.sh publish         # upload them, push the tag, make the release page
scripts/release.sh publish-downloads  # offer them to users
```

If `publish` fails after it has pushed the tag, run it again: it then only
compares the uploaded files with the built ones and makes the release page.

`publish-downloads` copies the installers, `SHA256SUMS` and the release notes of
a published version into the public downloads project, which is where the app
looks for updates. It refuses release notes that mention this private project,
an issue number, a folder or an email address, and it stops if GitLab would show
your real address: choose "Use a private email" as commit email in your profile. After a failure, run it again; the release appears only when
every file is up and can be downloaded without signing in.

`build` smoke-tests only the Linux `.deb` and `.rpm` files, by installing and
starting them on Ubuntu and Fedora.
The macOS app is checked for a valid signature but not started, and neither are
the AppImages, so try those by hand. Leave the checkout alone while it runs: it
refuses to finish if the commit or the files changed. `scripts/test-release.sh`
tests the release script itself, with stand-ins for the build tools.

### Windows

`.github/workflows/windows.yml` runs on the public GitHub mirror, where it costs
nothing. It builds the installer, installs it, starts the app, takes a
screenshot, removes it again and runs the Rust tests. It starts for every push
to a branch named `windows-*`. Push only a copy without personal email addresses
there, and push to GitLab first.

`scripts/release.sh build` takes the installer from a successful run that had
exactly the same files as the commit being released, and stops when there is
none. The installer is not signed.

### Downloads and the update check

Installers and release notes are in the public project
[beatcache-downloads](https://gitlab.com/void-realm-solutions/beatcache-downloads/-/releases).
The app asks that project for a newer version when it starts, at most once a
day, and shows a note with a link when there is one. The GitHub releases are
copies; the app does not look there.

### GitHub mirror

[AquaOctet/BeatCache](https://github.com/AquaOctet/BeatCache) on GitHub is a copy
of `main`, the version tags and the published releases. Changes are made on
GitLab and copied from there, never the other way. After `publish-downloads`, or
whenever `main` has moved on:

```sh
scripts/mirror-github.sh           # show what would happen
scripts/mirror-github.sh --push    # do it
```

It needs the GitHub CLI, signed in with `gh auth login`. The files of a release
come from the downloads project and are checked against `SHA256SUMS` before and
after the upload. It never forces a push, and it refuses to publish commits that
show a personal email address unless told to; the top of the script has the
options. After a failure, run it again.

## Verification

```sh
cargo test --workspace
cargo clippy --workspace -- -D warnings
cargo deny check licenses
pnpm --dir apps/desktop build
```

Production bundles: `pnpm --dir apps/desktop tauri build` (`.app` and `.dmg` on
macOS, `.deb`, `.rpm` and `.AppImage` on Linux).
