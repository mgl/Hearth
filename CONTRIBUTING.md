# Contributing

Thank you for helping. This page covers the setup, the checks a change must
pass, and how releases are made.

## Setup

- **Rust**: [rustup](https://rustup.rs). The toolchain is pinned in
  `rust-toolchain.toml` and installs itself on the first `cargo` command.
- **Linux**: the Wayland, xkbcommon, ALSA/PipeWire, fontconfig and Vulkan
  development packages. On Ubuntu:

  ```bash
  sudo apt install build-essential cmake pkg-config clang llvm lld libclang-dev \
    libwayland-dev libxkbcommon-dev libvulkan-dev libfontconfig-dev libfreetype-dev \
    libasound2-dev libpipewire-0.3-dev
  ```

- **Windows**: Visual Studio Build Tools with the C++ workload.
- **macOS**: Xcode command line tools.
- **Browser build**: the `wasm32-unknown-unknown` target, `wasm-bindgen-cli`,
  `clang` and `llvm-ar` (see [docs/web.md](docs/web.md#building)).
- **Browser tests**: Node.js 26 and pnpm. Run `pnpm install`, then
  `pnpm exec playwright install --with-deps chromium`.
- **Git hooks**: [prek](https://prek.j178.dev) (`cargo install --locked prek`,
  `pipx install prek` or `brew install prek`), then once per clone:

  ```bash
  prek install --install-hooks
  ```

  Every commit then runs the checks in [`prek.toml`](prek.toml): formatting,
  whitespace and file sanity, no commit on `main`, and the commit message
  format below.

## Workflow

Every change reaches `main` through a pull request; nothing is pushed to
`main` directly.

```mermaid
flowchart LR
    I[Issue] --> B["Branch<br/>feat/…, fix/…, docs/…"]
    B --> C["Commits<br/>Conventional Commits"]
    C --> P[Pull request]
    P --> CI{"CI green?<br/>ci.yml + pr.yml"}
    CI -- no --> C
    CI -- yes --> R[Review] --> M["Squash merge<br/>title = commit subject"]
```

1. Start from an issue, or open one for anything bigger than a small fix.
2. Branch from `main`, named after the change type: `feat/files-in-chat`,
   `fix/upload-resume`, `docs/starlight`.
3. Open a pull request early (a draft is fine). Its title becomes the commit
   subject on `main` when it is squash-merged, so it follows the same format.
4. CI must pass on Linux, Windows and macOS before merging.

## Before you open a pull request

```bash
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --locked --target wasm32-unknown-unknown -p hearth-app -p hearth-client-web -p hearth-voice --lib -- -D warnings
cargo test --workspace -- --skip voice_over_weak_networks
```

Also run what matches your change:

- **Protocol or cryptography**: the golden files must not change unless the
  change is intended. If it is, record them again with `HEARTH_BLESS=1` and
  explain the diff in the pull request. A change to the wire format needs a
  new `PROTOCOL_VERSION`.
- **Voice, DSP or networking**: run the benchmarks and `perf-report`. See
  [docs/testing.md](docs/testing.md#performance).
- **New logic**: run `cargo mutants --in-diff <(git diff main)`. No mutant of
  the new code should survive.
- **Browser**: run `scripts/build-web.sh --dev && scripts/web-e2e.sh`.
- **Deployment**: run `helm lint deploy/helm/hearth` and
  `scripts/image-smoke.sh`.

[docs/testing.md](docs/testing.md) describes every suite.

## Guidelines

- **English only**: code, comments, UI text, docs, commit messages.
- **Nothing blocks the UI thread or an audio callback.** The client core is
  an actor; the UI only sends commands and renders events. The sound card
  callbacks neither lock nor allocate.
- **The relay is untrusted.** It must never see plaintext, keys, or more
  metadata than it needs to route. Metrics carry aggregate counts only.
- **Every limit is explicit.** Sizes, queue depths and connection counts are
  bounded, and an error says which limit was hit.
- **`unsafe` stays rare**: the libopus FFI, the wasm C library shims, and a
  few lock-free buffer paths. Each block says why it is sound.
- **Dependencies** must pass `cargo deny check`: allowed licenses, no
  advisories, crates.io sources only.

## Commits and pull requests

Commit messages and pull request titles follow
[Conventional Commits 1.0.0](https://www.conventionalcommits.org/en/v1.0.0/).
The `commit-msg` hook and CI (`pr.yml`) reject anything else.

```text
<type>[(scope)][!]: <description>

[body: why, not what]

[footers]
```

| Type | For |
|---|---|
| `feat` | A new feature |
| `fix` | A bug fix |
| `perf` | Faster or leaner, same behavior |
| `refactor` | Code change that is neither a fix nor a feature |
| `test` | Tests only |
| `docs` | Documentation only |
| `build` | Build system, dependencies, packaging |
| `ci` | CI workflows |
| `chore` | Anything else (tooling, repository settings) |
| `style` | Formatting only |
| `revert` | Reverts an earlier commit |

- The scope is optional and lower case: a crate or an area, such as
  `client`, `relay`, `crypto`, `voice`, `web`, `app`, `deploy`, `files`.
- `!` after the type or scope, or a `BREAKING CHANGE:` footer, marks a
  breaking change: the wire format, the stored state, or the relay's
  options.
- The description is in the imperative, lower case first word, no final
  period, 100 characters at most for the whole subject.
- Examples: `feat(files): share images in chat`,
  `fix(relay): expire idle uploads`, `feat(proto)!: new frame header`.

Keep pull requests focused, and describe how you tested them (the template
asks).
- Update [CHANGELOG.md](CHANGELOG.md) under **Unreleased** for any change a
  user or an operator would notice.

## Releases

1. Set the new version in `Cargo.toml` (`workspace.package.version`) and in
   `deploy/helm/hearth/Chart.yaml` (both `version` and `appVersion`).
2. Run `cargo check` to update `Cargo.lock`.
3. In `CHANGELOG.md`, move **Unreleased** to a section for the new version
   with today's date.
4. Commit, then tag and push:

   ```bash
   git tag -s v0.2.0 -m v0.2.0
   git push origin main v0.2.0
   ```

The [release workflow](.github/workflows/release.yml) first checks that the
tag matches both versions. It runs the full CI, then publishes:

- the desktop packages for Linux, Windows and macOS;
- the relay binaries and the browser client archive;
- the multi-architecture `hearth-relay` and `hearth-web` images on GHCR;
- the Helm chart as an OCI artifact;
- a GitHub release with the changelog section and `SHA256SUMS`.

A tag with a suffix such as `v0.2.0-rc.1` is published as a pre-release and
does not move the `latest` image tag.
